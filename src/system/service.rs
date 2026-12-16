//! Windows service that lets the host attach to the secure desktop (lock
//! screen, UAC) — the only way to see and control it, because only `SYSTEM`
//! holds a handle to `Winlogon`'s desktop.
//!
//! Three entry points:
//! * `install` / `uninstall` — register the service in the SCM; must run
//!   elevated. Called once by the UI with UAC consent.
//! * `run_as_service` — the executable's service-dispatcher entry point. The
//!   SCM calls `main` from `services.exe`'s host, we tell it we're running,
//!   and then drive a supervisor loop.
//! * `supervise` — the loop itself. It watches which desktop currently owns
//!   input (`Default`, `Winlogon`, `Screen-saver`) and keeps one helper
//!   process attached to that desktop at all times, re-spawning when the
//!   desktop switches.
//!
//! The helper process is just `open-mydesk.exe --service-helper`: the normal
//! app in headless mode. The service launches it with `lpDesktop` set so the
//! process's windows and input go to the active input desktop, and with
//! `SYSTEM`'s token (duplicated and re-sessioned onto the console session) so
//! it has the rights to touch `Winlogon` — the standard AnyDesk-style trick.

use std::{
    ffi::{OsStr, OsString},
    iter,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use windows::{
    Win32::{
        Foundation::{CloseHandle, GetLastError, HANDLE, LUID, WAIT_OBJECT_0},
        Security::{
            DuplicateTokenEx, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
            TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS,
            TOKEN_PRIVILEGES, TokenPrimary,
            AdjustTokenPrivileges, LookupPrivilegeValueW,
        },
        System::{
            RemoteDesktop::WTSGetActiveConsoleSessionId,
            Services::{
                CloseServiceHandle, CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW,
                QueryServiceStatus, RegisterServiceCtrlHandlerW, SC_MANAGER_ALL_ACCESS,
                SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
                SERVICE_AUTO_START, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
                SERVICE_ERROR_NORMAL, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
                SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_START,
                SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
                SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
                StartServiceCtrlDispatcherW, StartServiceW,
            },
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS,
                GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
            },
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
                GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW,
                TerminateProcess, WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

/// Service name as registered in the Windows SCM.
pub const SERVICE_NAME: &str = "OpenMyDeskService";
/// Human-readable display name.
pub const SERVICE_DISPLAY: &str = "Open-MyDesk Remote Service";
/// Description shown in `services.msc`.
pub const SERVICE_DESCRIPTION: &str =
    "Lets Open-MyDesk follow the Windows lock screen and administrator prompts.";

/// Argument that marks the executable as the service entry point.
pub const SERVICE_ARG: &str = "--run-as-service";
/// Argument the service passes to helper processes it spawns.
pub const HELPER_ARG: &str = "--service-helper";

/// Max desktop name length we care about (`Default`, `Winlogon`, `Screen-saver`).
const DESKTOP_NAME_CAP: usize = 128;

/// Launches `open-mydesk-service.exe --install` or `--uninstall` through
/// `ShellExecuteEx` with `runas`, so the UAC prompt appears. The service
/// executable is expected to live next to the main app's executable.
pub fn request_install(enable: bool) -> Result<()> {
    use windows::Win32::{
        Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0 as WAIT_OK},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::{GetExitCodeProcess, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    use windows::core::{HSTRING, w};

    let service = service_executable()?;
    let args = if enable { "--install" } else { "--uninstall" };
    let program = HSTRING::from(service.to_string_lossy().to_string());
    let arguments = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let started = ShellExecuteExW(&mut info);
        if com {
            CoUninitialize();
        }
        if let Err(error) = started {
            if error.code() == ERROR_CANCELLED.to_hresult() {
                bail!("使用者取消了系統管理員授權");
            }
            return Err(error).context("無法啟動 Open-MyDesk 服務安裝程式");
        }
        let finished = WaitForSingleObject(info.hProcess, 60_000) == WAIT_OK;
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        ensure!(finished && code == 0, "Windows 拒絕了這個設定（{code}）");
    }
    Ok(())
}

/// Returns the path of `open-mydesk-service.exe` next to the running binary.
fn service_executable() -> Result<PathBuf> {
    let running = std::env::current_exe().context("無法取得執行檔路徑")?;
    let folder = running
        .parent()
        .ok_or_else(|| anyhow!("執行檔沒有父資料夾"))?;
    let service = folder.join("open-mydesk-service.exe");
    ensure!(
        service.exists(),
        "找不到服務執行檔 {}（請確認安裝包有附上 open-mydesk-service.exe）",
        service.display()
    );
    Ok(service)
}

/// Global handle that the service control handler updates.
static STATUS_HANDLE: OnceLock<Mutex<usize>> = OnceLock::new();
/// Current reported state, in SCM's numeric form.
static CURRENT_STATE: AtomicU32 = AtomicU32::new(SERVICE_STOPPED.0);
/// Set by the control handler to ask the supervisor to exit.
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(iter::once(0)).collect()
}

fn pcwstr(buffer: &[u16]) -> PCWSTR {
    PCWSTR(buffer.as_ptr())
}

/// Installs the service. Must be called from an elevated process.
pub fn install(executable: &std::path::Path) -> Result<()> {
    let binary = executable
        .canonicalize()
        .with_context(|| format!("無法解析服務執行檔路徑：{}", executable.display()))?;
    let command = format!("\"{}\" {}", binary.display(), SERVICE_ARG);
    let name = wide(SERVICE_NAME);
    let display = wide(SERVICE_DISPLAY);
    let command_wide = wide(&command);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS)
            .context("無法開啟 Windows Service Manager，請以系統管理員身分執行")?;
        let service = CreateServiceW(
            scm,
            pcwstr(&name),
            pcwstr(&display),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            pcwstr(&command_wide),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        );
        let service = match service {
            Ok(handle) => handle,
            Err(error) => {
                let _ = CloseServiceHandle(scm);
                return Err(error).context("建立 Windows 服務失敗");
            }
        };
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
    }
    // Installation alone does not mean the service started successfully.
    start_now().context("服務已安裝，但啟動失敗")?;
    Ok(())
}

