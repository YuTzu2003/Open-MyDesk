//! The state of the Windows session this app runs in.
use windows::Win32::{
    Foundation::POINT,
    System::{
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
        Threading::GetCurrentProcessId,
    },
    UI::WindowsAndMessaging::GetCursorPos,
};

/// Windows refuses this in exactly the situations in which it also refuses
/// screen capture and input: on the lock screen, at an administrator prompt, and
/// in a Windows Remote Desktop session whose window is closed or minimized.
pub fn screen_available() -> bool {
    unsafe { GetCursorPos(&mut POINT::default()) }.is_ok()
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
