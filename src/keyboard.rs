//! Gives the keys of this computer to the other one, with those that Windows
//! keeps for itself otherwise, such as the Windows key and Alt+Tab. So the
//! language is switched over there, by its own input method.
//!
//! Only while `Grab::hold` is called again and again, and only for windows of
//! this app. If the app hangs, the keyboard comes back by itself.
use std::collections::HashSet;

/// A virtual key, and whether it went down.
pub type Stroke = (u16, bool);

/// The keys that went down while the other computer had the keyboard.
#[derive(Default)]
struct Held(HashSet<u16>);

impl Held {
    /// Whether the other computer gets this one, and this one does not. A key
    /// comes up where it went down, or it would stay held there.
    fn take(&mut self, key: u16, pressed: bool, held: bool) -> bool {
        if pressed {
            held && {
                self.0.insert(key);
                true
            }
        } else {
            self.0.remove(&key)
        }
    }
}

#[cfg(windows)]
mod system {
    use std::{
        cell::RefCell,
        sync::{
            Mutex,
            atomic::{AtomicU64, Ordering},
            mpsc::{Receiver, channel},
        },
        thread,
    };

    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemInformation::GetTickCount64,
            Threading::{GetCurrentProcessId, GetCurrentThreadId},
        },
        UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices},
        UI::WindowsAndMessaging::{
            CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
            KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
            SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT,
            WM_SYSKEYDOWN, WM_USER,
        },
    };

    use super::{Held, Stroke};

    /// How long the keyboard stays with the other computer without `hold`.
    const PATIENCE: u64 = 1000;

    type Output = Box<dyn Fn(Stroke) + Send>;

    // Windows calls the hook without telling whom it belongs to.
    static OUTPUT: Mutex<Option<Output>> = Mutex::new(None);
    static UNTIL: AtomicU64 = AtomicU64::new(0);
    thread_local! {
        static HELD: RefCell<Held> = RefCell::default();
    }

    pub struct Grab {
        thread: u32,
        pub strokes: Receiver<Stroke>,
    }

    /// The window toolkit asks for raw keys, which it has no use for. Windows
    /// then does not call the hook of the same program.
    fn forgo_raw_keys() {
        let keyboard = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 6,
            dwFlags: RIDEV_REMOVE,
            ..Default::default()
        };
        let size = size_of::<RAWINPUTDEVICE>() as u32;
        let _ = unsafe { RegisterRawInputDevices(&[keyboard], size) };
    }

    impl Grab {
        /// `wake` is called whenever there is something new in `strokes`.
        pub fn start(wake: impl Fn() + Send + 'static) -> Option<Self> {
            forgo_raw_keys();
            let (sender, strokes) = channel();
            *OUTPUT.lock().unwrap_or_else(|p| p.into_inner()) = Some(Box::new(move |stroke| {
                let _ = sender.send(stroke);
                wake();
            }));
            let (ready, started) = channel();
            thread::Builder::new()
                .name("remote-keyboard".to_owned())
                .spawn(move || unsafe {
                    let mut message = MSG::default();
                    // Makes the queue that takes the message to stop.
                    let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
                    let module = GetModuleHandleW(None).ok().map(Into::into);
                    let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0);
                    let _ = ready.send(hook.is_ok().then(|| GetCurrentThreadId()));
                    let Ok(hook) = hook else { return };
                    while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
                    let _ = UnhookWindowsHookEx(hook);
                })
                .ok()?;
            let thread = started.recv().ok().flatten()?;
            Some(Self { thread, strokes })
        }

        pub fn hold(&self) {
            let until = unsafe { GetTickCount64() } + PATIENCE;
            UNTIL.store(until, Ordering::Relaxed);
        }

        pub fn let_go(&self) {
            UNTIL.store(0, Ordering::Relaxed);
        }
    }

    impl Drop for Grab {
        fn drop(&mut self) {
            self.let_go();
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }

    fn held() -> bool {
        unsafe {
            let mut process = 0;
            GetTickCount64() < UNTIL.load(Ordering::Relaxed) && {
                GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process));
                process == GetCurrentProcessId()
            }
        }
    }

    unsafe extern "system" fn on_key(code: i32, what: WPARAM, about: LPARAM) -> LRESULT {
        if code >= 0 {
            let key = unsafe { &*(about.0 as *const KBDLLHOOKSTRUCT) };
            let pressed = matches!(what.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            // Keys that programs press, such as this one for someone who
            // controls this computer, go their usual way.
            let real = key.flags.0 & LLKHF_INJECTED.0 == 0;
            let code = key.vkCode as u16;
            if real && HELD.with_borrow_mut(|keys| keys.take(code, pressed, held())) {
                if let Some(output) = &*OUTPUT.lock().unwrap_or_else(|p| p.into_inner()) {
                    output((code, pressed));
                }
                return LRESULT(1);
            }
        }
        unsafe { CallNextHookEx(None, code, what, about) }
    }
}

#[cfg(not(windows))]
mod system {
    use std::sync::mpsc::Receiver;

    /// Elsewhere only the keys that reach the window are passed on.
    pub struct Grab {
        pub strokes: Receiver<super::Stroke>,
    }

    impl Grab {
        pub fn start(_: impl Fn() + Send + 'static) -> Option<Self> {
            None
        }

        pub fn hold(&self) {}

        pub fn let_go(&self) {}
    }
}

pub use system::Grab;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_come_up_where_they_went_down() {
        let mut keys = Held::default();
        let (shift, letter) = (0xA0, 0x41);
        // Down here, then the other computer gets the keyboard.
        assert!(!keys.take(shift, true, false));
        assert!(!keys.take(shift, false, true));
        // Down there, repeated, and up after it was taken away again.
        assert!(keys.take(letter, true, true));
        assert!(keys.take(letter, true, true));
        assert!(keys.take(letter, false, false));
        assert!(!keys.take(letter, false, false));
        assert!(!keys.take(letter, true, false));
    }
}