/// Removes the service.
pub fn uninstall() -> Result<()> {
    let name = wide(SERVICE_NAME);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS)
            .context("無法開啟 Windows Service Manager，請以系統管理員身分執行")?;
        let service = OpenServiceW(scm, pcwstr(&name), SERVICE_ALL_ACCESS);
        let service = match service {
            Ok(handle) => handle,
            Err(error) => {
                let _ = CloseServiceHandle(scm);
                return Err(error).context("找不到要移除的 Open-MyDesk 服務");
            }
        };
        let mut status = SERVICE_STATUS::default();
        let _ = QueryServiceStatus(service, &mut status);
        if status.dwCurrentState != SERVICE_STOPPED {
            use windows::Win32::System::Services::ControlService;
            let mut unused = SERVICE_STATUS::default();
            let _ = ControlService(service, SERVICE_CONTROL_STOP, &mut unused);
            // Give it up to 5 s to stop.
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let _ = QueryServiceStatus(service, &mut unused);
                if unused.dwCurrentState == SERVICE_STOPPED {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        let delete = DeleteService(service);
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
        delete.context("刪除服務失敗")?;
    }
    Ok(())
}

/// Whether the service is currently registered.
pub fn is_installed() -> bool {
    let name = wide(SERVICE_NAME);
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let service = OpenServiceW(scm, pcwstr(&name), SERVICE_QUERY_STATUS);
        if let Ok(handle) = service {
            let _ = CloseServiceHandle(handle);
            let _ = CloseServiceHandle(scm);
            true
        } else {
            let _ = CloseServiceHandle(scm);
            false
        }
    }
}

/// Whether the installed service is actually running, not merely registered.
pub fn is_running() -> bool {
    let name = wide(SERVICE_NAME);
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let service = OpenServiceW(scm, pcwstr(&name), SERVICE_QUERY_STATUS);
        let running = if let Ok(handle) = service {
            let mut status = SERVICE_STATUS::default();
            let result = QueryServiceStatus(handle, &mut status).is_ok()
                && status.dwCurrentState == SERVICE_RUNNING;
            let _ = CloseServiceHandle(handle);
            result
        } else {
            false
        };
        let _ = CloseServiceHandle(scm);
        running
    }
}

