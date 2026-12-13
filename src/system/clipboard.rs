//! The Windows clipboard, for `share`.
//!
//! Files of the other computer are offered the way Windows Remote Desktop does
//! it: as streams that Explorer reads while it pastes. All of this happens on a
//! thread of its own, because the clipboard belongs to the window and thread
//! that filled it.
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    io::Read as _,
    mem::ManuallyDrop,
    os::windows::ffi::OsStringExt as _,
    path::PathBuf,
    sync::{
        Weak,
        mpsc::{Sender, channel},
    },
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{
            DATA_S_SAMEFORMATETC, DV_E_FORMATETC, DV_E_LINDEX, E_FAIL, E_NOTIMPL, E_POINTER,
            GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, OLE_E_ADVISENOTSUPPORTED, S_FALSE, S_OK,
            STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, STG_E_READFAULT, WPARAM,
        },
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IBindCtx, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, ISequentialStream_Impl, IStream,
                IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STGMEDIUM, STGMEDIUM_0,
                STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
                TYMED_HGLOBAL, TYMED_ISTREAM,
            },
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, CF_UNICODETEXT, OleInitialize, OleSetClipboard, OleUninitialize},
        },
        UI::{
            Shell::{
                DragQueryFileW, HDROP, IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl,
                SHCreateStdEnumFmtEtc,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
                PostMessageW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
                WM_CLIPBOARDUPDATE,
            },
        },
    },
    core::{BOOL, HRESULT, PCWSTR, Ref, Result, implement, w},
};

use crate::share::{Copied, RemoteFile, RemoteFiles, Share};

enum Command {
    ReadFor(String),
    SetText(String),
    SetFiles(RemoteFiles),
    Forget(String),
}

pub struct SystemClipboard {
    commands: Sender<Command>,
    /// The window to wake up. Zero if it could not be created.
    window: isize,
}

impl SystemClipboard {
    fn command(&self, command: Command) {
        let _ = self.commands.send(command);
        let window = HWND(self.window as *mut _);
        let _ = unsafe { PostMessageW(Some(window), WM_APP, WPARAM(0), LPARAM(0)) };
    }

    /// Reports the present contents for one session.
    pub fn read_for(&self, session: String) {
        self.command(Command::ReadFor(session));
    }

    pub fn set_text(&self, text: String) {
        self.command(Command::SetText(text));
    }

    pub fn set_files(&self, files: RemoteFiles) {
        if let Err(files) = crate::system::route_received_files(files) {
            self.command(Command::SetFiles(files));
        }
    }

    /// Takes files off the clipboard that can no longer be read.
    pub fn forget(&self, session: String) {
        self.command(Command::Forget(session));
    }
}

#[derive(Clone, Copy)]
struct Formats {
    descriptor: u16,
    contents: u16,
    effect: u16,
    /// Marks what Open-MyDesk put there, so that it is not sent on.
    ours: u16,
    /// Set by password managers.
    secret: u16,
}

impl Formats {
    fn new() -> Self {
        let register = |name: PCWSTR| unsafe { RegisterClipboardFormatW(name) as u16 };
        Self {
            descriptor: register(w!("FileGroupDescriptorW")),
            contents: register(w!("FileContents")),
            effect: register(w!("Preferred DropEffect")),
            ours: register(w!("Open-MyDesk Remote")),
            secret: register(w!("ExcludeClipboardContentFromMonitorProcessing")),
        }
    }
}

