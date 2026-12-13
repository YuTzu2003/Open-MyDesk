use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use remotedesk::relay::run_server;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let mut listen = "0.0.0.0:9001".parse::<SocketAddr>()?;
    let mut data_dir: Option<PathBuf> = None;
    let mut cert: Option<PathBuf> = None;
    let mut key: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().context("missing value for --listen")?.parse()?,
            "--data" => {
                data_dir = Some(PathBuf::from(
                    args.next().context("missing value for --data")?,
                ))
            }
            "--tls-cert" => {
                cert = Some(PathBuf::from(
                    args.next().context("missing value for --tls-cert")?,
                ))
            }
            "--tls-key" => {
                key = Some(PathBuf::from(
                    args.next().context("missing value for --tls-key")?,
                ))
            }
            "--help" | "-h" => {
                println!("Open-MyDesk coordination server
Usage: Open-MyDesk-Server [--listen HOST:PORT] [--data DIRECTORY] [--tls-cert CERT.pem --tls-key KEY.pem]

Data directory precedence: --data, then the REMOTEDESK_DATA environment variable,
then a 'remotedesk-data' folder beside the executable. The executable-relative
default keeps the database next to the .exe no matter where it is launched from,
so the server is portable: copy the folder and it carries its own database.

Without TLS certificate arguments, the server uses plain WebSocket (ws://), intended for local testing.
For internet use, terminate TLS at this server or a trusted reverse proxy and configure clients with wss://.");
                return Ok(());
            }
            _ => bail!("unknown argument: {arg}"),
        }
    }
    let tls = match (cert, key) {
        (Some(cert), Some(key)) => Some((cert, key)),
        (None, None) => None,
        _ => bail!("--tls-cert and --tls-key must be supplied together"),
    };
    let data_dir = resolve_data_dir(data_dir);
    tracing::info!(path = %data_dir.display(), "using server data directory");
    run_server(listen, data_dir, tls).await
}

/// Resolves where the relay keeps its SQLite database and device registry.
///
/// An explicit `--data` path is used verbatim (the operator chose it). With no
/// `--data`, the first candidate that is actually writable wins, tried in this
/// order:
/// 1. `REMOTEDESK_DATA` (a relative value is anchored to the executable dir,
///    never the current working directory),
/// 2. a `remotedesk-data` folder beside the executable (the portable default:
///    copy the `.exe` anywhere and its database travels with it),
/// 3. `%ProgramData%\RemoteDesk\Server` (used when the exe lives somewhere
///    non-writable such as Program Files after an MSI install),
/// 4. `%LOCALAPPDATA%\RemoteDesk\Server`.
///
/// Each candidate is write-probed (create the directory, then create+delete a
/// temp file) so an install under Program Files transparently falls through to
/// ProgramData instead of failing at startup.
fn resolve_data_dir(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir;
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(env) = std::env::var_os("REMOTEDESK_DATA") {
        candidates.push(anchor_to_exe(PathBuf::from(env)));
    }
    if let Some(dir) = exe_dir() {
        candidates.push(dir.join("remotedesk-data"));
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        candidates.push(
            PathBuf::from(program_data)
                .join("RemoteDesk")
                .join("Server"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("RemoteDesk").join("Server"));
    }
    for candidate in &candidates {
        if dir_is_writable(candidate) {
            return candidate.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("./remotedesk-data"))
}

fn exe_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

/// Anchors a relative path to the executable directory so the data location is
/// stable regardless of the working directory the server was launched from.
fn anchor_to_exe(path: PathBuf) -> PathBuf {
    if path.is_relative() {
        if let Some(dir) = exe_dir() {
            return dir.join(path);
        }
    }
    path
}

fn dir_is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".rd-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}
