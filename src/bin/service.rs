//! Windows service wrapper for Open-MyDesk. Three modes, by argv:
//!
//!   open-mydesk-service.exe --install     — register the service (needs UAC)
//!   open-mydesk-service.exe --uninstall   — remove the service (needs UAC)
//!   open-mydesk-service.exe --run-as-service
//!                                         — the service entry point itself;
//!                                           invoked by the SCM, not by hand
//!
//! With no argument, prints usage.
#![cfg_attr(not(any(debug_assertions, test)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use remotedesk::service;

    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    match mode {
        service::SERVICE_ARG => {
            // Log to C:\ProgramData\Open-MyDesk\service.log so we can see what
            // the service is doing when it misbehaves from under the SCM.
            setup_service_log();
            if let Err(error) = service::run_as_service() {
                show_error(&format!("Open-MyDesk 服務啟動失敗：{error:#}"));
                std::process::exit(1);
            }
        }
        "" => {
            show_info(
                "Open-MyDesk 服務外殼 — 請用以下指令操作（需系統管理員身分）：\n\n\
                 安裝並啟動服務：\n    open-mydesk-service.exe --install\n\n\
                 移除服務：\n    open-mydesk-service.exe --uninstall\n\n\
                 這個程式不能用雙擊啟動，只能由 Windows SCM 以服務身分啟動。",
            );
        }
        "--install" => match service::install(&std::env::current_exe().unwrap()) {
            Ok(()) => show_info("Open-MyDesk 服務已安裝並啟動。"),
            Err(error) => {
                show_error(&format!("安裝失敗：{error:#}"));
                std::process::exit(1);
            }
        },
        "--uninstall" => match service::uninstall() {
            Ok(()) => show_info("Open-MyDesk 服務已移除。"),
            Err(error) => {
                show_error(&format!("移除失敗：{error:#}"));
                std::process::exit(1);
            }
        },
        other => {
            show_error(&format!("未知參數：{other}\n支援：--install / --uninstall / --run-as-service"));
            std::process::exit(2);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("open-mydesk-service 僅在 Windows 上執行。");
    std::process::exit(1);
}

#[cfg(windows)]
fn setup_service_log() {
    use std::fs::OpenOptions;
    use std::sync::Mutex;
    use tracing_subscriber::{EnvFilter, fmt};

    let dir = std::path::PathBuf::from("C:\\ProgramData\\Open-MyDesk");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("service.log");
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let _ = fmt()
        .with_env_filter(EnvFilter::new("info,remotedesk=debug"))
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .try_init();
    tracing::info!("---- service started ----");
    tracing::info!(
        "exe={:?}, log={:?}",
        std::env::current_exe().ok(),
        path
    );
}

#[cfg(windows)]
fn show_info(message: &str) {
    use std::iter;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let wide: Vec<u16> = std::ffi::OsStr::new(message)
        .encode_wide()
        .chain(iter::once(0))
        .collect();
    let title: Vec<u16> = std::ffi::OsStr::new("Open-MyDesk 服務")
        .encode_wide()
        .chain(iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(windows)]
fn show_error(message: &str) {
    use std::iter;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let wide: Vec<u16> = std::ffi::OsStr::new(message)
        .encode_wide()
        .chain(iter::once(0))
        .collect();
    let title: Vec<u16> = std::ffi::OsStr::new("Open-MyDesk 服務")
        .encode_wide()
        .chain(iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}
