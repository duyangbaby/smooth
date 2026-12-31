//! Taskbar-only transition. No hooks, saved screenshots or changes to system animation settings.
use crate::app::App;
use crate::overlay::Slot;
use smooth_compose::thumbs::Genie;
use smooth_core::config::{Edge, Island};
use smooth_core::{rect, Rect};
use smooth_platform::{
    util::{hwnd, id, Monitor},
    wins,
};
use std::time::{Duration, Instant};
use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Host(HWND);
impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

fn bounds(h: HWND, m: &Monitor, restoring: bool) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe {
        if restoring {
            let mut pos = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut pos).ok()?;
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(HMONITOR(m.id as _), &mut info).ok().ok()?;
            if pos.flags.contains(WPF_RESTORETOMAXIMIZED) {
                r = info.rcWork;
            } else {
                r = pos.rcNormalPosition;
                if r.right - r.left >= m.w && r.bottom - r.top >= m.h {
                    return None;
                }
                OffsetRect(&mut r, info.rcWork.left - m.x, info.rcWork.top - m.y).ok().ok()?;
            }
        } else {
            GetWindowRect(h, &mut r).ok()?;
        }
    }
    // Allow the invisible resize border of maximised windows, but never crop a spanning window.
    let pad = (16.0 * m.scale) as i32;
    if r.left < m.x - pad || r.top < m.y - pad || r.right > m.x + m.w + pad || r.bottom > m.y + m.h + pad || r.right - r.left < 100 || r.bottom - r.top < 80 {
        return None;
    }
    Some(rect((r.left - m.x) as f32, (r.top - m.y) as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32))
}

// DWM's transition override is write-only. Clear it on cancellation and device loss too.
struct Transition(isize, u32);
impl Transition {
    fn suppress(window: isize) -> Option<Self> {
        unsafe {
            let attr = DWMWA_TRANSITIONS_FORCEDISABLED;
            DwmSetWindowAttribute(hwnd(window), attr, (&BOOL(1) as *const BOOL).cast(), size_of::<BOOL>() as u32).ok()?;
        }
        Some(Self(window, wins::pid(hwnd(window))))
    }
}
impl Drop for Transition {
    fn drop(&mut self) {
        if wins::pid(hwnd(self.0)) == self.1 {
            unsafe {
                let _ = DwmSetWindowAttribute(hwnd(self.0), DWMWA_TRANSITIONS_FORCEDISABLED, (&BOOL(0) as *const BOOL).cast(), size_of::<BOOL>() as u32);
            }
        }
    }
}

pub struct Flight {
    image: Genie,
    _host: Host,
    transition: Transition,
    restore: bool,
    before: isize,
    start: Instant,
    duration: Duration,
    requested: bool,
}

impl Flight {
    fn begin(window: isize, m: &Monitor, icon: Rect, restore: bool, duration: Duration) -> Option<Self> {
        let h = hwnd(window);
        let area = bounds(h, m, restore)?;
        let before = wins::foreground();
        unsafe {
            let mut affinity = 0;
            if GetWindowDisplayAffinity(h, &mut affinity).is_ok() && affinity != 0 {
                return None;
            }
            let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
            let host = Host(CreateWindowExW(style, w!("STATIC"), None, WS_POPUP, m.x, m.y, m.w, m.h, None, None, None, None).ok()?);
            SetLayeredWindowAttributes(host.0, COLORREF(0), 255, LWA_ALPHA).ok()?;
            let _ = SetPropW(host.0, w!("NonRudeHWND"), Some(HANDLE(1 as _)));
            let image = Genie::new(id(host.0), window, area, icon)?;
            image.draw(if restore { 1.0 } else { 0.0 }).ok()?;
            let transition = Transition::suppress(window)?;
            let _ = ShowWindow(host.0, SW_SHOWNOACTIVATE);
            if !restore {
                wins::minimize(window);
            }
            Some(Self { image, _host: host, transition, restore, before, start: Instant::now(), duration, requested: false })
        }
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        let Transition(h, pid) = self.transition;
        if wins::pid(hwnd(h)) != pid || wins::elsewhere(h) {
            return false;
        }
        let elapsed = now.saturating_duration_since(self.start);
        if self.requested {
            return wins::minimized(h) && elapsed < self.duration + Duration::from_millis(100);
        }
        if self.restore && (wins::foreground() != self.before || !wins::minimized(h)) {
            return false;
        }
        if !self.restore && !wins::minimized(h) && elapsed > Duration::from_millis(50) {
            return false;
        }
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).min(1.0);
        if self.image.draw(if self.restore { 1.0 - t } else { t }).is_err() || t >= 1.0 {
            if !self.restore {
                return false;
            }
            wins::activate(h);
            self.requested = true;
        }
        true
    }
}

impl App {
    pub fn animate_icon(&mut self, slot: Slot, monitor: isize, id: &str, h: isize, restore: bool) -> bool {
        self.genie = None;
        if slot != Slot::Bar(Island::Apps) || !self.st.cfg.look.genie || self.motion.reduced || self.game || self.run.hands_off || self.st.saving() {
            return false;
        }
        let Some(screen) = self.screen(monitor) else { return false };
        if !matches!(screen.edge, Edge::Top | Edge::Bottom) || screen.rdp || wins::elsewhere(h) || wins::fullscreen(h).is_some() {
            return false;
        }
        let Some(win) = self.st.wins.iter().find(|w| w.hwnd == h) else { return false };
        if win.monitor != monitor || win.exe.to_ascii_lowercase().ends_with("mstsc.exe") || wins::minimized(h) != restore {
            return false;
        }
        let Some([l, t, r, b]) = screen.icon(id) else { return false };
        let m = &screen.m;
        let icon = rect((l as i32 - m.x) as f32, (t as i32 - m.y) as f32, r as f32 - l as f32, b as f32 - t as f32);
        let duration = self.motion.popover().mul_f32(if restore { 2.0 } else { 2.3 });
        self.genie = Flight::begin(h, m, icon, restore, duration);
        self.genie.is_some()
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires an interactive Windows desktop"]
fn genie_real_window() {
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let m = smooth_platform::util::monitors().into_iter().find(|m| m.primary).unwrap();
        let make = |kind, width, height| {
            let w = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), None, WS_POPUP | WINDOW_STYLE(kind), m.x + 140, m.y + 140, width, height, None, None, None, None).unwrap();
            let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
            Host(w)
        };
        let _background = make(4, 600, 500);
        let source = make(6, 480, 300);
        let window = id(source.0);
        let icon = rect(210.0, 570.0, 32.0, 32.0);
        let pump = || {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            DwmFlush().unwrap();
        };
        let pixel = |x, y| {
            let dc = GetDC(None);
            let color = GetPixel(dc, m.x + x, m.y + y).0;
            ReleaseDC(None, dc);
            color
        };
        pump();
        pump();
        let white = pixel(320, 410);
        let black = pixel(320, 470);
        assert_ne!(white, black);
        for restore in [false, true] {
            let start = Instant::now();
            let mut f = Flight::begin(window, &m, icon, restore, Duration::from_millis(320)).expect("DWM animation setup");
            println!("setup {:?}", start.elapsed());
            pump();
            assert!(f.advance(f.start + Duration::from_millis(160)));
            pump();
            pump();
            assert_eq!(pixel(320, 410), white, "center of deformed picture");
            assert_eq!(pixel(160, 160), black, "original corner exposed");
            f.advance(f.start + Duration::from_millis(320));
            pump();
            assert_ne!(wins::minimized(window), restore);
        }
    }
}
