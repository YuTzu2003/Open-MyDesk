//! A physical-screen privacy wallpaper. Capture excludes this window, so the
//! controller continues to see and operate the ordinary desktop.
use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
                FillRect, GetStockObject, HBRUSH, PAINTSTRUCT, SelectObject, SetBkMode,
                SetTextColor, UpdateWindow, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
                DEFAULT_CHARSET, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_NORMAL,
                OUT_DEFAULT_PRECIS, TRANSPARENT, WHITE_BRUSH,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
                VK_F12,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const CURTAIN: PCWSTR = w!("OpenMyDeskPrivacyCurtain");
const PROBE: PCWSTR = w!("OpenMyDeskPrivacyProbe");
const EXIT_HOTKEY: i32 = 1;

#[derive(PartialEq, Eq)]
pub(crate) enum CurtainState {
    Active,
    ReleasedLocally,
    Unavailable,
}

pub(crate) struct Curtain {
    window: Window,
    bounds: [i32; 4],
}

impl Curtain {
    pub(crate) fn show() -> Result<Self> {
        ensure!(remotedesk::session::screen_available(), "Desktop unavailable");
        ensure!(!remotedesk::session::in_remote_desktop(), "Local Windows desktop required");
        let bounds = virtual_bounds();
        ensure!(bounds[2] > 0 && bounds[3] > 0, "No display");
        let window = Window::new(
            true,
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            bounds,
        )?;
        let hwnd = window.0;
        let curtain = Self { window, bounds };
        unsafe {
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                .context("SetLayeredWindowAttributes")?;
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
                .context("SetWindowDisplayAffinity")?;
            RegisterHotKey(
                Some(hwnd),
                EXIT_HOTKEY,
                MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                VK_F12.0.into(),
            )
            .context("RegisterHotKey")?;
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .context("SetWindowPos curtain")?;
            let _ = UpdateWindow(hwnd);
            let mut affinity = 0;
            GetWindowDisplayAffinity(hwnd, &mut affinity).context("GetWindowDisplayAffinity")?;
            ensure!(affinity == WDA_EXCLUDEFROMCAPTURE.0, "Capture exclusion unavailable");
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).context("GetWindowRect")?;
            ensure!(
                [rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top] == bounds,
                "Privacy wallpaper does not cover the desktop"
            );
        }
        curtain.verify_capture()?;
        Ok(curtain)
    }

    fn verify_capture(&self) -> Result<()> {
        // Confirm that the source used for H.264 sees a window below the
        // wallpaper. Otherwise do not claim that privacy mode works.
        let probe = Window::new(
            false,
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            [24, 24, 16, 16],
        )?;
        unsafe {
            SetWindowPos(
                probe.0,
                Some(self.window.0),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .context("SetWindowPos probe")?;
            let _ = UpdateWindow(probe.0);
            DwmFlush().context("DwmFlush")?;
        }
        let screen = crate::media::primary_screen()?;
        let image = screen
            .capture_area_ignore_area_check(32, 32, 1, 1)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        ensure!(
            image.get_pixel(0, 0).0[..3].iter().all(|value| *value >= 245),
            "Video capture cannot see through the privacy wallpaper"
        );
        Ok(())
    }

    pub(crate) fn state(&self) -> CurtainState {
        let hwnd = self.window.0;
        if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 1 {
            return CurtainState::ReleasedLocally;
        }
        if self.bounds != virtual_bounds() || !remotedesk::session::screen_available() {
            return CurtainState::Unavailable;
        }
        let live = unsafe {
            IsWindowVisible(hwnd).as_bool()
                && SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
                .is_ok()
        };
        if live { CurtainState::Active } else { CurtainState::Unavailable }
    }
}

impl Drop for Curtain {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterHotKey(Some(self.window.0), EXIT_HOTKEY) };
    }
}

fn virtual_bounds() -> [i32; 4] {
    unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ]
    }
}

struct Window(HWND);

impl Window {
    fn new(curtain: bool, style: WINDOW_EX_STYLE, [x, y, width, height]: [i32; 4]) -> Result<Self> {
        let class = if curtain { CURTAIN } else { PROBE };
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
                lpfnWndProc: Some(if curtain { curtain_proc } else { probe_proc }),
                ..Default::default()
            });
            CreateWindowExW(
                style,
                class,
                w!("Open-MyDesk"),
                WS_POPUP,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )
            .map(Self)
            .context("Cannot create privacy wallpaper")
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn probe_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let _ = FillRect(dc, &paint.rcPaint, HBRUSH(GetStockObject(WHITE_BRUSH).0));
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        } else {
            DefWindowProcW(hwnd, msg, w, l)
        }
    }
}

unsafe extern "system" fn curtain_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1);
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let brush = CreateSolidBrush(COLORREF(0x00e6d3bd));
                let _ = FillRect(dc, &paint.rcPaint, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x003b2b1d));
                let [left, top, _, _] = virtual_bounds();
                let width = GetSystemMetrics(SM_CXSCREEN);
                let middle = -top + GetSystemMetrics(SM_CYSCREEN) / 2;
                for (y, height, weight, line) in [
                    (-105, 48, FW_BOLD.0, "Open-MyDesk  遠端操作中"),
                    (-25, 25, FW_NORMAL.0, "此電腦的畫面已隱藏，遠端工作仍在進行"),
                    (35, 25, FW_NORMAL.0, "本機接手：按 Ctrl + Alt + Shift + F12"),
                ]
                .into_iter()
                {
                    let font = CreateFontW(
                        -height,
                        0,
                        0,
                        0,
                        weight as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        CLEARTYPE_QUALITY,
                        0,
                        w!("Microsoft JhengHei UI"),
                    );
                    let old = SelectObject(dc, font.into());
                    let mut text = line.encode_utf16().collect::<Vec<_>>();
                    let mut rect = RECT {
                        left: -left + 24,
                        top: middle + y,
                        right: -left + width - 24,
                        bottom: middle + y + height + 16,
                    };
                    DrawTextW(dc, &mut text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    SelectObject(dc, old);
                    let _ = DeleteObject(font.into());
                }
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}
