//! Settings: kept in %LOCALAPPDATA%\Driftbar\settings.txt as `name=value` lines,
//! and the settings panel that changes them.

use std::time::{Duration, Instant, SystemTime};

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::anim::SNAPPY;
use crate::gfx::{fade, mix, rgb, Align, Font, R};
use crate::keys::{self, Hotkey};
use crate::panel::PHit;
use crate::{sys, App};

pub const W: f32 = 520.0;
const ROW: f32 = 62.0;

pub struct Settings {
    pub hide_taskbar: bool,
    pub win_key: bool,
    pub read_files: bool,
    pub hotkey: Hotkey,
}

fn file() -> std::path::PathBuf {
    sys::data_dir().join("settings.txt")
}

impl Settings {
    /// True the first time Driftbar runs for this user.
    pub fn first_run() -> bool {
        !file().exists()
    }

    pub fn load() -> Settings {
        // Windows 11 has another taskbar, whose icons cannot be read; there it stays until you say otherwise.
        let mut s = Settings { hide_taskbar: !sys::windows_11(), win_key: true, read_files: true, hotkey: Hotkey::default() };
        if let Ok(text) = std::fs::read_to_string(file()) {
            for line in text.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let on = v.trim() != "0";
                match k.trim() {
                    "hide_taskbar" => s.hide_taskbar = on,
                    "win_key" => s.win_key = on,
                    "read_files" => s.read_files = on,
                    "hotkey" => {
                        if let Some(h) = Hotkey::parse(v) {
                            s.hotkey = h;
                        }
                    }
                    _ => {}
                }
            }
        }
        s
    }

    pub fn save(&self) {
        let text = format!("hide_taskbar={}\nwin_key={}\nread_files={}\nhotkey={}\n", self.hide_taskbar as u8, self.win_key as u8, self.read_files as u8, self.hotkey.store());
        let _ = std::fs::write(file(), text);
    }
}

