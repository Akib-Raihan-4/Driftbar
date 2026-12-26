//! Rearranging the bar by dragging: apps along their row, and the icons beside
//! the clock along theirs, out to the arrow's panel and back.
//!
//! The order changes while the icon is still in the air, so the others make
//! room at once. The icon itself is drawn in a small window of its own that
//! follows the pointer and lets every click through.

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::bar::{Hit, TOP};
use crate::gfx::{rgb, R};
use crate::panel::Mode;
use crate::{sys, App, Win};

const GHOST: f32 = 56.0;

pub struct Drag {
    pub what: Hit,
    key: String,
    start: (i32, i32),
    /// It has moved far enough to be a drag and not a click.
    pub on: bool,
    pub over_arrow: bool,
}

fn file() -> std::path::PathBuf {
    sys::data_dir().join("bar.txt")
}

/// Which icons are on the bar, in order; None before it was ever saved.
pub fn load() -> Option<Vec<String>> {
    std::fs::read_to_string(file()).ok().map(|s| s.lines().filter(|l| !l.is_empty()).map(|l| l.to_string()).collect())
}

pub fn save(order: &[String]) {
    let tmp = file().with_extension("tmp");
    if std::fs::write(&tmp, order.join("\n")).is_ok() {
        let _ = std::fs::rename(&tmp, file());
    }
}

/// Puts `key` in front of `before`, or last.
pub fn place(order: &mut Vec<String>, key: &str, before: Option<&str>) {
    if before == Some(key) {
        return;
    }
    order.retain(|k| k != key);
    let at = before.and_then(|b| order.iter().position(|k| k == b)).unwrap_or(order.len());
    order.insert(at, key.to_string());
}

impl App {
    /// The mouse went down on something that can be moved.
    pub fn drag_ready(&mut self, what: Hit, from: Win) {
        let Some(key) = (match what {
            Hit::App(_) => Some(String::new()),
            h => self.bar.key_of(h),
        }) else {
            return;
        };
        let p = sys::cursor();
        self.drag = Some(Drag { what, key, start: (p.x, p.y), on: false, over_arrow: false });
        unsafe {
            SetCapture(if from == Win::Bar { self.bar.surf.hwnd } else { self.panel.surf.hwnd });
        }
    }

    /// The mouse moved with the button down. True if a drag is going on.
    pub fn drag_move(&mut self) -> bool {
        let Some(mut d) = self.drag.take() else { return false };
        let p = sys::cursor();
        if unsafe { GetKeyState(VK_LBUTTON.0 as i32) } >= 0 {
            self.drag_stop(d.on); // the button came up somewhere we did not hear of
            return false;
        }
        if !d.on {
            if (p.x - d.start.0).abs().max((p.y - d.start.1).abs()) < 7 {
                self.drag = Some(d);
                return false;
            }
            d.on = true;
        }
        let s = self.bar.surf.scale;
        let (x, y) = ((p.x - self.bar.x) as f32 / s, (p.y - self.bar.y) as f32 / s);
        match d.what {
            Hit::App(h) => self.bar.move_app(h, x),
            _ => {
                let isl = self.bar.status_island();
                let inside = y > TOP - 16.0 && x > isl.x - 10.0 && x < isl.right() + 10.0;
                d.over_arrow = inside && x > isl.right() - 34.0;
                if inside && !d.over_arrow {
                    let before = self.bar.item_after(x, d.what);
                    place(&mut self.bar.order, &d.key, before.as_deref());
                } else if !inside {
                    self.bar.order.retain(|k| *k != d.key);
                }
            }
        }
        self.drag = Some(d);
        self.draw_ghost(p.x, p.y);
        self.dirty = true;
        true
    }

    /// The button came up. True if it ended a drag, so it is not a click.
    pub fn drag_end(&mut self) -> bool {
        let Some(d) = self.drag.take() else { return false };
        if d.on && d.over_arrow {
            self.bar.order.retain(|k| *k != d.key);
        }
        self.drag_stop(d.on);
        d.on
    }

    fn drag_stop(&mut self, moved: bool) {
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(self.ghost.hwnd, SW_HIDE);
        }
        if moved {
            self.keep_order();
            self.keep_pins();
        }
        self.dirty = true;
    }

    /// The icons beside the clock stay as they are now.
    pub fn keep_order(&mut self) {
        self.bar.own_order = true;
        save(&self.bar.order);
    }

    /// Pinned apps keep the order they now stand in.
    pub fn keep_pins(&mut self) {
        let mut now: Vec<usize> = Vec::new();
        for k in self.bar.pins_in_row() {
            if !now.contains(&k) {
                now.push(k); // an app with more than one window counts once
            }
        }
        if now.len() == self.pins.len() && now.windows(2).any(|w| w[0] > w[1]) {
            self.order_pins(&now);
        }
    }

    fn draw_ghost(&mut self, x: i32, y: i32) {
        let Some(what) = self.drag.as_ref().map(|d| d.what) else { return };
        let App { ghost, gfx, c, bar, .. } = self;
        ghost.begin(GHOST, GHOST);
        let r = R::new(6.0, 6.0, GHOST - 12.0, GHOST - 12.0);
        ghost.shadow(r, 14.0, 1.2);
        ghost.fill_round(r, 14.0, rgb(0x2A2B34, 0.95));
        ghost.stroke_round(r.inset(0.5), 13.5, rgb(0xFFFFFF, 0.20), 1.0);
        bar.draw_item(ghost, gfx, c, what, r, 1.25);
        let half = (GHOST * ghost.scale / 2.0) as i32;
        ghost.end(x - half, y - half, 235);
        unsafe {
            let _ = SetWindowPos(ghost.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    /// Right-click on one of our own icons beside the clock.
    pub fn item_menu(&mut self, h: Hit) {
        let Some(key) = self.bar.key_of(h) else { return };
        let here = self.bar.order.contains(&key);
        let (owner, tray) = if self.panel.mode == Mode::Tray { (self.panel.surf.hwnd, true) } else { (self.bar.surf.hwnd, false) };
        let items = [(1, "Open", false), (2, "Windows settings", false), (0, "", false), (3, if here { "Move behind the arrow" } else { "Move to the bar" }, false)];
        match crate::bar::popup(owner, &items) {
            1 => self.open_flyout(h),
            2 => {
                if tray {
                    self.begin_close();
                }
                sys::open(match h {
                    Hit::Net => "ms-settings:network-status",
                    Hit::Bluetooth => "ms-settings:bluetooth",
                    Hit::Bell => "ms-settings:notifications",
                    _ => "ms-settings:powersleep",
                });
            }
            3 => {
                if here {
                    self.bar.order.retain(|k| *k != key);
                } else {
                    place(&mut self.bar.order, &key, None);
                }
                self.keep_order();
            }
            _ => {}
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placing() {
        let mut v: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        place(&mut v, "c", Some("a"));
        assert_eq!(v, ["c", "a", "b"]);
        place(&mut v, "c", None);
        assert_eq!(v, ["a", "b", "c"]);
        place(&mut v, "new", Some("b"));
        assert_eq!(v, ["a", "new", "b", "c"]);
        place(&mut v, "b", Some("b"));
        assert_eq!(v, ["a", "new", "b", "c"]);
    }
}