pub fn start(share: Weak<Share>) -> SystemClipboard {
    let (commands, receiver) = channel();
    let (ready, window) = channel();
    let _ = thread::Builder::new()
        .name("clipboard".to_owned())
        .spawn(move || unsafe {
            let _ = OleInitialize(None);
            let Ok(window) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            ) else {
                return;
            };
            if let Err(error) = AddClipboardFormatListener(window) {
                tracing::warn!("clipboard changes are not reported: {error}");
            }
            let _ = ready.send(window.0 as isize);
            let formats = Formats::new();
            // The session whose files are on the clipboard, and the state of the
            // clipboard after they were put there.
            let mut offered: Option<(String, u32)> = None;
            let mut seen = GetClipboardSequenceNumber();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let Some(share) = share.upgrade() else { break };
                if message.message == WM_CLIPBOARDUPDATE {
                    // Programs fill the clipboard in several steps.
                    thread::sleep(Duration::from_millis(50));
                    let now = GetClipboardSequenceNumber();
                    if std::mem::replace(&mut seen, now) != now
                        && let Some(content) = read(window, formats)
                    {
                        share.copied(content, None);
                    }
                } else if message.message == WM_APP && message.hwnd == window {
                    for command in receiver.try_iter() {
                        match command {
                            Command::ReadFor(session) => {
                                if let Some(content) = read(window, formats) {
                                    share.copied(content, Some(session));
                                }
                            }
                            Command::SetText(text) => {
                                if let Err(error) = write_text(window, formats, &text) {
                                    tracing::warn!("clipboard text: {error}");
                                }
                            }
                            Command::SetFiles(files) => {
                                let session = files.session.clone();
                                match OleSetClipboard(&data_object(files, formats)) {
                                    Ok(()) => {
                                        offered = Some((session, GetClipboardSequenceNumber()));
                                    }
                                    Err(error) => tracing::warn!("clipboard files: {error}"),
                                }
                            }
                            Command::Forget(session) => {
                                if let Some((_, sequence)) =
                                    offered.take_if(|(owner, _)| *owner == session)
                                    && sequence == GetClipboardSequenceNumber()
                                {
                                    let _ = OleSetClipboard(None);
                                }
                            }
                        }
                    }
                } else {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            let _ = DestroyWindow(window);
            OleUninitialize();
        });
    SystemClipboard {
        commands,
        window: window.recv().unwrap_or_default(),
    }
}

/// The text that is on the clipboard now.
pub fn text() -> Option<String> {
    let _open = Opened::new(HWND::default())?;
    unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.ok()?;
    read_text()
}

struct Opened;

impl Opened {
    /// Other programs may hold the clipboard for a moment.
    fn new(window: HWND) -> Option<Self> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Some(Self);
            }
            thread::sleep(Duration::from_millis(15));
        }
        None
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn read(window: HWND, formats: Formats) -> Option<Copied> {
    let _open = Opened::new(window)?;
    let has = |format: u16| unsafe { IsClipboardFormatAvailable(format as u32) }.is_ok();
    if has(formats.ours) || has(formats.secret) {
        return None;
    }
    unsafe {
        if has(CF_HDROP.0) {
            let files = HDROP(GetClipboardData(CF_HDROP.0 as u32).ok()?.0);
            let count = DragQueryFileW(files, u32::MAX, None);
            let path = |index| {
                let mut name = vec![0u16; DragQueryFileW(files, index, None) as usize + 1];
                let length = DragQueryFileW(files, index, Some(&mut name)) as usize;
                PathBuf::from(OsString::from_wide(&name[..length]))
            };
            return Some(Copied::Files((0..count).map(path).collect()));
        }
    }
    if !has(CF_UNICODETEXT.0) {
        return None;
    }
    read_text().map(Copied::Text)
}

/// The clipboard must be open.
fn read_text() -> Option<String> {
    unsafe {
        let memory = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?.0);
        let start = GlobalLock(memory).cast::<u16>();
        if start.is_null() {
            return None;
        }
        let text = std::slice::from_raw_parts(start, GlobalSize(memory) / 2);
        let length = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        let text = String::from_utf16_lossy(&text[..length]);
        let _ = GlobalUnlock(memory);
        Some(text)
    }
}

fn write_text(window: HWND, formats: Formats, text: &str) -> Result<()> {
    let _open = Opened::new(window).ok_or(E_FAIL)?;
    let utf16: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    unsafe {
        EmptyClipboard()?;
        for (format, data) in [
            (CF_UNICODETEXT.0, utf16.as_slice()),
            (formats.ours, &[1][..]),
        ] {
            let memory = global(data)?;
            if let Err(error) = SetClipboardData(format as u32, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(error);
            }
        }
    }
    Ok(())
}

fn global(data: &[u8]) -> Result<HGLOBAL> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
        let start = GlobalLock(memory).cast::<u8>();
        if start.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(E_FAIL.into());
        }
        start.copy_from_nonoverlapping(data.as_ptr(), data.len());
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

