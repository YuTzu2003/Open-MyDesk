//! The icon beside the clock, which stays while the window is closed.
use std::{
    cell::RefCell,
    sync::mpsc::{Sender, channel},
    thread,
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
                NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, LoadIconW, MF_STRING,
                MSG, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TPM_NONOTIFY,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_APP,
                WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    Quit,
}

const MESSAGE: u32 = WM_APP + 1;

struct State {
    action: Box<dyn Fn(Action)>,
    /// Explorer sends this after it restarted without any icons.
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct Tray {
    window: isize,
}

/// `None` if Windows shows no icons, for example without Explorer.
pub fn start(action: impl Fn(Action) + Send + 'static) -> Option<Tray> {
    let (ready, window) = channel();
    thread::Builder::new()
        .name("tray".to_owned())
        .spawn(move || run(Box::new(action), &ready))
        .ok()?;
    window.recv().ok().map(|window| Tray { window })
}

impl Tray {
    pub fn notify(&self, text: &str) {
        let mut data = icon_data(HWND(self.window as *mut _));
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO;
        fill(&mut data.szInfoTitle, "Open-MyDesk");
        fill(&mut data.szInfo, text);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = icon_data(HWND(self.window as *mut _));
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    }
}

fn run(action: Box<dyn Fn(Action)>, ready: &Sender<isize>) {
    unsafe {
        STATE.set(Some(State {
            action,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        }));
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            lpszClassName: w!("OpenMyDeskTray"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // Not a message-only window: those are not told about the taskbar.
        let Ok(window) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            w!(""),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        // Fails while signing in, before the taskbar exists. It follows later.
        let _ = add_icon(window);
        if ready.send(window.0 as isize).is_err() {
            return;
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    let perform = |action| {
        STATE.with_borrow(|state| {
            if let Some(state) = state {
                (state.action)(action);
            }
        });
    };
    if message == MESSAGE {
        match long.0 as u32 {
            WM_LBUTTONUP => perform(Action::Open),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                if let Some(action) = menu(window) {
                    perform(action);
                }
            }
            _ => {}
        }
        return LRESULT(0);
    }
    if STATE.with_borrow(|state| state.as_ref().is_some_and(|s| s.taskbar_created == message)) {
        let _ = add_icon(window);
    }
    unsafe { DefWindowProcW(window, message, wide, long) }
}

fn menu(window: HWND) -> Option<Action> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let open_label = HSTRING::from(remotedesk::i18n::tr("開啟 Open-MyDesk", "Open Open-MyDesk"));
        let quit_label = HSTRING::from(remotedesk::i18n::tr("結束（停止遠端存取）", "Quit (stop remote access)"));
        let _ = AppendMenuW(menu, MF_STRING, 1, &open_label);
        let _ = AppendMenuW(menu, MF_STRING, 2, &quit_label);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Otherwise the menu does not close when clicking elsewhere.
        let _ = SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, window, None);
        let _ = DestroyMenu(menu);
        match chosen.0 {
            1 => Some(Action::Open),
            2 => Some(Action::Quit),
            _ => None,
        }
    }
}

fn add_icon(window: HWND) -> bool {
    let mut data = icon_data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = MESSAGE;
    unsafe {
        // The icon that build.rs embeds has the number 1.
        let icon = GetModuleHandleW(None)
            .and_then(|module| {
                LoadIconW(Some(module.into()), PCWSTR(std::ptr::without_provenance(1)))
            })
            .or_else(|_| LoadIconW(None, IDI_APPLICATION));
        data.hIcon = icon.unwrap_or_default();
    }
    fill(
        &mut data.szTip,
        remotedesk::i18n::tr(
            "Open-MyDesk 正在背景執行",
            "Open-MyDesk is running in background",
        ),
    );
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

/// Leaves room for the zero at the end.
fn fill(field: &mut [u16], text: &str) {
    let last = field.len() - 1;
    for (unit, value) in field[..last].iter_mut().zip(text.encode_utf16()) {
        *unit = value;
    }
}