/// Starts the service immediately (no reboot wait). Best-effort.
fn start_now() -> Result<()> {
    let name = wide(SERVICE_NAME);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)?;
        let service = OpenServiceW(scm, pcwstr(&name), SERVICE_START);
        let result = match service {
            Ok(handle) => {
                let started = StartServiceW(handle, None);
                let _ = CloseServiceHandle(handle);
                started.map_err(anyhow::Error::from)
            }
            Err(error) => Err(error.into()),
        };
        let _ = CloseServiceHandle(scm);
        result?;
    }
    Ok(())
}

/// The service entry point: hands control to the SCM dispatcher. This is what
/// `open-mydesk-service.exe` calls from its `main`.
pub fn run_as_service() -> Result<()> {
    let name = wide(SERVICE_NAME);
    let entry = SERVICE_TABLE_ENTRYW {
        lpServiceName: PWSTR(name.as_ptr() as *mut u16),
        lpServiceProc: Some(service_main),
    };
    let null = SERVICE_TABLE_ENTRYW {
        lpServiceName: PWSTR::null(),
        lpServiceProc: None,
    };
    let table = [entry, null];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }
        .ok()
        .context("Windows Service 控制分派器啟動失敗；此執行檔只能由 SCM 以服務身分啟動")?;
    Ok(())
}

/// `SERVICE_MAIN_FUNCTIONW` callback.
unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = wide(SERVICE_NAME);
    let handle = unsafe {
        RegisterServiceCtrlHandlerW(PCWSTR(name.as_ptr()), Some(service_control_handler))
    };
    let Ok(handle) = handle else { return };
    STATUS_HANDLE
        .set(Mutex::new(handle.0 as usize))
        .ok();

    report_state(SERVICE_START_PENDING, 3000);
    report_state(SERVICE_RUNNING, 0);

    // Run the supervisor. Any panic inside gets caught so we still report
    // SERVICE_STOPPED to the SCM instead of leaving the process in limbo.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| supervise()));
    if let Err(panic) = outcome {
        tracing::error!(?panic, "service supervisor panicked");
    }
    report_state(SERVICE_STOPPED, 0);
}

unsafe extern "system" fn service_control_handler(control: u32) {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        STOP_REQUESTED.store(true, Ordering::Relaxed);
        report_state(SERVICE_STOP_PENDING, 10_000);
    }
}

fn report_state(state: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE, hint_ms: u32) {
    let Some(handle_lock) = STATUS_HANDLE.get() else {
        return;
    };
    let handle_value = *handle_lock.lock().unwrap_or_else(|p| p.into_inner());
    let handle = SERVICE_STATUS_HANDLE(handle_value as *mut _);
    let accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: hint_ms,
    };
    CURRENT_STATE.store(state.0, Ordering::Relaxed);
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

