//! Copy and paste between the two computers of a session.
//!
//! Copied text is sent at once. Of copied files only the list is sent; their
//! contents follow when the other side pastes them, piece by piece, so pasting
//! has a progress bar and large files never need to fit into memory. A computer
//! only ever serves files that were copied there during the session.
//!
//! Messages travel inside the encrypted session, next to those of `video`.
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{self, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    clipboard::{self, SystemClipboard},
    specs::Specs,
};

/// The first byte of these messages; smaller values belong to `video`.
pub const FIRST_KIND: u8 = 16;
/// The host's name. Also tells that it understands the messages below.
const HELLO: u8 = 16;
const TEXT: u8 = 17;
const FILES: u8 = 18;
const REQUEST: u8 = 19;
const DATA: u8 = 20;
const REFUSED: u8 = 21;
const ABOUT: u8 = 22;
const MAX_ABOUT: usize = 32 * 1024;
/// How the host sends its screen, and why not better.
const NOTE: u8 = 23;
/// The viewer cannot show the video it gets.
pub const NO_PICTURE: u8 = 24;
/// The desktop background of the host, as JPEG.
const WALLPAPER: u8 = 25;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 5000;
const MAX_LIST: usize = 4 * 1024 * 1024;
/// Small pieces, so that the picture and input in between are not held up.
const PIECE: u32 = 64 * 1024;
const PIECES_AHEAD: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Sends a message to the other side of a session.
pub type Send = Box<dyn Fn(&[u8]) -> bool + std::marker::Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative, with `\` between folders.
    pub path: String,
    pub size: u64,
    pub folder: bool,
    /// Last change, as a Windows FILETIME.
    pub modified: u64,
}

/// Something that was copied on this computer.
pub enum Copied {
    Text(String),
    Files(Vec<PathBuf>),
}

struct Offer {
    id: u32,
    files: Vec<PathBuf>,
}

enum Job {
    Copied {
        content: Copied,
        /// Only for this session, or for all.
        session: Option<String>,
    },
    Serve {
        session: String,
        request: u32,
        offer: u32,
        index: u32,
        offset: u64,
        length: u32,
    },
}

pub struct Share {
    links: Mutex<HashMap<String, Send>>,
    offers: Mutex<VecDeque<Offer>>,
    waiting: Mutex<HashMap<u32, (String, Sender<Vec<u8>>)>>,
    next: AtomicU32,
    /// Text that just crossed, which must not bounce back.
    last_text: Mutex<String>,
    system: Mutex<Option<SystemClipboard>>,
    jobs: Sender<Job>,
    pub enabled: AtomicBool,
    /// For the interface to show.
    pub notice: Mutex<Option<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn hello_message(name: &str) -> Vec<u8> {
    [&[HELLO], name.as_bytes()].concat()
}

pub fn parse_hello(message: &[u8]) -> Option<String> {
    let (kind, name) = message.split_first()?;
    let name = std::str::from_utf8(name).ok().filter(|_| *kind == HELLO)?;
    Some(name.chars().filter(|c| !c.is_control()).take(80).collect())
}

/// What kind of session this peer wants. A phone that only drops files in asks
/// for `FileDrop`, so the host saves what it sends instead of putting it on the
/// clipboard, and never captures or sends its screen. Earlier versions that do
/// not know the field default to `Normal`, the ordinary desktop session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Normal,
    FileDrop,
}

/// What both sides tell about themselves once the session is verified. Earlier
/// versions ignore it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    pub device_id: Option<String>,
    pub specs: Option<Specs>,
    /// What this peer wants from the session. Absent in older versions.
    pub role: Role,
    pub privacy_mode: bool,
}

pub fn about_message(about: &About) -> Vec<u8> {
    let mut message = vec![ABOUT];
    message.extend(serde_json::to_vec(about).unwrap_or_default());
    message
}

pub fn note_message(text: &str) -> Vec<u8> {
    [&[NOTE], text.as_bytes()].concat()
}

pub fn parse_note(message: &[u8]) -> Option<String> {
    let (kind, text) = message.split_first()?;
    let text = std::str::from_utf8(text).ok().filter(|_| *kind == NOTE)?;
    Some(text.chars().filter(|c| !c.is_control()).take(400).collect())
}

pub fn wallpaper_message(jpeg: &[u8]) -> Vec<u8> {
    [&[WALLPAPER], jpeg].concat()
}

pub fn parse_wallpaper(message: &[u8]) -> Option<Vec<u8>> {
    let (kind, jpeg) = message.split_first()?;
    (*kind == WALLPAPER && crate::wallpaper::acceptable(jpeg)).then(|| jpeg.to_vec())
}

pub fn parse_about(message: &[u8]) -> Option<About> {
    let (kind, json) = message.split_first()?;
    if *kind != ABOUT || json.len() > MAX_ABOUT {
        return None;
    }
    let about: About = serde_json::from_slice(json).ok()?;
    Some(About {
        device_id: about
            .device_id
            .and_then(|id| crate::peers::normalize_id(&id).ok()),
        specs: about.specs.map(Specs::tidied),
        role: about.role,
        privacy_mode: about.privacy_mode,
    })
}

impl Share {
    pub fn new(enabled: bool) -> Arc<Self> {
        let (jobs, receiver) = channel();
        let share = Arc::new(Self {
            links: Mutex::default(),
            offers: Mutex::default(),
            waiting: Mutex::default(),
            next: AtomicU32::new(1),
            last_text: Mutex::default(),
            system: Mutex::default(),
            jobs,
            enabled: AtomicBool::new(enabled),
            notice: Mutex::default(),
        });
        let weak = Arc::downgrade(&share);
        let _ = thread::Builder::new()
            .name("clipboard-files".to_owned())
            .spawn(move || work(&weak, &receiver));
        share
    }

    /// Uses the clipboard of the system. Without this nothing is copied or pasted.
    pub fn use_system_clipboard(self: &Arc<Self>) {
        *lock(&self.system) = Some(clipboard::start(Arc::downgrade(self)));
    }

    /// Starts sharing with the other side of a session. `current` also sends
    /// what is on the clipboard already.
    pub fn connect(&self, session: &str, send: Send, current: bool) {
        lock(&self.links).insert(session.to_owned(), send);
        if current && let Some(system) = &*lock(&self.system) {
            system.read_for(session.to_owned());
        }
    }

    pub fn disconnect(&self, session: &str) {
        lock(&self.links).remove(session);
        // Whoever waits for a piece learns that it will not come.
        lock(&self.waiting).retain(|_, (owner, _)| owner != session);
        if let Some(system) = &*lock(&self.system) {
            system.forget(session.to_owned());
        }
    }

    /// Whether what is copied here can be pasted on the other side.
    pub fn connected(&self, session: &str) -> bool {
        self.enabled.load(Ordering::Relaxed) && lock(&self.links).contains_key(session)
    }

    /// Whether what is copied here goes anywhere.
    pub fn in_use(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) && !lock(&self.links).is_empty()
    }

    /// Something for the interface to show.
    pub fn tell(&self, notice: &str) {
        *lock(&self.notice) = Some(notice.to_owned());
    }

    /// Something was copied on this computer.
    pub fn copied(&self, content: Copied, session: Option<String>) {
        if self.in_use() {
            let _ = self.jobs.send(Job::Copied { content, session });
        }
    }

    fn send(&self, session: &str, message: &[u8]) -> bool {
        lock(&self.links)
            .get(session)
            .is_some_and(|send| send(message))
    }

    /// Sends a file-drop status update to the connected peer. The kind-26 byte
    /// prefix marks it as a status payload; the body is a small JSON object the
    /// mobile client parses to know when a transfer finished or failed.
    pub fn file_drop_status(
        &self,
        session: &str,
        status: &str,
        count: usize,
        error: Option<&str>,
    ) -> bool {
        let mut message = vec![26];
        let Ok(body) = serde_json::to_vec(
            &serde_json::json!({"status": status, "count": count, "error": error}),
        ) else {
            return false;
        };
        message.extend(body);
        self.send(session, &message)
    }

    /// Reports bytes saved by the receiver to the mobile sender.
    pub fn file_drop_progress(&self, session: &str, path: &str, done: u64, total: u64) -> bool {
        let mut message = vec![26];
        let Ok(body) = serde_json::to_vec(
            &serde_json::json!({"status": "progress", "path": path, "done": done, "total": total}),
        ) else {
            return false;
        };
        if body.len() > 4096 {
            return false;
        }
        message.extend(body);
        self.send(session, &message)
    }

    /// A message of the other side. Ignored unless `connect` was called.
    pub fn receive(self: &Arc<Self>, session: &str, message: &[u8]) {
        if self.connected(session) {
            let _ = self.understand(session, message);
        }
    }

    fn understand(self: &Arc<Self>, session: &str, message: &[u8]) -> Option<()> {
        fn number(body: &mut &[u8]) -> Option<u32> {
            let (value, rest) = body.split_first_chunk::<4>()?;
            *body = rest;
            Some(u32::from_be_bytes(*value))
        }
        let (kind, mut body) = message.split_first()?;
        match *kind {
            TEXT => {
                let text = std::str::from_utf8(body).ok()?.to_owned();
                *lock(&self.last_text) = text.clone();
                lock(&self.system).as_ref()?.set_text(text);
            }
            FILES => {
                let offer = number(&mut body)?;
                // If the "Receive files" window is open for this session we
                // treat every parse / acceptance failure as a report-worthy
                // event so the mobile client knows why nothing arrived.
                let file_drop = crate::system::has_file_drop_route(session);
                let entries: Vec<Entry> = match serde_json::from_slice(body) {
                    Ok(entries) => entries,
                    Err(_) => {
                        if file_drop {
                            self.file_drop_status(
                                session,
                                "failed",
                                0,
                                Some("無法讀取手機傳送的檔案清單"),
                            );
                        }
                        return None;
                    }
                };
                let acceptable = !entries.is_empty()
                    && entries.len() <= MAX_FILES
                    && entries.iter().all(|entry| safe_path(&entry.path));
                let files = RemoteFiles {
                    share: Arc::downgrade(self),
                    session: session.to_owned(),
                    offer,
                    entries: Arc::new(entries),
                };
                if !acceptable && file_drop {
                    self.file_drop_status(
                        session,
                        "failed",
                        0,
                        Some("檔案清單為空、過大或包含不支援的檔名"),
                    );
                } else if acceptable {
                    // Route to a file-drop receiver first; fall back to the
                    // system clipboard only if no receiver claims the session.
                    // This keeps headless Windows file-drop sessions working
                    // even when the clipboard backend is unavailable.
                    if file_drop {
                        let count = files.entries.len();
                        match crate::system::route_received_files(files) {
                            Ok(()) => {
                                self.file_drop_status(session, "accepted", count, None);
                            }
                            Err(_) => {
                                self.file_drop_status(
                                    session,
                                    "failed",
                                    0,
                                    Some("電腦的接收工作程序已停止"),
                                );
                            }
                        }
                    } else if let Err(files) = crate::system::route_received_files(files) {
                        lock(&self.system).as_ref()?.set_files(files);
                    }
                }
            }
            REQUEST => {
                let request = number(&mut body)?;
                let offer = number(&mut body)?;
                let index = number(&mut body)?;
                let high = number(&mut body)? as u64;
                let low = number(&mut body)? as u64;
                let length = number(&mut body)?;
                let _ = self.jobs.send(Job::Serve {
                    session: session.to_owned(),
                    request,
                    offer,
                    index,
                    offset: high << 32 | low,
                    length,
                });
            }
            DATA | REFUSED => {
                let request = number(&mut body)?;
                let mut waiting = lock(&self.waiting);
                if waiting.get(&request)?.0 == session {
                    let (_, sender) = waiting.remove(&request)?;
                    // Dropping the sender reports the refusal.
                    if *kind == DATA {
                        let _ = sender.send(body.to_vec());
                    }
                }
            }
            _ => {}
        }
        Some(())
    }

    fn request(&self, files: &RemoteFiles, index: u32, offset: u64, length: u32) -> Piece {
        let request = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = channel();
        lock(&self.waiting).insert(request, (files.session.clone(), sender));
        let mut message = vec![REQUEST];
        for value in [
            request,
            files.offer,
            index,
            (offset >> 32) as u32,
            offset as u32,
            length,
        ] {
            message.extend(value.to_be_bytes());
        }
        if !self.send(&files.session, &message) {
            lock(&self.waiting).remove(&request);
        }
        Piece {
            offset,
            length,
            receiver,
        }
    }
}

fn work(share: &Weak<Share>, jobs: &Receiver<Job>) {
    let mut open: Option<((u32, u32), File)> = None;
    for job in jobs {
        let Some(share) = share.upgrade() else { return };
        match job {
            Job::Copied { content, session } => offer(&share, content, session),
            Job::Serve {
                session,
                request,
                offer,
                index,
                offset,
                length,
            } => {
                let piece = read_piece(&share, &mut open, offer, index, offset, length);
                let kind = if piece.is_ok() { DATA } else { REFUSED };
                let mut message = vec![kind];
                message.extend(request.to_be_bytes());
                message.extend(piece.unwrap_or_default());
                share.send(&session, &message);
            }
        }
    }
}

fn offer(share: &Share, content: Copied, session: Option<String>) {
    let message = match content {
        Copied::Text(text) => {
            if text.is_empty() || text.len() > MAX_TEXT {
                return;
            }
            // Other software may put on the clipboard again what came from the
            // other side. Asked for explicitly, it is sent in any case.
            let mut last = lock(&share.last_text);
            if session.is_none() && *last == text {
                return;
            }
            last.clone_from(&text);
            [&[TEXT], text.as_bytes()].concat()
        }
        Copied::Files(paths) => {
            let Some((entries, files)) = list(&paths) else {
                *lock(&share.notice) =
                    Some(format!("一次最多複製 {MAX_FILES} 個檔案，請分批或先壓縮"));
                return;
            };
            if entries.is_empty() {
                return;
            }
            let id = share.next.fetch_add(1, Ordering::Relaxed);
            let mut offers = lock(&share.offers);
            // Earlier ones stay for a paste that is still running.
            if offers.len() >= 8 {
                offers.pop_front();
            }
            offers.push_back(Offer { id, files });
            let Ok(json) = serde_json::to_vec(&entries) else {
                return;
            };
            let mut message = vec![FILES];
            message.extend(id.to_be_bytes());
            message.extend(json);
            message
        }
    };
    for (id, send) in &*lock(&share.links) {
        if session.as_ref().is_none_or(|only| only == id) {
            send(&message);
        }
    }
}

/// The last change, counted as Windows does.
#[cfg(unix)]
fn file_time(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    const FROM_1601_TO_1970: i64 = 11_644_473_600;
    (metadata.mtime() + FROM_1601_TO_1970).max(0) as u64 * 10_000_000
}

/// All files below the copied ones, or `None` if there are too many.
fn list(copied: &[PathBuf]) -> Option<(Vec<Entry>, Vec<PathBuf>)> {
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt as _;
    let (mut entries, mut files) = (Vec::new(), Vec::new());
    let mut characters = 0;
    let mut open: Vec<(PathBuf, String)> = copied
        .iter()
        .rev()
        .filter_map(|path| Some((path.clone(), path.file_name()?.to_str()?.to_owned())))
        .collect();
    while let Some((path, name)) = open.pop() {
        // Links could lead anywhere, even back to where they are.
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_symlink() || !safe_path(&name) {
            continue;
        }
        if metadata.is_dir()
            && let Ok(children) = std::fs::read_dir(&path)
        {
            for child in children.flatten() {
                if let Some(child_name) = child.file_name().to_str() {
                    open.push((child.path(), format!("{name}\\{child_name}")));
                }
            }
        }
        characters += name.len() + 80;
        entries.push(Entry {
            path: name,
            size: if metadata.is_dir() { 0 } else { metadata.len() },
            folder: metadata.is_dir(),
            #[cfg(windows)]
            modified: metadata.last_write_time(),
            #[cfg(unix)]
            modified: file_time(&metadata),
        });
        files.push(path);
        if entries.len() + open.len() > MAX_FILES || characters > MAX_LIST {
            return None;
        }
    }
    Some((entries, files))
}

/// Whether a path from the other side stays inside the folder it is pasted to.
pub fn safe_path(path: &str) -> bool {
    path.encode_utf16().count() < 260
        && path.split('\\').all(|name| {
            !name.is_empty()
                && !name.ends_with(['.', ' '])
                && !name.contains(|c: char| c.is_control() || "/:*?\"<>|".contains(c))
        })
}

fn read_piece(
    share: &Share,
    open: &mut Option<((u32, u32), File)>,
    offer: u32,
    index: u32,
    offset: u64,
    length: u32,
) -> io::Result<Vec<u8>> {
    if length > PIECE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if open.as_ref().is_none_or(|(id, _)| *id != (offer, index)) {
        let offers = lock(&share.offers);
        let files = offers.iter().find(|known| known.id == offer);
        let path: &Path = files
            .and_then(|known| known.files.get(index as usize))
            .ok_or(io::ErrorKind::NotFound)?;
        *open = Some(((offer, index), File::open(path)?));
    }
    let (_, file) = open.as_mut().ok_or(io::ErrorKind::NotFound)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut piece = vec![0; length as usize];
    file.read_exact(&mut piece)?;
    Ok(piece)
}

/// Files that were copied on the other side.
#[derive(Clone)]
pub struct RemoteFiles {
    share: Weak<Share>,
    pub session: String,
    offer: u32,
    pub entries: Arc<Vec<Entry>>,
}

impl RemoteFiles {
    pub fn open(&self, index: usize) -> Option<RemoteFile> {
        let entry = self.entries.get(index).filter(|entry| !entry.folder)?;
        Some(RemoteFile {
            files: self.clone(),
            index: index as u32,
            size: entry.size,
            position: 0,
            asked: 0,
            ahead: VecDeque::new(),
            piece: Vec::new(),
            piece_at: 0,
        })
    }
}

struct Piece {
    offset: u64,
    length: u32,
    receiver: Receiver<Vec<u8>>,
}

pub struct RemoteFile {
    files: RemoteFiles,
    index: u32,
    pub size: u64,
    pub position: u64,
    /// Up to where pieces were requested.
    asked: u64,
    ahead: VecDeque<Piece>,
    piece: Vec<u8>,
    piece_at: u64,
}

impl RemoteFile {
    fn next_piece(&mut self) -> io::Result<()> {
        let gone = || io::Error::new(io::ErrorKind::ConnectionAborted, "the session ended");
        let share = self.files.share.upgrade().ok_or_else(gone)?;
        if self
            .ahead
            .front()
            .map_or(self.asked, |piece| piece.offset)
            .ne(&self.position)
        {
            self.ahead.clear();
            self.asked = self.position;
        }
        while self.ahead.len() < PIECES_AHEAD && self.asked < self.size {
            let length = (self.size - self.asked).min(PIECE as u64) as u32;
            let piece = share.request(&self.files, self.index, self.asked, length);
            self.ahead.push_back(piece);
            self.asked += length as u64;
        }
        let piece = self.ahead.pop_front().ok_or_else(gone)?;
        let data = piece.receiver.recv_timeout(TIMEOUT).map_err(|_| gone())?;
        if data.len() != piece.length as usize {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.piece = data;
        self.piece_at = piece.offset;
        Ok(())
    }
}

impl io::Read for RemoteFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.size || buffer.is_empty() {
            return Ok(0);
        }
        let inside = |file: &Self| {
            let at = file.position.checked_sub(file.piece_at)? as usize;
            (at < file.piece.len()).then_some(at)
        };
        let at = match inside(self) {
            Some(at) => at,
            None => {
                self.next_piece()?;
                inside(self).ok_or(io::ErrorKind::InvalidData)?
            }
        };
        let length = buffer.len().min(self.piece.len() - at);
        buffer[..length].copy_from_slice(&self.piece[at..at + length]);
        self.position += length as u64;
        Ok(length)
    }
}

/// Saves everything in `files` under `dir`, recreating the folder structure the
/// other side sent. Reports `(relative_path, bytes_done, bytes_total)` after
/// each piece. This is how a `FileDrop` session lands files on disk: the files
/// are pulled piece by piece through the encrypted session, exactly like a
/// paste, but written to `dir` instead of to the clipboard. Returns the paths
/// actually written.
pub fn save_into(
    files: &RemoteFiles,
    dir: &Path,
    mut progress: impl FnMut(&str, u64, u64),
) -> io::Result<Vec<PathBuf>> {
    use std::io::Write as _;
    let total: u64 = files
        .entries
        .iter()
        .filter(|entry| !entry.folder)
        .map(|entry| entry.size)
        .sum();
    let mut done = 0u64;
    let mut written = Vec::new();
    for (index, entry) in files.entries.iter().enumerate() {
        if !safe_path(&entry.path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // `Entry::path` uses `\` between folders, whatever the platform.
        let relative: PathBuf = entry.path.split('\\').collect();
        let target = dir.join(&relative);
        if entry.folder {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut source = files.open(index).ok_or(io::ErrorKind::NotFound)?;
        let final_path = unique_path(&target);
        let part = final_path.with_extension("omd-part");
        let mut file = File::create(&part)?;
        let mut buffer = vec![0u8; PIECE as usize];
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            done += read as u64;
            progress(&entry.path, done, total);
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, &final_path)?;
        written.push(final_path);
    }
    Ok(written)
}

/// A path that does not exist yet: ` (2)`, ` (3)`, … is added before the
/// extension when something is already there, so nothing is overwritten.
pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().and_then(|name| name.to_str()).unwrap_or("file");
    let extension = path.extension().and_then(|name| name.to_str());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for n in 2..10_000 {
        let name = match extension {
            Some(extension) => format!("{stem} ({n}).{extension}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    impl Share {
        pub fn offers_made(&self) -> usize {
            lock(&self.offers).len()
        }
    }

    /// Two computers whose messages go straight to each other.
    pub fn pair() -> (Arc<Share>, Arc<Share>) {
        let (here, there) = (Share::new(true), Share::new(true));
        for (from, to) in [(&here, &there), (&there, &here)] {
            let to = Arc::downgrade(to);
            let (sender, messages) = channel::<Vec<u8>>();
            thread::spawn(move || {
                for message in messages {
                    let Some(to) = to.upgrade() else { return };
                    to.receive("session", &message);
                }
            });
            let send = move |message: &[u8]| sender.send(message.to_vec()).is_ok();
            from.connect("session", Box::new(send), false);
        }
        (here, there)
    }

    pub fn offered(from: &Share, to: &Arc<Share>, paths: &[PathBuf]) -> RemoteFiles {
        let (entries, files) = list(paths).unwrap();
        lock(&from.offers).push_back(Offer { id: 7, files });
        RemoteFiles {
            share: Arc::downgrade(to),
            session: "session".into(),
            offer: 7,
            entries: Arc::new(entries),
        }
    }

    pub fn folder_with_files() -> (PathBuf, Vec<u8>) {
        let root = std::env::temp_dir().join(format!("open-mydesk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("資料夾\\空的")).unwrap();
        // Larger than everything requested ahead, and not a multiple of it.
        let large: Vec<u8> = (0..1_500_001u32).map(|i| (i * 7 / 3) as u8).collect();
        std::fs::write(root.join("資料夾\\大檔.bin"), &large).unwrap();
        std::fs::write(root.join("資料夾\\空檔.txt"), b"").unwrap();
        (root, large)
    }

    #[test]
    fn file_drop_progress_sends_the_expected_payload() {
        let share = Share::new(true);
        let (sender, sent) = channel::<Vec<u8>>();
        share.connect("session", Box::new(move |message| sender.send(message.to_vec()).is_ok()), false);
        assert!(share.file_drop_progress("session", "folder\\file.txt", 12, 30));
        let message = sent.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(message[0], 26);
        let value: serde_json::Value = serde_json::from_slice(&message[1..]).unwrap();
        assert_eq!(value, serde_json::json!({"status": "progress", "path": "folder\\file.txt", "done": 12, "total": 30}));
        assert!(!share.file_drop_progress("session", &"x".repeat(4096), 1, 1));
    }

    #[test]
    fn folders_arrive_complete_and_unchanged() {
        let (here, there) = pair();
        let (root, large) = folder_with_files();
        let files = offered(&here, &there, &[root.join("資料夾")]);
        let mut names: Vec<_> = files.entries.iter().map(|e| e.path.as_str()).collect();
        // A folder comes before what is in it.
        assert_eq!(names.remove(0), "資料夾");
        names.sort();
        assert_eq!(
            names,
            ["資料夾\\大檔.bin", "資料夾\\空檔.txt", "資料夾\\空的"]
        );
        for (index, entry) in files.entries.iter().enumerate() {
            let Some(mut file) = files.open(index) else {
                assert!(entry.folder);
                continue;
            };
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            let expected: &[u8] = if entry.size == 0 { b"" } else { &large };
            assert!(data == expected, "{}", entry.path);
            if entry.size > 0 {
                // Reading again from somewhere else, as Explorer may do.
                file.position = 1_000_000;
                let mut part = [0; 10];
                file.read_exact(&mut part).unwrap();
                assert_eq!(part, large[1_000_000..1_000_010]);
            }
        }

        // Only what was copied is served, and nothing after the session.
        let index = files.entries.iter().position(|e| e.size > 0).unwrap();
        let mut unknown = files.clone();
        unknown.offer = 8;
        assert!(unknown.open(index).unwrap().read(&mut [0; 1]).is_err());
        there.disconnect("session");
        assert!(files.open(index).unwrap().read(&mut [0; 1]).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paths_from_the_other_side_cannot_leave_the_folder() {
        for path in ["a.txt", "資料夾\\b c.txt", "..a"] {
            assert!(safe_path(path), "{path}");
        }
        for path in [
            "", "..", "a\\..\\b", "\\a", "C:\\a", "a/b", "a\\", "a:b", "a\n", "a.",
        ] {
            assert!(!safe_path(path), "{path}");
        }
    }

    #[test]
    fn text_is_shared_once_and_does_not_bounce_back() {
        let share = Share::new(true);
        let (sender, sent) = channel::<Vec<u8>>();
        let send = move |message: &[u8]| sender.send(message.to_vec()).is_ok();
        share.connect("session", Box::new(send), false);
        let next = || sent.recv_timeout(Duration::from_secs(2));
        share.copied(Copied::Text("你好".into()), None);
        assert_eq!(next().unwrap(), [&[TEXT], "你好".as_bytes()].concat());
        // From the other side, then reported by Windows as a change.
        share.receive("session", &[&[TEXT], "there".as_bytes()].concat());
        share.copied(Copied::Text("there".into()), None);
        share.copied(Copied::Text("here".into()), None);
        assert_eq!(next().unwrap(), b"\x11here");

        share.enabled.store(false, Ordering::Relaxed);
        share.copied(Copied::Text("private".into()), None);
        share.enabled.store(true, Ordering::Relaxed);
        share.copied(Copied::Text("public".into()), None);
        assert_eq!(next().unwrap(), b"\x11public");
        assert_eq!(parse_hello(&hello_message("PC\n1")).unwrap(), "PC1");
    }

    #[test]
    fn file_drop_saves_a_whole_folder_to_disk() {
        let (here, there) = pair();
        let (root, large) = folder_with_files();
        let files = offered(&here, &there, &[root.join("資料夾")]);
        let out = std::env::temp_dir().join(format!("open-mydesk-drop-{}", uuid::Uuid::new_v4()));
        let written = save_into(&files, &out, |_, _, _| {}).unwrap();
        // The big file and the empty one land; the empty folder is recreated.
        assert_eq!(written.len(), 2);
        assert_eq!(std::fs::read(out.join("資料夾\\大檔.bin")).unwrap(), large);
        assert_eq!(std::fs::read(out.join("資料夾\\空檔.txt")).unwrap(), b"");
        assert!(out.join("資料夾\\空的").is_dir());
        // A second drop of the same name does not overwrite.
        let again = save_into(&files, &out, |_, _, _| {}).unwrap();
        assert!(again.iter().all(|path| path.exists()));
        assert_ne!(again[0], written[0]);

        // About carries the role and survives a round trip; older JSON defaults.
        let about = About {
            role: Role::FileDrop,
            ..About::default()
        };
        assert_eq!(parse_about(&about_message(&about)).unwrap().role, Role::FileDrop);
        // JSON from an older version, with no `role`, defaults to Normal.
        let old = [&[ABOUT], br#"{"device_id":null}"#.as_slice()].concat();
        assert_eq!(parse_about(&old).unwrap().role, Role::Normal);

        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(out).unwrap();
    }
}
