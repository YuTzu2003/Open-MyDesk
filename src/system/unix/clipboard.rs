//! The clipboard of macOS and Linux. Neither reports changes, so it is looked at
//! now and then, but only while a session shares it.
use std::{
    path::PathBuf,
    sync::{
        Weak,
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread,
    time::Duration,
};

use arboard::Clipboard;

use crate::share::{Copied, RemoteFiles, Share};

const INTERVAL: Duration = Duration::from_millis(700);

enum Command {
    ReadFor(String),
    SetText(String),
}

pub struct SystemClipboard {
    commands: Sender<Command>,
    share: Weak<Share>,
}

impl SystemClipboard {
    /// Reports the present contents for one session.
    pub fn read_for(&self, session: String) {
        let _ = self.commands.send(Command::ReadFor(session));
    }

    pub fn set_text(&self, text: String) {
        let _ = self.commands.send(Command::SetText(text));
    }

    /// Files that arrive while they are pasted exist on Windows only.
    pub fn set_files(&self, files: RemoteFiles) {
        if crate::system::route_received_files(files).is_ok() {
            return;
        }
        if let Some(share) = self.share.upgrade() {
            share.tell("對方複製了檔案，但這台電腦的系統還不支援貼上對方的檔案");
        }
    }

    pub fn forget(&self, _: String) {}
}

#[derive(Clone, PartialEq)]
enum Content {
    Text(String),
    Files(Vec<PathBuf>),
}

fn read(clipboard: &mut Clipboard) -> Option<Content> {
    if let Ok(files) = clipboard.get().file_list()
        && !files.is_empty()
    {
        return Some(Content::Files(files));
    }
    clipboard.get_text().ok().map(Content::Text)
}

fn copied(content: Content) -> Copied {
    match content {
        Content::Text(text) => Copied::Text(text),
        Content::Files(files) => Copied::Files(files),
    }
}

pub fn start(share: Weak<Share>) -> SystemClipboard {
    let (commands, receiver) = channel();
    let weak = share.clone();
    let _ = thread::Builder::new()
        .name("clipboard".to_owned())
        .spawn(move || {
            // What is pasted on X11 comes from here, so this has to stay.
            let mut clipboard = None;
            // `None` until it was looked at in this session.
            let mut seen: Option<Option<Content>> = None;
            loop {
                let command = match receiver.recv_timeout(INTERVAL) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let Some(share) = weak.upgrade() else { return };
                if command.is_none() && !share.in_use() {
                    seen = None;
                    continue;
                }
                if clipboard.is_none() {
                    clipboard = Clipboard::new().ok();
                }
                let Some(clipboard) = &mut clipboard else {
                    continue;
                };
                match command {
                    Some(Command::SetText(text)) => {
                        if let Err(error) = clipboard.set_text(text.clone()) {
                            tracing::warn!("clipboard text: {error}");
                        }
                        seen = Some(Some(Content::Text(text)));
                    }
                    Some(Command::ReadFor(session)) => {
                        let content = read(clipboard);
                        seen = Some(content.clone());
                        if let Some(content) = content {
                            share.copied(copied(content), Some(session));
                        }
                    }
                    None => {
                        let content = read(clipboard);
                        let before = seen.replace(content.clone());
                        if before.is_some_and(|before| before != content)
                            && let Some(content) = content
                        {
                            share.copied(copied(content), None);
                        }
                    }
                }
            }
        });
    SystemClipboard { commands, share }
}

/// The text that is on the clipboard now.
pub fn text() -> Option<String> {
    Clipboard::new().ok()?.get_text().ok()
}
