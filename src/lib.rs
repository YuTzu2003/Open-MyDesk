//! Open-MyDesk: the parts that the desktop app and the coordination server are
//! made of. The app itself is in `app`, the server in `bin/server.rs`.
pub mod audio;
pub mod i18n;
pub mod network;
pub mod storage;
pub mod system;
pub mod video;

pub use network::{client, crypto, database, host, lan, p2p, protocol, receive, relay, share, stun};
pub use storage::{audit, config, history, peers};
pub use system::{clipboard, keyboard, keycodes, session, specs, wallpaper};
#[cfg(windows)]
pub use system::service;