/// The supervisor loop: watch the active input desktop and grant the console
/// user DESKTOP_* access on the secure desktops (Winlogon / Screen-saver) so
/// the user-space app can `SetThreadDesktop` onto them and capture / inject.
///
/// This is the AnyDesk/UltraVNC-style trick: the user has no permission on
/// Winlogon by default, only SYSTEM does, so SYSTEM has to hand out access.
fn supervise() {
    match attach_to_console_winsta() {
        Ok(()) => tracing::info!("attached to WinSta0"),
        Err(error) => tracing::error!("attach to WinSta0 failed: {error:#}"),
    }

    // RustDesk-style path: supervise a child `open-mydesk.exe --service-helper`
    // in the active console session, launched with winlogon.exe's SYSTEM token
    // so it has access to every desktop (Default / Winlogon / Screen-saver)
    // without needing DACL manipulation. See RustDesk's src/server/service.rs.
    let mut helper: Option<HelperProcess> = None;
    let mut last_session: Option<u32> = None;
    let mut last_log: Option<(u32, String)> = None;
    let mut heartbeat = Instant::now();
    tracing::info!("supervise loop started");
    while !STOP_REQUESTED.load(Ordering::Relaxed) {
        let session_id = unsafe { WTSGetActiveConsoleSessionId() };
        let desktop = read_input_desktop_name().unwrap_or_else(|| "<unknown>".to_owned());
        let state = (session_id, desktop.clone());
        if last_log.as_ref() != Some(&state) {
            tracing::info!(
                session = session_id,
                desktop = %desktop,
                "input desktop state changed"
            );
            last_log = Some(state);
        } else if heartbeat.elapsed() >= Duration::from_secs(15) {
            tracing::info!(
                session = session_id,
                desktop = %desktop,
                "heartbeat"
            );
            heartbeat = Instant::now();
        }

        // Spawn or respawn the helper if the session changed, or if the
        // previous helper died.
        let session_changed = last_session != Some(session_id);
        let helper_dead = helper.as_mut().map_or(true, |h| !h.alive());
        if session_id != 0xFFFF_FFFF && (session_changed || helper_dead) {
            if let Some(mut old) = helper.take() {
                old.kill();
            }
            match spawn_helper(session_id) {
                Ok(child) => {
                    tracing::info!(
                        session = session_id,
                        pid = child.process_id,
                        "spawned helper as SYSTEM in session"
                    );
                    helper = Some(child);
                    last_session = Some(session_id);
                }
                Err(error) => {
                    let text = format!("{error:#}");
                    if text.contains("0x800703F0") || text.contains("no winlogon.exe") {
                        // Session has no logged-in user yet; silently retry.
                        thread::sleep(Duration::from_secs(2));
                    } else {
                        tracing::warn!(session = session_id, error = text, "helper spawn failed");
                        thread::sleep(Duration::from_millis(1000));
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
    if let Some(mut old) = helper.take() {
        old.kill();
    }
    tracing::info!("supervise loop exiting");
}

/// Opens the named desktop in `winsta0` as SYSTEM, merges a new ACE granting
/// the console user's SID `GENERIC_ALL` into its DACL, and writes it back.
/// Kept as reference: current supervise() uses `spawn_helper` instead, which
/// runs as SYSTEM and needs no DACL changes.
#[allow(dead_code)]
fn grant_user_desktop_access(session_id: u32, desktop_name: &str) -> Result<()> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{
            ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID,
            TOKEN_USER, TokenUser,
            Authorization::{
                EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_WINDOW_OBJECT,
                SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
            },
        },
        System::{
            RemoteDesktop::WTSQueryUserToken,
            StationsAndDesktops::{CloseDesktop, DESKTOP_CONTROL_FLAGS, HDESK, OpenDesktopW},
        },
    };
    use windows::core::PCWSTR;
    let no_inheritance = windows::Win32::Security::ACE_FLAGS(0);

    // Open the target desktop as SYSTEM with the rights we need to edit its DACL.
    let desktop_wide = wide(desktop_name);
    // DESKTOP_READOBJECTS | WRITE_DAC | READ_CONTROL.
    let access = DESKTOP_READOBJECTS.0 | 0x0004_0000 /* WRITE_DAC */ | 0x0002_0000 /* READ_CONTROL */;
    let desktop: HDESK = unsafe {
        OpenDesktopW(
            PCWSTR(desktop_wide.as_ptr()),
            DESKTOP_CONTROL_FLAGS(0),
            false,
            access,
        )
    }
    .with_context(|| format!("OpenDesktop({desktop_name}) 失敗"))?;

    let result = (|| -> Result<()> {
        // Get the console user's SID.
        let mut user_token = HANDLE::default();
        unsafe {
            WTSQueryUserToken(session_id, &mut user_token).context("WTSQueryUserToken 失敗")?;
        }
        let mut sid_buf = [0u8; 256];
        let sid_ptr: PSID = unsafe {
            let mut length = 0u32;
            GetTokenInformation(
                user_token,
                TokenUser,
                Some(sid_buf.as_mut_ptr().cast()),
                sid_buf.len() as u32,
                &mut length,
            )
            .context("GetTokenInformation 失敗")?;
            let _ = CloseHandle(user_token);
            let user = &*(sid_buf.as_ptr() as *const TOKEN_USER);
            user.User.Sid
        };

        // Fetch current DACL.
        let mut old_dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            GetSecurityInfo(
                HANDLE(desktop.0),
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut old_dacl),
                None,
                Some(&mut sd),
            )
            .ok()
            .context("GetSecurityInfo 失敗")?;
        }
        // Safety: if the OS gave us no DACL, writing one back would REPLACE
        // the implicit full-access with just our entry, locking SYSTEM out of
        // Winlogon. Abort and let the user investigate instead.
        if old_dacl.is_null() {
            if !sd.is_invalid() {
                unsafe { let _ = LocalFree(Some(HLOCAL(sd.0 as *mut _))); }
            }
            bail!("GetSecurityInfo 回傳 NULL DACL，拒絕覆寫以免鎖掉 SYSTEM");
        }

        // Build a new ACE.
        let mut ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: 0x10000000, // GENERIC_ALL
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: no_inheritance,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: Default::default(),
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: PWSTR(sid_ptr.0 as *mut u16),
            },
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let err = unsafe { SetEntriesInAclW(Some(&mut [ea][..]), Some(old_dacl), &mut new_dacl) };
        if !sd.is_invalid() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sd.0 as *mut _)));
            }
        }
        if err.0 != 0 {
            return Err(anyhow!("SetEntriesInAcl 失敗：{err:?}"));
        }

        // Write the merged DACL back.
        let write = unsafe {
            SetSecurityInfo(
                HANDLE(desktop.0),
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new_dacl),
                None,
            )
            .ok()
        };
        if !new_dacl.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(new_dacl as *mut _)));
            }
        }
        let _ = ea;
        write.context("SetSecurityInfo 失敗")
    })();

    unsafe {
        let _ = CloseDesktop(desktop);
    }
    result
}

