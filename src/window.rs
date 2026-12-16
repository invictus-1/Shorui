//! Remembers where the window was: its normal size and position, and whether it was maximized.
//!
//! Windows' own window placement is used, because it keeps the normal size and position even
//! while the window is maximized or minimized, so un-maximizing after a restart goes back to
//! the right place.
//!
//! A window quit while minimized opens normally the next time, maximized if it was before it was minimized
//! (the suite's rule since 2026-12-15): every Shorui is started by hand or with a file, never by Windows itself.

use windows::core::PCWSTR;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromRect, GetMonitorInfoW, MONITORINFO},
    UI::WindowsAndMessaging::{
        DestroyWindow, FindWindowExW, GetWindowPlacement, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SetWindowPlacement,
        WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    },
};

/// The window's normal bounds in screen pixels (left, top, right, bottom) and whether it was
/// maximized.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    pub rect: [i32; 4],
    pub maximized: bool,
}

impl Placement {
    pub fn to_setting(self) -> String {
        let [l, t, r, b] = self.rect;
        format!("{l}|{t}|{r}|{b}|{}", self.maximized)
    }

    pub fn from_setting(v: &str) -> Option<Self> {
        let p: Vec<&str> = v.split('|').collect();
        if !(5..=6).contains(&p.len()) {
            return None;
        }
        let n = |i: usize| p[i].trim().parse::<i32>().ok();
        // A sixth part (minimized, from a build before 1.5.0 was released) is ignored.
        Some(Self { rect: [n(0)?, n(1)?, n(2)?, n(3)?], maximized: p[4].trim().parse().ok()? })
    }
}

pub fn hwnd(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Removes the window of this class from inside ours, if there is one.
pub fn remove_child(frame: &eframe::Frame, class: PCWSTR) {
    let Some(parent) = hwnd(frame) else { return };
    unsafe {
        if let Ok(child) = FindWindowExW(Some(HWND(parent as *mut _)), None, class, PCWSTR::null()) {
            let _ = DestroyWindow(child);
        }
    }
}

fn placement(hwnd: isize) -> Option<WINDOWPLACEMENT> {
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(HWND(hwnd as *mut _), &mut wp) }.ok()?;
    Some(wp)
}

/// Where the window is now. A minimized window reports the state it will return to.
pub fn read(hwnd: isize) -> Option<Placement> {
    let wp = placement(hwnd)?;
    let r = wp.rcNormalPosition;
    let maximized = wp.showCmd == SW_SHOWMAXIMIZED.0 as u32
        || (wp.showCmd == SW_SHOWMINIMIZED.0 as u32 && wp.flags.contains(WPF_RESTORETOMAXIMIZED));
    Some(Placement { rect: [r.left, r.top, r.right, r.bottom], maximized })
}

fn fit([l,t,r,b]: [i32;4], area: RECT) -> RECT {
    let w = r.saturating_sub(l).max(576).min(area.right - area.left);
    let h = b.saturating_sub(t).max(400).min(area.bottom - area.top);
    let left = l.clamp(area.left, area.right - w);
    let top = t.clamp(area.top, area.bottom - h);
    RECT { left, top, right: left + w, bottom: top + h }
}

#[test]
fn old_and_minimized_windows() {
    let p = Placement::from_setting("-1000|40|-200|680|true").unwrap();
    assert!(p.maximized);
    assert_eq!(Placement::from_setting(&p.to_setting()), Some(p));
    // Written as 1.4.1 reads it, and one from before 1.5.0 with "minimized" still opens.
    assert_eq!(p.to_setting(), "-1000|40|-200|680|true");
    assert_eq!(Placement::from_setting("-1000|40|-200|680|true|true"), Some(p));
    let area = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
    let r = fit(p.rect, area);
    assert_eq!([r.left,r.top,r.right,r.bottom],[0,40,800,680]);
    let r = fit([i32::MIN,700,i32::MAX,702], area);
    assert_eq!([r.left,r.top,r.right,r.bottom],[0,320,1280,720]);
}

/// Use workspace coordinates throughout, including on displays left of the primary.
pub fn restore(hwnd: isize, p: Placement) {
    let Some(mut wp) = placement(hwnd) else { return };
    let [l,t,r,b] = p.rect;
    if r <= l || b <= t { return; }
    let bar = RECT { left: l, top: t, right: r, bottom: t.saturating_add(32) };
    let monitor = unsafe { MonitorFromRect(&bar, MONITOR_DEFAULTTOPRIMARY) };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() { return; }
    let (left,top) = (info.rcMonitor.left, info.rcMonitor.top);
    let a = info.rcWork;
    wp.rcNormalPosition = fit(p.rect, RECT { left, top, right: left + (a.right-a.left), bottom: top + (a.bottom-a.top) });
    // Never minimized: a window that was is shown normally, or maximized if it was before.
    wp.showCmd = if p.maximized { SW_SHOWMAXIMIZED } else { SW_HIDE }.0 as u32;
    let _ = unsafe { SetWindowPlacement(HWND(hwnd as *mut _), &wp) };
}
