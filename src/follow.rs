//! Tray apps such as OneDrive open their little window in a corner: the one where
//! the Windows taskbar keeps its tray, or any other while that is hidden. After a click on a tray icon this waits for
//! such a window and moves it above the icon, where our own panels open too.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::bar::Hit;
use crate::{sys, App};

pub const FOLLOW: usize = 3;

pub struct Follow {
    id: u64,
    pid: u32,
    /// Windows that were already there when the icon was clicked.
    before: Vec<isize>,
    anchor: i32,
    since: Instant,
    pub window: isize,
    seen: Option<Instant>,
    /// The app has opened such a window before, so a click that opens none is worth repeating.
    again: bool,
    /// What was in front before, to go back to.
    prev: isize,
}

unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
    (*(l.0 as *mut Vec<isize>)).push(sys::key(h));
    TRUE
}

fn pid_of(h: isize) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(sys::hwnd(h), Some(&mut pid)) };
    pid
}

fn on_screen(h: isize) -> bool {
    unsafe {
        let h = sys::hwnd(h);
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        IsWindowVisible(h).as_bool() && cloaked == 0
    }
}

fn windows_of(pid: u32) -> Vec<isize> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v.retain(|&h| pid_of(h) == pid && on_screen(h));
    v
}

/// Is it a small window in a corner of the screen, or right above the bar, where we put it the
/// last time and some apps remember that? `top` is the line such windows stand on.
fn is_flyout(r: &RECT, screen: &RECT, top: i32, caption: bool) -> bool {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let small = w >= 120 && h >= 80 && w < (screen.right - screen.left) / 2;
    let side = r.left < screen.left + 80 || r.right > screen.right - 80;
    let end = r.top < screen.top + 80 || r.bottom > screen.bottom - 200;
    small && !caption && ((side && end) || (r.bottom - top).abs() < 40)
}

impl App {
    /// The window a tray icon opened is on screen.
    pub fn follow_open(&self) -> bool {
        self.follow.as_ref().map(|f| f.window != 0 && on_screen(f.window)).unwrap_or(false)
    }

    /// If the window this icon opened is still there, a click on the icon puts it away.
    pub fn put_away(&mut self, id: u64) -> bool {
        let Some(f) = &self.follow else { return false };
        if f.id != id || f.window == 0 || !on_screen(f.window) {
            return false;
        }
        // Such windows close by themselves when they are no longer in front.
        let prev = sys::hwnd(f.prev);
        let to = if f.prev != 0 && unsafe { IsWindow(prev) }.as_bool() { prev } else { self.bar.surf.hwnd };
        self.follow = None;
        sys::force_foreground(to);
        true
    }

    pub fn follow_start(&mut self, id: u64, owner: isize) {
        let pid = pid_of(owner);
        let anchor = self.bar.item_center_px(Hit::Tray(id)).or(self.bar.item_center_px(Hit::More)).unwrap_or(self.bar.center_px());
        let fg = sys::foreground();
        let ours = [sys::key(self.panel.surf.hwnd), sys::key(self.bar.surf.hwnd)].contains(&fg);
        self.follow = Some(Follow { id, pid, before: windows_of(pid), anchor, since: Instant::now(), window: 0, seen: None, again: self.flyout_icons.contains(&id), prev: if ours { self.panel.prev_fg } else { fg } });
        unsafe {
            SetTimer(self.bar.surf.hwnd, FOLLOW, 10, None);
        }
    }

    pub fn follow_step(&mut self) {
        let top = self.bar.islands_top_px() - (10.0 * self.bar.surf.scale) as i32;
        let mut done = true;
        let mut opened = 0;
        let mut repeat = None;
        if let Some(f) = &mut self.follow {
            // The app may slide its window in, so hold it in place for a moment.
            done = f.seen.map(|t| t.elapsed() > Duration::from_millis(900)).unwrap_or(f.since.elapsed() > Duration::from_secs(4));
            unsafe {
                let screen = sys::primary_screen();
                if f.window == 0 {
                    f.window = windows_of(f.pid)
                        .into_iter()
                        .find(|h| {
                            let mut r = RECT::default();
                            let ok = GetWindowRect(sys::hwnd(*h), &mut r).is_ok();
                            let style = GetWindowLongPtrW(sys::hwnd(*h), GWL_STYLE) as u32;
                            ok && !f.before.contains(h) && is_flyout(&r, &screen, top, style & WS_CAPTION.0 == WS_CAPTION.0)
                        })
                        .unwrap_or(0);
                    if f.window != 0 {
                        f.seen = Some(Instant::now());
                        opened = f.window;
                    }
                }
                // OneDrive, for one, ignores the first click after its window closed.
                if f.window == 0 && f.again && f.since.elapsed() > Duration::from_millis(300) {
                    f.again = false;
                    repeat = Some(f.id);
                }
                let mut r = RECT::default();
                if f.window != 0 && GetWindowRect(sys::hwnd(f.window), &mut r).is_ok() {
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let wa = sys::work_area();
                    let x = (f.anchor - w / 2).min(wa.right - w).max(wa.left);
                    let y = (top - h).max(wa.top);
                    if (r.left, r.top) != (x, y) {
                        let _ = SetWindowPos(sys::hwnd(f.window), None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                    }
                }
            }
        }
        if let Some(t) = repeat.and_then(|id| self.bar.status.tray.iter().find(|t| t.id() == id)) {
            t.press(false, false);
        }
        if opened != 0 {
            if let Some(id) = self.follow.as_ref().map(|f| f.id) {
                self.flyout_icons.insert(id);
            }
            self.begin_close(); // the panel behind the arrow, if the icon was in there
            if sys::foreground() != opened {
                sys::force_foreground(sys::hwnd(opened)); // else a click elsewhere would not close it
            }
        }
        if done {
            unsafe {
                let _ = KillTimer(self.bar.surf.hwnd, FOLLOW);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_windows() {
        let s = RECT { left: 0, top: 0, right: 3440, bottom: 1440 };
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert!(is_flyout(&r(1844, 730, 2204, 1370), &s, 1370, false)); // where we put it before
        assert!(is_flyout(&r(3060, 700, 3428, 1380), &s, 1370, false));
        assert!(is_flyout(&r(13, 0, 373, 640), &s, 1370, false)); // OneDrive, with the taskbar hidden
        assert!(!is_flyout(&r(3060, 700, 3428, 1380), &s, 1370, true)); // has a title bar
        assert!(!is_flyout(&r(1000, 300, 2400, 1100), &s, 1370, false));
        assert!(!is_flyout(&r(0, 0, 3440, 1440), &s, 1370, false));
        assert!(!is_flyout(&r(3400, 1380, 3430, 1400), &s, 1370, false)); // a tooltip
    }
}