/// Opens the console session's "WinSta0" and makes it this process's window
/// station. Required for any desktop/input call to see the user's session
/// instead of the empty service-session window station.
fn attach_to_console_winsta() -> Result<()> {
    use windows::Win32::System::StationsAndDesktops::{OpenWindowStationW, SetProcessWindowStation};
    let name = wide("WinSta0");
    unsafe {
        let hwinsta = OpenWindowStationW(PCWSTR(name.as_ptr()), false, 0x000F_037F /* WINSTA_ALL_ACCESS */)
            .context("OpenWindowStation(WinSta0) 失敗")?;
        SetProcessWindowStation(hwinsta).context("SetProcessWindowStation 失敗")?;
        // Don't close hwinsta: the process now uses it as its station.
    }
    Ok(())
}

/// Reads the name of the currently active input desktop (`Default`, `Winlogon`,
/// `Screen-saver`...).
pub fn read_input_desktop_name() -> Option<String> {
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
            .ok()?;
        let mut buffer = [0u16; DESKTOP_NAME_CAP];
        let mut needed = 0u32;
        let read = GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * 2) as u32,
            Some(&mut needed),
        );
        let _ = CloseDesktop(desktop);
        read.ok()?;
        let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..length]))
    }
}

/// A running helper process.
struct HelperProcess {
    handle: HANDLE,
    #[allow(dead_code)]
    process_id: u32,
}

