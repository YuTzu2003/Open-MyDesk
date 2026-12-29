//! The Windows session this app runs in, and taking it over from Windows Remote
//! Desktop.
//!
//! Windows shows a session either on the physical screen or in a Remote Desktop
//! window. Moving it to the physical screen ends Remote Desktop, but needs
//! administrator rights that nobody is there to confirm when a controller
//! connects. Enabling the feature therefore registers a scheduled task once, with
//! the user's approval. It can do nothing but move the session of that user.
use std::{
    os::windows::process::CommandExt as _,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HANDLE, HLOCAL,
            LocalFree, POINT, WAIT_OBJECT_0,
        },
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Registry::{
                HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
                RegSetKeyValueW,
            },
            RemoteDesktop::{
                ProcessIdToSessionId, WTS_CURRENT_SESSION, WTSConnectState, WTSDisconnected,
                WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
            },
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS,
                GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, INFINITE,
                OpenProcessToken, SetEvent, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, GetCursorPos, SW_HIDE},
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows refuses this in exactly the situations in which it also refuses
/// screen capture and input: on the lock screen, at an administrator prompt, and
/// in a Windows Remote Desktop session whose window is closed or minimized.
pub fn screen_available() -> bool {
    if unsafe { GetCursorPos(&mut POINT::default()) }.is_err() {
        return false;
    }
    // Non-Default input desktop (Winlogon / Screen-saver / another session)
    // means the mobile client just sees the lock-screen hint, since the
    // user-side SetThreadDesktop approach doesn't work reliably across
    // sessions on real machines.
    // A normal user can be denied access to the Winlogon desktop. Treat an
    // unreadable desktop as unavailable instead of attempting user-session
    // capture and input against the secure desktop.
    on_default_desktop().unwrap_or(false)
}

/// Attaches the current thread to whichever desktop is currently receiving
/// input (`Default`, `Winlogon`, `Screen-saver`). The thread must have no
/// windows, so only the capture / input threads use this. Needs either SYSTEM
/// rights or a DACL grant from the Open-MyDesk service.
///
/// Rate-limited and desktop-name-cached per thread: the hot paths call this
/// every capture frame and every input action, and OpenInputDesktop allocates
/// a user-handle every call. The previous version leaked those handles,
/// eventually starving the whole desktop of USER-handle slots (mouse and
/// windows freeze across the whole login session). This version opens at most
/// every 500 ms, compares the current input-desktop name against a thread-local
/// cache, and `CloseDesktop`s the old handle when switching.
/// Reads the name of the currently active input desktop. Used by
/// `screen_available` to distinguish Default (user desktop) from Winlogon /
/// Screen-saver (secure desktops we can't capture without the per-session
/// helper architecture).
fn read_input_desktop_name() -> Option<String> {
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
            .ok()?;
        let mut buffer = [0u16; 64];
        let mut needed = 0u32;
        let read = GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            Some(&mut needed),
        );
        let _ = CloseDesktop(desktop);
        read.ok()?;
        let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..length]))
    }
}

/// Whether the currently active input desktop is the user's normal desktop. A
/// different desktop (`Winlogon`, `Screen-saver`, custom secure desktops) means
/// the lock screen or an administrator prompt is in front.
fn on_default_desktop() -> Option<bool> {
    Some(read_input_desktop_name()?.eq_ignore_ascii_case("Default"))
}

/// Whether Windows Remote Desktop took this session over from the physical
/// screen. Stays true after its window was closed.
pub fn in_remote_desktop() -> bool {
    let mut session = 0;
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_ok()
            && WTSGetActiveConsoleSessionId() != session
    }
}

/// A minimized RDP client may stop providing a screen while staying connected.
pub fn remote_desktop_disconnected() -> bool {
    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    unsafe {
        if WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSConnectState,
            &mut buffer,
            &mut bytes,
        )
        .is_err()
        {
            return false;
        }
        let disconnected = !buffer.is_null()
            && bytes as usize >= size_of::<i32>()
            && buffer.0.cast::<i32>().read_unaligned() == WTSDisconnected.0;
        WTSFreeMemory(buffer.0.cast());
        disconnected
    }
}