fn ago(t: SystemTime) -> String {
    let s = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

impl App {
    /// Tries the shortcut; keeps the old one if Windows or another app already has it.
    pub fn apply_hotkey(&mut self, hk: Hotkey) -> bool {
        let h = self.bar.surf.hwnd;
        keys::unregister(h);
        if hk.register(h) {
            self.settings.hotkey = hk;
            self.hotkey = hk.name();
            true
        } else {
            let old = self.settings.hotkey;
            self.hotkey = if old.register(h) { old.name() } else { String::new() };
            false
        }
    }

    pub fn start_recording(&mut self) {
        self.panel.recording = true;
        keys::RECORDING.store(true, std::sync::atomic::Ordering::Relaxed);
        keys::unregister(self.bar.surf.hwnd); // so pressing the current shortcut reaches the panel
        self.panel.rec_note = None;
    }

    pub fn stop_recording(&mut self) {
        if !self.panel.recording {
            return;
        }
        self.panel.recording = false;
        keys::RECORDING.store(false, std::sync::atomic::Ordering::Relaxed);
        let hk = self.settings.hotkey;
        self.apply_hotkey(hk);
    }

    pub fn settings_key(&mut self, vk: u32) {
        if !self.panel.recording {
            if vk == VK_ESCAPE.0 as u32 {
                self.dismiss();
            }
            return;
        }
        if keys::is_modifier(vk) {
            return;
        }
        let mods = Hotkey::held_mods();
        if vk == VK_ESCAPE.0 as u32 && mods == 0 {
            self.stop_recording();
            return;
        }
        let hk = Hotkey { mods, vk };
        let fkey = (0x70..=0x87).contains(&vk);
        self.panel.recording = false;
        keys::RECORDING.store(false, std::sync::atomic::Ordering::Relaxed);
        if mods == 0 && !fkey {
            let old = self.settings.hotkey;
            self.apply_hotkey(old);
            self.panel.rec_note = Some(("Add Ctrl, Alt, Shift or Win to the key".into(), Instant::now(), true));
            return;
        }
        if self.apply_hotkey(hk) {
            self.settings.save();
            self.panel.rec_note = Some((format!("Search now opens with {}", hk.name()), Instant::now(), false));
        } else {
            self.panel.rec_note = Some((format!("{} is taken by Windows or another app", hk.name()), Instant::now(), true));
        }
    }

    pub fn settings_click(&mut self, h: PHit) {
        match h {
            PHit::Shortcut => {
                if self.panel.recording {
                    self.stop_recording();
                } else {
                    self.start_recording();
                }
            }
            PHit::Switch(0) => {
                self.settings.win_key = !self.settings.win_key;
                keys::ENABLED.store(self.settings.win_key, std::sync::atomic::Ordering::Relaxed);
                self.settings.save();
            }
            PHit::Switch(1) => {
                let on = !self.settings.hide_taskbar;
                self.set_hide_taskbar(on);
            }
            PHit::Switch(2) => {
                self.autostart = !self.autostart;
                sys::set_autostart(self.autostart);
            }
            PHit::Switch(3) => {
                self.settings.read_files = !self.settings.read_files;
                self.files.text.on.store(self.settings.read_files, std::sync::atomic::Ordering::Relaxed);
                self.settings.save();
            }
            PHit::Rebuild => {
                self.files.request_rebuild();
                self.panel.rec_note = None;
            }
            _ => {}
        }
    }

    pub fn step_settings(&mut self, dt: f32) -> bool {
        let on = [self.settings.win_key, self.settings.hide_taskbar, self.autostart, self.settings.read_files];
        let mut busy = false;
        for (s, v) in self.panel.sw.iter_mut().zip(on) {
            busy |= s.step(if v { 1.0 } else { 0.0 }, dt, SNAPPY, 0.002);
        }
        busy || self.panel.recording || self.files.scanning.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn draw_settings(&mut self, anim: (f32, f32)) -> f32 {
        let h = 66.0 + 6.0 * ROW + 16.0;
        let card = self.card(W, h, anim);
        let count = self.files.count.load(std::sync::atomic::Ordering::Relaxed);
        let scanning = self.files.scanning.load(std::sync::atomic::Ordering::Relaxed);
        let (read, reading, reads) = (
            self.files.text.count.load(std::sync::atomic::Ordering::Relaxed),
            self.files.text.busy.load(std::sync::atomic::Ordering::Relaxed),
            self.settings.read_files,
        );
        let built = *self.files.built.lock().unwrap();
        let hotkey = if self.hotkey.is_empty() { "None".to_string() } else { self.hotkey.clone() };
        let App { gfx, panel, c, .. } = self;
        panel.items.clear();
        let surf = &mut panel.surf;
        let x0 = card.x + 26.0;
        let w = card.w - 52.0;
        let t = panel.opened.elapsed().as_secs_f32();
        surf.text(gfx, "Driftbar settings", R::new(x0, card.y + 22.0, w, 28.0), Font::Ui, 19.0, 600, Align::Left, c.text);
        let hover = |r: R| panel.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);

        let rows: [(&str, String); 6] = [
            ("Search shortcut", "Opens search from anywhere".into()),
            ("Windows key opens Driftbar", "Win+E, Win+D and other shortcuts still work".into()),
            ("Hide Windows taskbar", "Driftbar takes its place at the bottom".into()),
            ("Start with Windows", "Opens Driftbar when you sign in".into()),
            (
                "Search inside files",
                if !reads {
                    "Off. Only file names are searched".into()
                } else if read > 0 {
                    format!("{} documents{}", group(read), if reading { " · reading new ones…" } else { " · PDF, Office, text and code" })
                } else if reading {
                    "Reading your documents…".into()
                } else {
                    "PDF, Office, text and code".into()
                },
            ),
            (
                "File search",
                if scanning {
                    format!("Indexing… {} items so far", group(count))
                } else if count == 0 {
                    "Not indexed yet".into()
                } else {
                    format!("{} files and folders · updated {}", group(count), built.map(ago).unwrap_or_default())
                },
            ),
        ];
        for (i, (title, sub)) in rows.iter().enumerate() {
            let r = R::new(card.x + 12.0, card.y + 62.0 + i as f32 * ROW, card.w - 24.0, ROW - 4.0);
            if i > 0 {
                surf.line(x0, r.y - 2.0, card.right() - 26.0, r.y - 2.0, rgb(0xFFFFFF, 0.06), 1.0);
            }
            surf.text(gfx, title, R::new(x0, r.y + 9.0, w - 170.0, 20.0), Font::Ui, 14.0, 600, Align::Left, c.text);
            let note = if i == 0 { panel.rec_note.as_ref().filter(|n| n.1.elapsed() < Duration::from_secs(5)) } else { None };
            match note {
                Some((text, _, bad)) => surf.text(gfx, text, R::new(x0, r.y + 30.0, w - 150.0, 16.0), Font::Ui, 11.5, 600, Align::Left, if *bad { c.amber } else { c.accent }),
                None => surf.text(gfx, sub, R::new(x0, r.y + 30.0, w - 150.0, 16.0), Font::Ui, 11.5, 400, Align::Left, c.dim),
            }
            let right = card.right() - 26.0;
            match i {
                0 => {
                    let label = if panel.recording { "Press a shortcut…".to_string() } else { hotkey.clone() };
                    let tw = gfx.measure(&label, Font::Ui, 13.0, 600) + 28.0;
                    let b = R::new(right - tw, r.cy() - 17.0, tw, 34.0);
                    let hov = hover(b);
                    if panel.recording {
                        let pulse = 0.55 + 0.45 * (t * 5.0).sin().abs();
                        surf.fill_round(b, 11.0, fade(c.accent, 0.18));
                        surf.stroke_round(b.inset(0.75), 10.25, fade(c.accent, pulse), 1.5);
                    } else {
                        surf.fill_round(b, 11.0, rgb(0xFFFFFF, if hov { 0.14 } else { 0.09 }));
                        surf.stroke_round(b.inset(0.5), 10.5, rgb(0xFFFFFF, 0.12), 1.0);
                    }
                    surf.text(gfx, &label, b, Font::Ui, 13.0, 600, Align::Center, if panel.recording { c.accent } else { c.text });
                    panel.items.push((b, PHit::Shortcut));
                }
                1..=4 => {
                    let k = panel.sw[i - 1].x.clamp(0.0, 1.0);
                    let tr = R::new(right - 44.0, r.cy() - 12.0, 44.0, 24.0);
                    surf.fill_round(tr, 12.0, mix(rgb(0xFFFFFF, 0.16), c.accent, k));
                    if k < 0.5 {
                        surf.stroke_round(tr.inset(0.5), 11.5, rgb(0xFFFFFF, 0.25 * (1.0 - 2.0 * k)), 1.0);
                    }
                    let kx = tr.x + 12.0 + 20.0 * k;
                    let kr = if hover(tr.grow(6.0)) { 8.5 } else { 7.5 };
                    surf.fill_circle(kx, tr.cy(), kr, mix(rgb(0xD8D8DE, 1.0), rgb(0x111217, 1.0), k));
                    panel.items.push((R::new(r.x, r.y, r.w, r.h), PHit::Switch(i as u8 - 1)));
                }
                _ => {
                    let b = R::new(right - 86.0, r.cy() - 17.0, 86.0, 34.0);
                    let hov = hover(b) && !scanning;
                    surf.fill_round(b, 11.0, rgb(0xFFFFFF, if hov { 0.14 } else { 0.09 }));
                    if scanning {
                        // A small spinner of dots.
                        for d in 0..3 {
                            let a = 0.3 + 0.7 * ((t * 6.0 - d as f32 * 0.8).sin() * 0.5 + 0.5);
                            surf.fill_circle(b.cx() - 10.0 + d as f32 * 10.0, b.cy(), 3.0, fade(c.text, a));
                        }
                    } else {
                        surf.text(gfx, "Rebuild", b, Font::Ui, 13.0, 600, Align::Center, c.text);
                        panel.items.push((b, PHit::Rebuild));
                    }
                }
            }
        }
        h
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn grouping() {
        assert_eq!(super::group(1234567), "1,234,567");
        assert_eq!(super::group(12), "12");
    }
}