fn data_object(files: RemoteFiles, formats: Formats) -> IDataObject {
    FilesObject {
        files,
        formats,
        pasting: Cell::new(false),
    }
    .into()
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct FilesObject {
    files: RemoteFiles,
    formats: Formats,
    pasting: Cell<bool>,
}

impl FilesObject {
    /// A FILEGROUPDESCRIPTORW.
    fn descriptor(&self) -> Vec<u8> {
        const FLAGS: u32 = 0x8000_0000 // FD_UNICODE
            | 0x4000 // FD_PROGRESSUI
            | 0x40 // FD_FILESIZE
            | 0x20 // FD_WRITESTIME
            | 0x4; // FD_ATTRIBUTES
        let entries = &self.files.entries;
        let mut data = (entries.len() as u32).to_le_bytes().to_vec();
        for entry in entries.iter() {
            let mut item = [0u8; 592];
            let mut put = |at: usize, value: u32| {
                item[at..at + 4].copy_from_slice(&value.to_le_bytes());
            };
            put(0, FLAGS);
            put(36, if entry.folder { 0x10 } else { 0x80 });
            put(56, entry.modified as u32);
            put(60, (entry.modified >> 32) as u32);
            put(64, (entry.size >> 32) as u32);
            put(68, entry.size as u32);
            // Shorter than the field: `share` refuses longer paths.
            for (at, unit) in entry.path.encode_utf16().take(259).enumerate() {
                item[72 + 2 * at..74 + 2 * at].copy_from_slice(&unit.to_le_bytes());
            }
            data.extend(item);
        }
        data
    }
}

impl IDataObject_Impl for FilesObject_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> Result<STGMEDIUM> {
        let wanted = unsafe { wanted.as_ref() }.ok_or(E_POINTER)?;
        let formats = self.formats;
        let memory = |data: &[u8]| {
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 {
                    hGlobal: global(data)?,
                },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        };
        match wanted.cfFormat {
            format if format == formats.descriptor => memory(&self.descriptor()),
            format if format == formats.effect => memory(&1u32.to_le_bytes()), // copy
            format if format == formats.ours => memory(&[1]),
            format if format == formats.contents => {
                let file = self
                    .files
                    .open(wanted.lindex.max(0) as usize)
                    .ok_or(DV_E_LINDEX)?;
                let stream: IStream = FileStream(RefCell::new(file)).into();
                Ok(STGMEDIUM {
                    tymed: TYMED_ISTREAM.0 as u32,
                    u: STGMEDIUM_0 {
                        pstm: ManuallyDrop::new(Some(stream)),
                    },
                    pUnkForRelease: ManuallyDrop::new(None),
                })
            }
            _ => Err(DV_E_FORMATETC.into()),
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
        let formats = self.formats;
        let known = [
            formats.descriptor,
            formats.contents,
            formats.effect,
            formats.ours,
        ];
        match unsafe { wanted.as_ref() } {
            Some(wanted) if known.contains(&wanted.cfFormat) => S_OK,
            Some(_) => DV_E_FORMATETC,
            None => E_POINTER,
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, result: *mut FORMATETC) -> HRESULT {
        if let Some(result) = unsafe { result.as_mut() } {
            result.ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let format = |format: u16, tymed: i32| FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: tymed as u32,
        };
        unsafe {
            SHCreateStdEnumFmtEtc(&[
                format(self.formats.descriptor, TYMED_HGLOBAL.0),
                format(self.formats.contents, TYMED_ISTREAM.0),
                format(self.formats.effect, TYMED_HGLOBAL.0),
                format(self.formats.ours, TYMED_HGLOBAL.0),
            ])
        }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<'_, IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Lets Explorer paste in the background instead of freezing its window.
impl IDataObjectAsyncCapability_Impl for FilesObject_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _: Ref<'_, IBindCtx>) -> Result<()> {
        self.pasting.set(true);
        Ok(())
    }

    fn InOperation(&self) -> Result<BOOL> {
        Ok(self.pasting.get().into())
    }

    fn EndOperation(&self, _: HRESULT, _: Ref<'_, IBindCtx>, _: u32) -> Result<()> {
        self.pasting.set(false);
        Ok(())
    }
}

#[implement(IStream)]
struct FileStream(RefCell<RemoteFile>);

impl ISequentialStream_Impl for FileStream_Impl {
    fn Read(&self, buffer: *mut core::ffi::c_void, length: u32, read: *mut u32) -> HRESULT {
        if buffer.is_null() {
            return E_POINTER;
        }
        let buffer =
            unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), length as usize) };
        let mut file = self.0.borrow_mut();
        let mut done = 0;
        // Callers may take less than they asked for as the end of the file.
        while done < buffer.len() {
            match file.read(&mut buffer[done..]) {
                Ok(0) => break,
                Ok(count) => done += count,
                Err(error) => {
                    tracing::warn!("pasting a file failed: {error}");
                    return STG_E_READFAULT;
                }
            }
        }
        if !read.is_null() {
            unsafe { *read = done as u32 };
        }
        if done == buffer.len() { S_OK } else { S_FALSE }
    }

    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FileStream_Impl {
    fn Seek(&self, distance: i64, origin: STREAM_SEEK, position: *mut u64) -> Result<()> {
        let mut file = self.0.borrow_mut();
        let start = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => file.position,
            STREAM_SEEK_END => file.size,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        file.position = start
            .checked_add_signed(distance)
            .ok_or(STG_E_INVALIDFUNCTION)?;
        if !position.is_null() {
            unsafe { *position = file.position };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(
        &self,
        target: Ref<'_, IStream>,
        length: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> Result<()> {
        let target = target.ok()?;
        let mut file = self.0.borrow_mut();
        let mut buffer = vec![0; 64 * 1024];
        let mut done = 0;
        while done < length {
            let part = (length - done).min(buffer.len() as u64) as usize;
            let count = file
                .read(&mut buffer[..part])
                .map_err(|_| STG_E_READFAULT)?;
            if count == 0 {
                break;
            }
            unsafe { target.Write(buffer.as_ptr().cast(), count as u32, None) }.ok()?;
            done += count as u64;
        }
        for result in [read, written] {
            if !result.is_null() {
                unsafe { *result = done };
            }
        }
        Ok(())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, status: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        let status = unsafe { status.as_mut() }.ok_or(E_POINTER)?;
        *status = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: self.0.borrow().size,
            ..Default::default()
        };
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::tests::{folder_with_files, offered, pair};
    use windows::Win32::System::Ole::ReleaseStgMedium;

    /// Opens a folder window, pastes, waits for a file and closes the window.
    const EXPLORER_PASTE: &str = r#"
        Add-Type -Name Native -Namespace Test -MemberDefinition '
            [DllImport("user32.dll", CharSet = CharSet.Unicode)]
            public static extern System.IntPtr FindWindowEx(System.IntPtr parent, System.IntPtr after, string type, string title);
            [DllImport("user32.dll")]
            public static extern bool PostMessage(System.IntPtr window, uint message, System.IntPtr wide, System.IntPtr low);'
        function Find-View($window) {
            $zero = [IntPtr]::Zero
            $view = [Test.Native]::FindWindowEx($window, $zero, 'SHELLDLL_DefView', [NullString]::Value)
            if ($view -ne $zero) { return $view }
            $child = [Test.Native]::FindWindowEx($window, $zero, [NullString]::Value, [NullString]::Value)
            while ($child -ne $zero) {
                $view = Find-View $child
                if ($view -ne $zero) { return $view }
                $child = [Test.Native]::FindWindowEx($window, $child, [NullString]::Value, [NullString]::Value)
            }
            return $zero
        }
        function Paste-Into($folder, $last) {
            $shell = New-Object -ComObject Shell.Application
            $shell.Open($folder)
            for ($i = 0; $i -lt 50 -and -not $window; $i++) {
                Start-Sleep -Milliseconds 200
                $window = $shell.Windows() | Where-Object { $_.Document.Folder.Self.Path -eq $folder }
            }
            Start-Sleep 1
            # The command of Ctrl+V.
            $null = [Test.Native]::PostMessage((Find-View ([IntPtr]$window.HWND)), 0x111, [IntPtr]0x701A, [IntPtr]::Zero)
            for ($i = 0; $i -lt 50 -and -not (Test-Path -LiteralPath $last); $i++) { Start-Sleep -Milliseconds 200 }
            Start-Sleep 2
            $window.Quit()
        }
    "#;

    /// What Explorer does, without the clipboard of whoever runs the tests.
    #[test]
    fn explorer_can_read_names_and_contents() {
        let (here, there) = pair();
        let (root, large) = folder_with_files();
        let files = offered(&here, &there, &[root.join("資料夾")]);
        let entries = files.entries.clone();
        let formats = Formats::new();
        let object = data_object(files, formats);
        let wanted = |format: u16, index: i32, tymed: i32| FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index,
            tymed: tymed as u32,
        };
        unsafe {
            let format = wanted(formats.descriptor, -1, TYMED_HGLOBAL.0);
            assert!(object.QueryGetData(&format).is_ok());
            let mut medium = object.GetData(&format).unwrap();
            let memory = medium.u.hGlobal;
            let start = GlobalLock(memory).cast::<u8>();
            let data = std::slice::from_raw_parts(start, GlobalSize(memory));
            assert_eq!(data[0] as usize, entries.len());
            for (index, entry) in entries.iter().enumerate() {
                let item = &data[4 + index * 592..][..592];
                let units: Vec<u16> = item[72..]
                    .chunks(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .take_while(|unit| *unit != 0)
                    .collect();
                assert_eq!(String::from_utf16(&units).unwrap(), entry.path);
                assert_eq!(item[36] == 0x10, entry.folder);
            }
            let _ = GlobalUnlock(memory);
            ReleaseStgMedium(&mut medium);

            let index = entries.iter().position(|entry| entry.size > 0).unwrap();
            let format = wanted(formats.contents, index as i32, TYMED_ISTREAM.0);
            let mut medium = object.GetData(&format).unwrap();
            let stream = (*medium.u.pstm).clone().unwrap();
            let mut pasted = Vec::new();
            let mut buffer = vec![0u8; 300_000];
            loop {
                let mut count = 0;
                let result = stream.Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut count),
                );
                assert!(result.is_ok());
                pasted.extend_from_slice(&buffer[..count as usize]);
                if count == 0 {
                    break;
                }
            }
            assert!(pasted == large);
            drop(stream);
            ReleaseStgMedium(&mut medium);

            // A folder has no contents.
            let folder = entries.iter().position(|entry| entry.folder).unwrap();
            let format = wanted(formats.contents, folder as i32, TYMED_ISTREAM.0);
            assert!(object.GetData(&format).is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Copies and pastes with Explorer itself.
    /// cargo test --lib explorer_copies -- --ignored
    #[test]
    #[ignore = "replaces what is on the clipboard"]
    fn explorer_copies_and_pastes_between_two_computers() {
        let powershell = |script: String| {
            let status = std::process::Command::new("powershell")
                .args(["-NoProfile", "-STA", "-Command", &script])
                .status();
            assert!(status.unwrap().success());
        };
        let (here, there) = pair();
        let (root, large) = folder_with_files();
        let target = root.join("貼上");
        std::fs::create_dir(&target).unwrap();

        // Copied here, the list reaches the clipboard over there.
        there.use_system_clipboard();
        here.copied(Copied::Files(vec![root.join("資料夾")]), None);
        thread::sleep(Duration::from_secs(1));
        powershell(format!(
            "{EXPLORER_PASTE} Paste-Into '{}' '{}'",
            target.display(),
            target.join("資料夾\\空檔.txt").display()
        ));
        let pasted = std::fs::read(target.join("資料夾\\大檔.bin")).unwrap();
        assert!(pasted == large);
        assert!(target.join("資料夾\\空檔.txt").exists());
        assert!(target.join("資料夾\\空的").is_dir());
        let changed = |path: PathBuf| std::fs::metadata(path).unwrap().modified().unwrap();
        assert_eq!(
            changed(target.join("資料夾\\大檔.bin")),
            changed(root.join("資料夾\\大檔.bin"))
        );

        // What came from the other side is not sent back, and leaves the
        // clipboard together with the session.
        assert!(there.offers_made() == 0);
        there.disconnect("session");
        thread::sleep(Duration::from_millis(500));
        let window = HWND::default();
        assert!(read(window, Formats::new()).is_none());

        // Copied in Explorer, it is offered to the other side.
        let (here, _there) = pair();
        here.use_system_clipboard();
        powershell(format!(
            "Set-Clipboard -Path '{}'",
            root.join("資料夾").display()
        ));
        thread::sleep(Duration::from_millis(500));
        let offers = here.offers_made();
        assert!((1..=2).contains(&offers), "{offers}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