/// Locks the Windows workstation so the physical screen requires sign-in.
pub fn lock_workstation() -> Result<()> {
    unsafe { windows::Win32::System::Shutdown::LockWorkStation() }.context("無法鎖定電腦螢幕")
}

/// Other systems have to allow being seen and controlled first.
pub fn obstacle() -> Option<(&'static str, bool)> {
    None
}

pub fn ask_permission() {}

/// Starts the app without its window.
pub const BACKGROUND: &str = "--background";
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("Open-MyDesk");

fn run_command() -> Result<String> {
    let program = std::env::current_exe()?;
    Ok(format!("\"{}\" {BACKGROUND}", program.display()))
}

/// Whether this copy of the app starts when the user signs in.
pub fn starts_at_login() -> bool {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let length = text.iter().position(|unit| *unit == 0).unwrap_or(0);
    found.is_ok()
        && run_command().is_ok_and(|command| String::from_utf16_lossy(&text[..length]) == command)
}

pub fn set_start_at_login(enabled: bool) -> Result<()> {
    unsafe {
        if enabled {
            let command = HSTRING::from(run_command()?);
            let bytes = (command.len() + 1) * 2;
            let data = Some(command.as_ptr().cast());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_NAME,
                REG_SZ.0,
                data,
                bytes as u32,
            )
            .ok()?;
        } else if starts_at_login() {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).ok()?;
        }
    }
    Ok(())
}

/// The running app of this Windows user with these settings.
pub struct Instance(isize);

impl Instance {
    /// `None` if it runs already. Unless started in the background, that one
    /// then shows its window.
    pub fn claim(data: &std::path::Path, background: bool) -> Result<Option<Self>> {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut hash = DefaultHasher::new();
        data.to_string_lossy().to_lowercase().hash(&mut hash);
        let name = HSTRING::from(format!("Local\\Open-MyDesk-{:016x}", hash.finish()));
        unsafe {
            let event = CreateEventW(None, false, false, &name)?;
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return Ok(Some(Self(event.0 as isize)));
            }
            if !background {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(event);
            }
            let _ = CloseHandle(event);
        }
        Ok(None)
    }

    /// Blocks until the app was started once more.
    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(HANDLE(self.0 as *mut _), INFINITE) == WAIT_OBJECT_0 }
    }
}

/// Whether `take_over` was enabled for this Windows user.
pub fn can_take_over() -> bool {
    let query = || -> Result<bool> { Ok(schtasks(&["/query", "/tn", &task_name()?])?.0) };
    query().unwrap_or(false)
}

