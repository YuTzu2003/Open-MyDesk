//! What the operating system knows and does.
use std::{
    collections::HashMap,
    sync::{
        Mutex, OnceLock,
        mpsc::{Receiver, Sender, channel},
    },
};

use crate::share::RemoteFiles;

#[cfg_attr(unix, path = "unix/clipboard.rs")]
pub mod clipboard;
pub mod keyboard;
pub mod keycodes;
#[cfg_attr(unix, path = "unix/session.rs")]
pub mod session;
#[cfg(windows)]
pub mod service;
pub mod specs;
pub mod wallpaper;

static FILE_DROP_ROUTES: OnceLock<Mutex<HashMap<String, Sender<RemoteFiles>>>> = OnceLock::new();

/// Begins routing parsed files for one session to the FileDrop save worker.
pub fn receive_file_drop(session: String) -> Receiver<RemoteFiles> {
    let (sender, receiver) = channel();
    FILE_DROP_ROUTES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(session, sender);
    receiver
}

/// Stops routing files from a session that has ended.
pub fn stop_receiving_file_drop(session: &str) {
    if let Some(routes) = FILE_DROP_ROUTES.get() {
        routes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session);
    }
}

/// True when there is a file-drop receiver registered for this session, so the
/// share layer can distinguish "mobile-app file-drop" from "regular clipboard
/// file offer" and send specific status messages back.
pub(crate) fn has_file_drop_route(session: &str) -> bool {
    FILE_DROP_ROUTES.get().is_some_and(|routes| {
        routes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains_key(session)
    })
}

/// Delivers parsed clipboard file offers to a registered FileDrop worker.
/// Returns the files unchanged when no such session is registered.
pub(crate) fn route_received_files(files: RemoteFiles) -> Result<(), RemoteFiles> {
    let session = files.session.clone();
    let sender = FILE_DROP_ROUTES.get().and_then(|routes| {
        routes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&session)
            .cloned()
    });
    match sender {
        // Propagate send failure as `Err(files)` so the caller can fall back to
        // the system clipboard when the file-drop receiver has already dropped.
        Some(sender) => sender.send(files).map_err(|error| error.0),
        None => Err(files),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::tests::{folder_with_files, offered, pair};
    use std::time::Duration;

    #[test]
    fn file_drop_routes_remote_files_by_session() {
        let (source, sink) = pair();
        let (root, _) = folder_with_files();
        let files = offered(&source, &sink, &[root.join("資料夾")]);
        let session = files.session.clone();
        let incoming = receive_file_drop(session.clone());

        assert!(route_received_files(files).is_ok());
        let received = incoming.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            received
                .entries
                .iter()
                .any(|entry| entry.path == "資料夾\\大檔.bin")
        );

        stop_receiving_file_drop(&session);
        let _ = std::fs::remove_dir_all(root);
    }
}