impl HelperProcess {
    fn alive(&mut self) -> bool {
        unsafe { WaitForSingleObject(self.handle, 0) != WAIT_OBJECT_0 }
    }
    fn kill(&mut self) {
        unsafe {
            let _ = TerminateProcess(self.handle, 1);
            let _ = WaitForSingleObject(self.handle, 3000);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Spawns `open-mydesk.exe --service-helper` in `session_id` on `winsta0\<desktop>`.
///
/// Token strategy: use the console user's token (via `WTSQueryUserToken`) so
/// the helper runs *as the user* and reads the user's config. Because the
/// service is `SYSTEM`, the token we hand to `CreateProcessAsUser` carries the
/// SeAssignPrimaryTokenPrivilege/SeIncreaseQuotaPrivilege needed — SYSTEM has
/// these by default. Access to `Winlogon` on the target `lpDesktop` is granted
/// because the service, as `SYSTEM`, launches the process there and `SYSTEM`
/// has access to every desktop.
/// Spawns `open-mydesk.exe --service-helper` in `session_id` on the Default
/// desktop, as SYSTEM, by stealing `winlogon.exe`'s token in that session and
/// duplicating it into a primary token for CreateProcessAsUser. This is how
/// RustDesk (and AnyDesk / UltraVNC) get a helper that can later follow the
/// Winlogon desktop with `SetThreadDesktop`.
fn spawn_helper(session_id: u32) -> Result<HelperProcess> {
    ensure!(session_id != 0xFFFF_FFFF, "沒有作用中的使用者 session");
    enable_privilege_for_self("SeTcbPrivilege")?;
    enable_privilege_for_self("SeAssignPrimaryTokenPrivilege")?;
    enable_privilege_for_self("SeIncreaseQuotaPrivilege")?;

    let winlogon_token = winlogon_token_in_session(session_id)
        .with_context(|| format!("找不到 session {session_id} 的 winlogon.exe（no winlogon.exe）"))?;

    let mut primary = HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            winlogon_token,
            TOKEN_ALL_ACCESS,
            None,
            windows::Win32::Security::SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
        .context("DuplicateTokenEx(winlogon) 失敗")?;
        let _ = CloseHandle(winlogon_token);
    }

    let exe = helper_executable()?;
    let command = format!("\"{}\" {}", exe.display(), HELPER_ARG);
    let mut command_wide: Vec<u16> =
        OsString::from(command).encode_wide().chain(iter::once(0)).collect();
    // Start on Default; the helper's capture / input thread will
    // `SetThreadDesktop` to follow the active input desktop (Winlogon,
    // Screen-saver) as SYSTEM.
    let mut desktop_wide: Vec<u16> =
        OsString::from("winsta0\\Default").encode_wide().chain(iter::once(0)).collect();

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_wide.as_mut_ptr()),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    let launched = unsafe {
        CreateProcessAsUserW(
            Some(primary),
            PCWSTR::null(),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT | windows::Win32::System::Threading::CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut info,
        )
    };
    unsafe {
        let _ = CloseHandle(primary);
    }
    launched.context("CreateProcessAsUser(winlogon token) 啟動 helper 失敗")?;
    unsafe {
        let _ = CloseHandle(info.hThread);
    }
    let _ = startup;
    Ok(HelperProcess {
        handle: info.hProcess,
        process_id: info.dwProcessId,
    })
}

/// Enumerates processes to find `winlogon.exe` running in `session_id`, then
/// opens its token. Returns a HANDLE to the token — the caller must
/// `CloseHandle` it.
fn winlogon_token_in_session(session_id: u32) -> Result<HANDLE> {
    use windows::Win32::{
        Foundation::CloseHandle as CH,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{OpenProcess, PROCESS_QUERY_INFORMATION},
        },
    };

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .context("CreateToolhelp32Snapshot 失敗")?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found: Option<u32> = None;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("winlogon.exe") {
                    let mut sid = 0u32;
                    if ProcessIdToSessionId(entry.th32ProcessID, &mut sid).is_ok()
                        && sid == session_id
                    {
                        found = Some(entry.th32ProcessID);
                        break;
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CH(snapshot);
        let pid = found.ok_or_else(|| anyhow!("no winlogon.exe in session {session_id}"))?;
        let process = OpenProcess(PROCESS_QUERY_INFORMATION, false, pid)
            .with_context(|| format!("OpenProcess(winlogon {pid}) 失敗"))?;
        let mut token = HANDLE::default();
        let got = OpenProcessToken(
            process,
            TOKEN_ACCESS_MASK(TOKEN_ALL_ACCESS.0),
            &mut token,
        );
        let _ = CloseHandle(process);
        got.context("OpenProcessToken(winlogon) 失敗")?;
        Ok(token)
    }
}

fn enable_privilege_for_self(name: &str) -> Result<()> {
    let name_wide = wide(name);
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ACCESS_MASK(TOKEN_ADJUST_PRIVILEGES.0 | 0x0008),
            &mut token,
        )
        .context("OpenProcessToken 失敗")?;
        let mut luid = LUID::default();
        let look = LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name_wide.as_ptr()), &mut luid);
        if look.is_err() {
            let _ = CloseHandle(token);
            return Err(anyhow!("LookupPrivilegeValue({name}) 失敗"));
        }
        let mut tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let adj = AdjustTokenPrivileges(token, false, Some(&mut tp), 0, None, None);
        let err = GetLastError();
        let _ = CloseHandle(token);
        if adj.is_err() {
            return Err(anyhow!("AdjustTokenPrivileges({name}) 失敗：{err:?}"));
        }
    }
    Ok(())
}

/// Resolves `open-mydesk.exe` next to the service binary, which is how the
/// installer lays the files out.
fn helper_executable() -> Result<PathBuf> {
    let service = std::env::current_exe().context("無法取得服務執行檔路徑")?;
    let folder = service
        .parent()
        .ok_or_else(|| anyhow!("服務執行檔沒有父資料夾"))?;
    let helper = folder.join("open-mydesk.exe");
    if !helper.exists() {
        bail!("helper 執行檔不在 {}", helper.display());
    }
    Ok(helper)
}