/// Ends Windows Remote Desktop. The session continues, unlocked, on the physical
/// screen. Blocks until that happened.
pub fn take_over() -> Result<()> {
    let (started, message) = schtasks(&["/run", "/tn", &task_name()?])?;
    ensure!(started, "{message}");
    let start = Instant::now();
    while in_remote_desktop() {
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "Windows 沒有把畫面移回實體螢幕，這個帳號可能沒有系統管理員權限"
        );
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Registers or removes the task. Windows asks for administrator approval.
pub fn set_take_over(enabled: bool) -> Result<()> {
    let name = task_name()?;
    if enabled {
        let file = std::env::temp_dir().join(format!("open-mydesk-{}.xml", uuid::Uuid::new_v4()));
        let xml = task_xml(&user_sid()?, &system_directory()?);
        let utf16 = [0xFEFF].into_iter().chain(xml.encode_utf16());
        std::fs::write(&file, utf16.flat_map(u16::to_le_bytes).collect::<Vec<_>>())?;
        let arguments = format!("/create /f /tn \"{name}\" /xml \"{}\"", file.display());
        let result = run_as_administrator(&arguments);
        let _ = std::fs::remove_file(&file);
        result?;
    } else {
        run_as_administrator(&format!("/delete /f /tn \"{name}\""))?;
    }
    ensure!(can_take_over() == enabled, "Windows 沒有儲存這個設定");
    Ok(())
}

fn task_name() -> Result<String> {
    Ok(format!("\\Open-MyDesk\\TakeOver-{}", user_sid()?))
}

fn task_xml(user: &str, system: &str) -> String {
    // Fixed paths and no parameters: whoever starts the task cannot change what
    // it does. It runs in the session of its user and moves only that one.
    let command = format!(
        "& '{system}\\tscon.exe' ([Diagnostics.Process]::GetCurrentProcess().SessionId) /dest:console"
    )
    .replace('&', "&amp;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Lets Open-MyDesk continue a Windows Remote Desktop session on the physical screen.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT1M</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{system}\WindowsPowerShell\v1.0\powershell.exe</Command>
      <Arguments>-NoProfile -NonInteractive -WindowStyle Hidden -Command "{command}"</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn schtasks(arguments: &[&str]) -> Result<(bool, String)> {
    let output = Command::new(format!("{}\\schtasks.exe", system_directory()?))
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("無法執行 schtasks.exe")?;
    Ok((
        output.status.success(),
        format!("Windows 工作排程器無法執行（{}）", output.status),
    ))
}

fn run_as_administrator(arguments: &str) -> Result<()> {
    let program = HSTRING::from(format!("{}\\schtasks.exe", system_directory()?));
    let arguments = HSTRING::from(arguments);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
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
                bail!("你取消了系統管理員授權");
            }
            return Err(error).context("無法啟動工作排程器");
        }
        let finished = WaitForSingleObject(info.hProcess, 30_000) == WAIT_OBJECT_0;
        let mut code = 1;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        ensure!(finished && code == 0, "Windows 拒絕了這個設定（{code}）");
    }
    Ok(())
}

fn system_directory() -> Result<String> {
    let mut path = [0u16; 260];
    let length = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    let directory = path.get(..length).filter(|d| !d.is_empty());
    Ok(String::from_utf16(
        directory.context("找不到 Windows 系統資料夾")?,
    )?)
}

fn user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // Aligned for TOKEN_USER, and large enough for it with any SID.
        let mut buffer = [0u64; 32];
        let mut length = 0;
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        read?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cargo test --lib windows_starts_the_app -- --ignored
    #[test]
    #[ignore = "changes what starts with Windows for a moment"]
    fn windows_starts_the_app_when_asked_to() {
        assert!(!starts_at_login());
        set_start_at_login(true).unwrap();
        let enabled = starts_at_login();
        set_start_at_login(false).unwrap();
        assert!(enabled && !starts_at_login());
    }

    #[test]
    fn a_second_start_shows_the_first_window() {
        let folder = |name| std::path::PathBuf::from(format!("{name}-{}", uuid::Uuid::new_v4()));
        let data = folder("data");
        let first = Instance::claim(&data, false).unwrap().unwrap();
        // Other settings, other instance.
        assert!(Instance::claim(&folder("other"), false).unwrap().is_some());
        let (sender, shown) = std::sync::mpsc::channel();
        thread::spawn(move || while first.wait() && sender.send(()).is_ok() {});
        assert!(Instance::claim(&data, true).unwrap().is_none());
        assert!(shown.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(Instance::claim(&data, false).unwrap().is_none());
        assert!(shown.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn take_over_task_is_limited_to_this_user_and_has_no_parameters() {
        let sid = user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert!(task_name().unwrap().ends_with(&sid));
        let system = system_directory().unwrap();
        assert!(std::path::Path::new(&system).join("tscon.exe").exists());
        let xml = task_xml(&sid, &system);
        assert!(xml.contains(&format!("<UserId>{sid}</UserId>")));
        assert!(xml.contains("&amp; '") && !xml.contains("$(Arg"));
        if let Some(path) = std::env::var_os("OPEN_MYDESK_TASK_XML") {
            std::fs::write(path, xml).unwrap();
        }
    }
}
