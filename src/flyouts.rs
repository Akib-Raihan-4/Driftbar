//! The panels that open from the icons beside the clock: network, Bluetooth,
//! notifications, battery, and everything kept behind the arrow.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::bar::Hit;
use crate::gfx::{fade, mix, rgb, Align, Font, Gfx, Surface, R};
use crate::panel::{Mode, PHit, Panel};
use crate::status::{one_line, Net, NET_OPEN};
use crate::{bt, notes, sys, App, Colors};

pub const NET_W: f32 = 340.0;
pub const BT_W: f32 = 340.0;
pub const NOTES_W: f32 = 390.0;
pub const BATTERY_W: f32 = 280.0;
pub const TRAY_W: f32 = 304.0;
const COLS: usize = 5;
const CELL: f32 = 54.0;
const MAX_LIST: f32 = 430.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fly {
    NetSettings,
    WifiList,
    CopyIp,
    BtRadio,
    BtDevice(u64),
    BtSearch,
    BtPair(u64),
    BtAnswer(bool),
    BtSettings,
    NoteOpen(u32),
    NoteRemove(u32),
    NotesClear,
    NoteSettings,
    PowerSettings,
}

impl Mode {
    /// Does it open from an icon beside the clock?
    pub fn is_flyout(self) -> bool {
        matches!(self, Mode::Net | Mode::Bluetooth | Mode::Notes | Mode::Battery | Mode::Tray)
    }
}

fn over(p: &Panel, r: R) -> bool {
    p.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false)
}

fn button(gfx: &mut Gfx, panel: &mut Panel, c: &Colors, r: R, label: &str, hit: Fly, strong: bool) {
    let hov = over(panel, r);
    let base = if strong { fade(c.accent, if hov { 0.55 } else { 0.38 }) } else { rgb(0xFFFFFF, if hov { 0.15 } else { 0.08 }) };
    panel.surf.fill_round(r, r.h / 2.0, base);
    panel.surf.text(gfx, label, r, Font::Ui, 12.0, 600, Align::Center, c.text);
    panel.items.push((r, PHit::Fly(hit)));
}

fn icon_button(gfx: &mut Gfx, panel: &mut Panel, c: &Colors, r: R, g: char, hit: Fly) {
    if over(panel, r) {
        panel.surf.fill_round(r, 10.0, rgb(0xFFFFFF, 0.10));
    }
    panel.surf.glyph(gfx, g, r, 13.0, c.text);
    panel.items.push((r, PHit::Fly(hit)));
}

/// Dots chasing each other around, while something is being waited for.
fn spinner(surf: &Surface, cx: f32, cy: f32, t: f32, c: D2D1_COLOR_F) {
    for k in 0..6 {
        let a = t * 5.0 - k as f32 * 0.5;
        surf.fill_circle(cx + a.cos() * 7.0, cy + a.sin() * 7.0, 1.7, fade(c, 1.0 - k as f32 * 0.15));
    }
}

fn rate(v: f32) -> String {
    let bits = v * 8.0;
    match bits {
        b if b >= 1e6 => format!("{:.1} Mbps", b / 1e6),
        b if b >= 1e3 => format!("{:.0} kbps", b / 1e3),
        _ => "0 kbps".into(),
    }
}

fn link_speed(bits: u64) -> String {
    match bits {
        0 => String::new(),
        b if b >= 1_000_000_000 => format!("{} Gbps", (b as f64 / 1e8).round() / 10.0),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

impl App {
    /// Tells the threads that feed the panels which one is on screen.
    pub fn flyout_changed(&mut self) {
        let mode = if self.panel.closing.is_some() { Mode::Hidden } else { self.panel.mode };
        if mode == Mode::Net && !NET_OPEN.load(Ordering::Relaxed) {
            self.net_history.clear();
        }
        NET_OPEN.store(mode == Mode::Net, Ordering::Relaxed);
        let was = self.bt.open.swap(mode == Mode::Bluetooth, Ordering::Relaxed);
        if mode == Mode::Bluetooth {
            self.bt.send(bt::Cmd::Look);
        } else if was {
            self.bt.answer(false);
            self.bt.send(bt::Cmd::StopSearch);
        }
        if mode == Mode::Notes {
            self.mark_seen();
            self.notes.send(notes::Cmd::Look);
        }
    }

    pub fn bt_changed(&mut self) {
        self.bar.bt = self.bt.now.lock().unwrap().clone();
        self.dirty = true;
    }

    pub fn notes_changed(&mut self) {
        self.note_list = self.notes.now.lock().unwrap().clone();
        if self.panel.mode == Mode::Notes && self.panel.closing.is_none() {
            self.mark_seen();
        }
        self.count_notes();
        self.dirty = true;
    }

    fn mark_seen(&mut self) {
        let ids: std::collections::HashSet<u32> = self.note_list.list.iter().map(|n| n.id).collect();
        if ids != self.seen {
            self.seen = ids;
            notes::save_seen(&self.seen);
        }
        self.count_notes();
    }

    /// How many are new: by our own count if Windows lets us read them, else by its taskbar's.
    pub fn count_notes(&mut self) {
        let n = &self.note_list;
        self.bar.unread = if n.ok { n.list.iter().filter(|n| !self.seen.contains(&n.id)).count() as u32 } else { self.bar.status.notes };
    }

    /// Opens the panel of an icon, or closes it if it is what is open.
    pub fn open_flyout(&mut self, h: Hit) {
        let mode = match h {
            Hit::Net => Mode::Net,
            Hit::Bluetooth => Mode::Bluetooth,
            Hit::Battery => Mode::Battery,
            Hit::More => Mode::Tray,
            Hit::Bell if self.note_list.ok => Mode::Notes,
            Hit::Bell => return sys::open("ms-actioncenter:"), // reading them is switched off in Windows
            _ => return,
        };
        if let Some(x) = self.bar.item_center_px(h) {
            self.panel.anchor_x = x;
        }
        self.toggle_panel(mode);
    }

    pub fn flyout_click(&mut self, f: Fly) {
        let away = |a: &mut App, to: &str| {
            a.begin_close();
            sys::open(to);
        };
        match f {
            Fly::NetSettings => away(self, "ms-settings:network-status"),
            Fly::WifiList => away(self, "ms-availablenetworks:"),
            Fly::CopyIp => {
                if let Some(i) = &self.bar.status.info {
                    sys::set_clipboard(self.bar.surf.hwnd, &i.ip);
                    self.note = Some(("Copied address".into(), Instant::now()));
                }
            }
            Fly::BtRadio => {
                let on = self.bar.bt.radio == Some(true);
                self.bar.bt.radio = Some(!on); // moves at once; the radio follows
                self.bt.send(bt::Cmd::Radio(!on));
            }
            Fly::BtDevice(k) => {
                if let Some(d) = self.bar.bt.devices.iter_mut().find(|d| d.key == k && !d.busy) {
                    d.busy = true;
                    self.bt.send(bt::Cmd::Toggle(k));
                }
            }
            Fly::BtSearch => self.bt.send(if self.bar.bt.searching { bt::Cmd::StopSearch } else { bt::Cmd::Search }),
            Fly::BtPair(k) => self.bt.send(bt::Cmd::Pair(k)),
            Fly::BtAnswer(yes) => self.bt.answer(yes),
            Fly::BtSettings => away(self, "ms-settings:bluetooth"),
            Fly::NoteOpen(id) => {
                if let Some(n) = self.note_list.list.iter().find(|n| n.id == id).cloned() {
                    self.notes.send(notes::Cmd::Remove(id));
                    if !n.launch.is_empty() {
                        away(self, &n.launch);
                    }
                }
            }
            Fly::NoteRemove(id) => {
                self.note_list.list.retain(|n| n.id != id);
                self.notes.send(notes::Cmd::Remove(id));
            }
            Fly::NotesClear => {
                self.note_list.list.clear();
                self.notes.send(notes::Cmd::Clear);
            }
            Fly::NoteSettings => away(self, "ms-settings:notifications"),
            Fly::PowerSettings => away(self, "ms-settings:powersleep"),
        }
    }

    pub fn flyout_wheel(&mut self, d: i32) {
        let p = &mut self.panel;
        p.scroll_to = (p.scroll_to - d as f32 / 120.0 * 60.0).clamp(0.0, p.content_h.max(0.0));
    }

    /// True while something in the open panel moves by itself.
    pub fn flyout_busy(&self) -> bool {
        self.panel.mode == Mode::Bluetooth && (self.bar.bt.searching || self.bar.bt.devices.iter().any(|d| d.busy))
    }

    /// The card, growing or shrinking to `h` as what it holds changes.
    fn flyout_card(&mut self, w: f32, h: f32, anim: (f32, f32)) -> R {
        let p = &mut self.panel;
        p.fly_to = h;
        if p.fly.x < 1.0 {
            p.fly.snap(h);
        }
        let now = p.fly.x;
        let card = self.card(w, now, anim);
        self.panel.items.clear();
        self.panel.surf.clip(card.inset(1.0));
        card
    }

    pub fn draw_net(&mut self, anim: (f32, f32)) -> f32 {
        let info = self.bar.status.info.clone().unwrap_or_default();
        let net = self.bar.status.net.clone();
        let wifi = crate::status::HAS_WIFI.load(Ordering::Relaxed);
        let card = self.flyout_card(NET_W, 286.0, anim);
        let App { gfx, panel, c, net_history, .. } = self;
        let (x, w) = (card.x + 20.0, card.w - 40.0);
        let mut y = card.y + 18.0;
        let ring = R::new(x, y, 42.0, 42.0);
        let live = net.online();
        panel.surf.fill_circle(ring.cx(), ring.cy(), 21.0, fade(if live { c.accent } else { c.amber }, 0.30));
        panel.surf.glyph(gfx, net.glyph(), ring, 17.0, c.text);
        let title = match &net {
            Net::Wifi { name, .. } => name.clone(),
            Net::Wired { .. } if !info.name.is_empty() => info.name.clone(),
            Net::Wired { .. } => "Ethernet".into(),
            Net::None => "Not connected".into(),
        };
        panel.surf.text(gfx, &title, R::new(x + 54.0, y + 1.0, w - 90.0, 22.0), Font::Ui, 15.5, 600, Align::Left, c.text);
        panel.surf.text(gfx, &net.text(), R::new(x + 54.0, y + 23.0, w - 90.0, 17.0), Font::Ui, 12.0, 400, Align::Left, if live { c.dim } else { c.amber });
        icon_button(gfx, panel, c, R::new(card.right() - 48.0, y + 5.0, 32.0, 32.0), '\u{E713}', Fly::NetSettings);
        y += 58.0;

        // What goes through it now: a small moving graph.
        let g = R::new(x, y, w, 74.0);
        panel.surf.fill_round(g, 12.0, rgb(0xFFFFFF, 0.05));
        let top = net_history.iter().fold(12_500.0f32, |m, v| m.max(v.0).max(v.1));
        let step = (g.w - 20.0) / 39.0;
        let skip = 40usize.saturating_sub(net_history.len());
        for (down, col) in [(false, fade(c.text, 0.45)), (true, c.accent)] {
            let py = |v: &(f32, f32)| g.bottom() - 8.0 - (if down { v.0 } else { v.1 } / top) * (g.h - 34.0);
            for (k, v) in net_history.windows(2).enumerate() {
                let px = g.x + 10.0 + (k + skip) as f32 * step;
                panel.surf.line(px, py(&v[0]), px + step, py(&v[1]), col, 1.6);
            }
        }
        panel.surf.text(gfx, &format!("↓ {}", rate(info.down)), R::new(g.x + 12.0, g.y + 6.0, 140.0, 16.0), Font::Ui, 11.5, 600, Align::Left, c.accent);
        panel.surf.text(gfx, &format!("↑ {}", rate(info.up)), R::new(g.right() - 152.0, g.y + 6.0, 140.0, 16.0), Font::Ui, 11.5, 600, Align::Right, c.dim);
        y = g.bottom() + 12.0;

        for (label, value, copy) in [("Adapter", info.adapter.clone(), false), ("Link speed", link_speed(info.speed), false), ("Address", info.ip.clone(), true)] {
            let r = R::new(x, y, w, 24.0);
            if copy && !value.is_empty() {
                if over(panel, r) {
                    panel.surf.fill_round(r.grow(3.0), 8.0, rgb(0xFFFFFF, 0.07));
                    panel.surf.glyph(gfx, '\u{E8C8}', R::new(r.right() - 20.0, r.y, 18.0, r.h), 11.0, c.dim);
                }
                panel.items.push((r, PHit::Fly(Fly::CopyIp)));
            }
            panel.surf.text(gfx, label, R::new(x + 2.0, y, 80.0, 24.0), Font::Ui, 12.0, 400, Align::Left, c.dim);
            panel.surf.text(gfx, if value.is_empty() { "–" } else { &value }, R::new(x + 86.0, y, w - 110.0, 24.0), Font::Ui, 12.0, 400, Align::Left, c.text);
            y += 24.0;
        }
        y += 8.0;
        if wifi {
            button(gfx, panel, c, R::new(x, y, w / 2.0 - 4.0, 30.0), "Wi-Fi networks", Fly::WifiList, true);
            button(gfx, panel, c, R::new(x + w / 2.0 + 4.0, y, w / 2.0 - 4.0, 30.0), "Network settings", Fly::NetSettings, false);
        } else {
            button(gfx, panel, c, R::new(x, y, w, 30.0), "Network settings", Fly::NetSettings, false);
        }
        panel.surf.unclip();
        card.h
    }

    pub fn draw_bluetooth(&mut self, anim: (f32, f32)) -> f32 {
        let s = self.bar.bt.clone();
        let on = s.radio == Some(true);
        const ROW: f32 = 50.0;
        let mut h = 66.0;
        if on {
            h += s.devices.len().max(1) as f32 * ROW + 48.0;
            if s.searching {
                h += 28.0 + s.found.len().max(1) as f32 * 42.0;
            }
        } else {
            h += 40.0;
        }
        if s.code.is_some() {
            h += 88.0;
        }
        if s.say.is_some() {
            h += 26.0;
        }
        let card = self.flyout_card(BT_W, h, anim);
        self.panel.content_h = 0.0;
        let App { gfx, panel, c, .. } = self;
        let t = panel.opened.elapsed().as_secs_f32();
        let (x, w) = (card.x + 20.0, card.w - 40.0);
        let mut y = card.y + 16.0;
        panel.surf.text(gfx, "Bluetooth", R::new(x, y, 150.0, 32.0), Font::Ui, 16.0, 600, Align::Left, c.text);
        icon_button(gfx, panel, c, R::new(card.right() - 100.0, y, 32.0, 32.0), '\u{E713}', Fly::BtSettings);
        // The switch.
        let k = panel.knob_to(if on { 1.0 } else { 0.0 });
        let sw = R::new(card.right() - 62.0, y + 4.0, 44.0, 24.0);
        panel.surf.fill_round(sw, 12.0, mix(rgb(0xFFFFFF, 0.16), c.accent, k));
        panel.surf.fill_circle(sw.x + 12.0 + 20.0 * k, sw.cy(), 8.0, rgb(0xF5F5F8, 1.0));
        panel.items.push((sw.grow(4.0), PHit::Fly(Fly::BtRadio)));
        y += 44.0;

        if !on {
            panel.surf.text(gfx, "Turn it on to see your devices", R::new(x, y, w, 24.0), Font::Ui, 12.5, 400, Align::Left, c.dim);
        } else {
            if s.devices.is_empty() {
                panel.surf.text(gfx, "No paired devices yet", R::new(x, y, w, ROW), Font::Ui, 12.5, 400, Align::Left, c.dim);
                y += ROW;
            }
            for d in &s.devices {
                let r = R::new(card.x + 10.0, y, card.w - 20.0, ROW - 2.0);
                let hov = over(panel, r);
                if hov || d.connected {
                    panel.surf.fill_round(r, 13.0, if d.connected { fade(c.accent, if hov { 0.26 } else { 0.17 }) } else { rgb(0xFFFFFF, 0.07) });
                }
                let ir = R::new(r.x + 10.0, r.cy() - 16.0, 32.0, 32.0);
                panel.surf.fill_circle(ir.cx(), ir.cy(), 16.0, if d.connected { fade(c.accent, 0.8) } else { rgb(0xFFFFFF, 0.09) });
                panel.surf.glyph(gfx, d.glyph, ir, 14.0, if d.connected { rgb(0x111217, 1.0) } else { c.text });
                panel.surf.text(gfx, &d.name, R::new(r.x + 54.0, r.y + 6.0, r.w - 150.0, 20.0), Font::Ui, 13.5, 600, Align::Left, c.text);
                let state = match (d.busy, d.connected) {
                    (true, true) => "Disconnecting…",
                    (true, false) => "Connecting…",
                    (_, true) => "Connected",
                    _ => "Not connected",
                };
                panel.surf.text(gfx, state, R::new(r.x + 54.0, r.y + 26.0, r.w - 150.0, 16.0), Font::Ui, 11.0, 400, Align::Left, c.dim);
                if d.busy {
                    spinner(&panel.surf, r.right() - 24.0, r.cy(), t, c.text);
                } else if hov {
                    panel.surf.text(gfx, if d.connected { "Disconnect" } else { "Connect" }, R::new(r.right() - 96.0, r.y, 84.0, r.h), Font::Ui, 12.0, 600, Align::Right, c.text);
                }
                panel.items.push((r, PHit::Fly(Fly::BtDevice(d.key))));
                y += ROW;
            }
            y += 6.0;
            button(gfx, panel, c, R::new(x, y, w, 30.0), if s.searching { "Stop looking" } else { "Add a device" }, Fly::BtSearch, !s.searching);
            y += 42.0;
            if s.searching {
                spinner(&panel.surf, x + 9.0, y + 9.0, t, c.accent);
                panel.surf.text(gfx, "Looking for devices in pairing mode", R::new(x + 28.0, y, w - 28.0, 18.0), Font::Ui, 11.5, 600, Align::Left, c.dim);
                y += 26.0;
                if s.found.is_empty() {
                    panel.surf.text(gfx, "Nothing found yet", R::new(x, y, w, 36.0), Font::Ui, 12.5, 400, Align::Left, c.faint);
                    y += 42.0;
                }
                for f in &s.found {
                    let r = R::new(card.x + 10.0, y, card.w - 20.0, 40.0);
                    let hov = over(panel, r);
                    if hov {
                        panel.surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.07));
                    }
                    panel.surf.glyph(gfx, '\u{E702}', R::new(r.x + 10.0, r.y, 32.0, r.h), 13.0, c.text);
                    panel.surf.text(gfx, &f.name, R::new(r.x + 54.0, r.y, r.w - 120.0, r.h), Font::Ui, 13.0, 400, Align::Left, c.text);
                    if f.busy {
                        spinner(&panel.surf, r.right() - 24.0, r.cy(), t, c.text);
                    } else if hov {
                        panel.surf.text(gfx, "Pair", R::new(r.right() - 72.0, r.y, 60.0, r.h), Font::Ui, 12.0, 600, Align::Right, c.text);
                    }
                    panel.items.push((r, PHit::Fly(Fly::BtPair(f.key))));
                    y += 42.0;
                }
            }
        }
        if let Some((code, ask)) = &s.code {
            let r = R::new(x, y, w, 80.0);
            panel.surf.fill_round(r, 13.0, rgb(0xFFFFFF, 0.07));
            panel.surf.text(gfx, if *ask { "Does the device show this code?" } else { "Type this code on the device" }, R::new(r.x + 12.0, r.y + 6.0, r.w - 24.0, 18.0), Font::Ui, 12.0, 400, Align::Left, c.dim);
            panel.surf.text(gfx, code, R::new(r.x + 12.0, r.y + 28.0, 130.0, 40.0), Font::Ui, 24.0, 600, Align::Left, c.text);
            if *ask {
                button(gfx, panel, c, R::new(r.right() - 142.0, r.y + 34.0, 62.0, 30.0), "Yes", Fly::BtAnswer(true), true);
                button(gfx, panel, c, R::new(r.right() - 74.0, r.y + 34.0, 62.0, 30.0), "No", Fly::BtAnswer(false), false);
            }
            y += 88.0;
        }
        if let Some(say) = &s.say {
            panel.surf.text(gfx, say, R::new(x, y - 4.0, w, 20.0), Font::Ui, 11.5, 400, Align::Left, c.amber);
        }
        panel.surf.unclip();
        card.h
    }

    pub fn draw_notes(&mut self, anim: (f32, f32)) -> f32 {
        let list = self.note_list.list.clone();
        // One with a longer text gets a second line for it.
        let rows: Vec<f32> = list
            .iter()
            .map(|n| match (n.body.is_empty(), self.gfx.measure(&n.body, Font::Ui, 12.0, 400) > NOTES_W - 92.0) {
                (true, _) => 58.0,
                (_, false) => 76.0,
                _ => 92.0,
            })
            .collect();
        let all: f32 = rows.iter().sum();
        let view_h = if list.is_empty() { 70.0 } else { all.min(MAX_LIST) };
        let card = self.flyout_card(NOTES_W, 60.0 + view_h + 14.0, anim);
        self.panel.content_h = (all - view_h).max(0.0);
        self.panel.scroll_to = self.panel.scroll_to.min(self.panel.content_h);
        let App { gfx, panel, c, .. } = self;
        let x = card.x + 20.0;
        let y0 = card.y + 14.0;
        panel.surf.text(gfx, "Notifications", R::new(x, y0, 180.0, 34.0), Font::Ui, 16.0, 600, Align::Left, c.text);
        icon_button(gfx, panel, c, R::new(card.right() - 48.0, y0 + 1.0, 32.0, 32.0), '\u{E713}', Fly::NoteSettings);
        let view = R::new(card.x + 1.0, card.y + 58.0, card.w - 2.0, view_h);
        if list.is_empty() {
            panel.surf.text(gfx, "You're all caught up", R::new(card.x, view.y, card.w, view.h - 10.0), Font::Ui, 13.0, 400, Align::Center, c.dim);
        } else {
            button(gfx, panel, c, R::new(card.right() - 132.0, y0 + 3.0, 78.0, 28.0), "Clear all", Fly::NotesClear, false);
            panel.surf.clip(view);
            let mut y = view.y - panel.scroll.x;
            for (n, h) in list.iter().zip(&rows) {
                let r = R::new(card.x + 10.0, y, card.w - 20.0, h - 6.0);
                y += h;
                let vis = R::new(r.x, r.y.max(view.y), r.w, r.bottom().min(view.bottom()) - r.y.max(view.y));
                if vis.h <= 2.0 {
                    continue;
                }
                let hov = over(panel, vis);
                panel.surf.fill_round(r, 13.0, rgb(0xFFFFFF, if hov { 0.10 } else { 0.05 }));
                panel.items.push((vis, PHit::Fly(Fly::NoteOpen(n.id))));
                let ir = R::new(r.x + 10.0, r.y + 10.0, 28.0, 28.0);
                let icon = n.launch.clone();
                if icon.is_empty() || !panel.surf.picture(gfx, &format!("x{}", icon), ir, 1.0, move || sys::big_icon(&icon)) {
                    panel.surf.glyph(gfx, '\u{EA8F}', ir, 15.0, c.dim);
                }
                let (tx, tw) = (r.x + 48.0, r.w - 60.0);
                panel.surf.text(gfx, &format!("{}  ·  {}", n.app, notes::ago(n.time)), R::new(tx, r.y + 7.0, tw - 24.0, 15.0), Font::Ui, 11.0, 400, Align::Left, c.dim);
                panel.surf.text(gfx, &n.title, R::new(tx, r.y + 23.0, tw, 20.0), Font::Ui, 13.5, 600, Align::Left, c.text);
                if !n.body.is_empty() {
                    panel.surf.marked(gfx, &n.body, &[], R::new(tx, r.y + 44.0, tw, r.h - 48.0), 12.0, true, fade(c.text, 0.75), c.text);
                }
                if hov {
                    let xr = R::new(r.right() - 32.0, r.y + 5.0, 26.0, 24.0);
                    if over(panel, xr) {
                        panel.surf.fill_round(xr, 8.0, rgb(0xFFFFFF, 0.14));
                    }
                    panel.surf.glyph(gfx, '\u{E711}', xr, 9.5, c.text);
                    panel.items.push((xr, PHit::Fly(Fly::NoteRemove(n.id))));
                }
            }
            panel.surf.unclip();
            if panel.content_h > 1.0 {
                let th = view.h * view.h / all;
                let ty = view.y + (view.h - th) * (panel.scroll.x / panel.content_h).clamp(0.0, 1.0);
                panel.surf.fill_round(R::new(card.right() - 7.0, ty, 3.0, th), 1.5, rgb(0xFFFFFF, 0.20));
            }
        }
        panel.surf.unclip();
        card.h
    }

    pub fn draw_battery(&mut self, anim: (f32, f32)) -> f32 {
        let b = self.bar.status.battery.clone();
        let card = self.flyout_card(BATTERY_W, 150.0, anim);
        let App { gfx, panel, c, .. } = self;
        let (x, w) = (card.x + 20.0, card.w - 40.0);
        if let Some(b) = b {
            let col = if b.percent <= 20 && !b.charging { c.amber } else { c.accent };
            panel.surf.text(gfx, &format!("{}%", b.percent), R::new(x, card.y + 14.0, w, 40.0), Font::Ui, 30.0, 300, Align::Left, c.text);
            let bar = R::new(x, card.y + 60.0, w, 6.0);
            panel.surf.fill_round(bar, 3.0, c.faint);
            panel.surf.fill_round(R::new(bar.x, bar.y, bar.w * b.percent as f32 / 100.0, bar.h), 3.0, col);
            panel.surf.text(gfx, &b.text(), R::new(x, card.y + 72.0, w, 20.0), Font::Ui, 12.0, 400, Align::Left, c.dim);
        }
        button(gfx, panel, c, R::new(x, card.bottom() - 46.0, w, 30.0), "Power settings", Fly::PowerSettings, false);
        panel.surf.unclip();
        card.h
    }

    /// Everything that is not on the bar itself.
    pub fn draw_tray(&mut self, anim: (f32, f32)) -> f32 {
        let items = self.bar.kept_away();
        let rows = items.len().max(1).div_ceil(COLS);
        let h = 16.0 + rows as f32 * CELL + 40.0;
        let card = self.flyout_card(TRAY_W, h, anim);
        let dragging = self.drag.as_ref().filter(|d| d.on).map(|d| d.what);
        let App { gfx, panel, c, bar, .. } = self;
        let x0 = card.x + (card.w - COLS as f32 * CELL) / 2.0;
        let mut label = if items.is_empty() { "Drag icons here from the bar" } else { "Drag an icon to the bar to keep it there" }.to_string();
        let mut dim = true;
        for (i, h) in items.iter().enumerate() {
            let r = R::new(x0 + (i % COLS) as f32 * CELL, card.y + 14.0 + (i / COLS) as f32 * CELL, CELL, CELL).inset(3.0);
            panel.items.push((r, PHit::Item(*h)));
            if dragging == Some(*h) {
                continue; // it is under the pointer
            }
            if over(panel, r) && dragging.is_none() {
                panel.surf.fill_round(r, 13.0, rgb(0xFFFFFF, 0.10));
                if let Some(t) = bar.status_label(*h).filter(|t| !t.is_empty()) {
                    label = one_line(&t);
                    dim = false;
                }
            }
            bar.draw_item(&mut panel.surf, gfx, c, *h, r, 1.15);
        }
        panel.surf.text(gfx, &label, R::new(card.x + 18.0, card.bottom() - 34.0, card.w - 36.0, 20.0), Font::Ui, 12.0, 400, Align::Center, if dim { c.dim } else { c.text });
        panel.surf.unclip();
        card.h
    }

    /// One more second of traffic for the graph.
    pub fn note_traffic(&mut self) {
        if let Some(i) = &self.bar.status.info {
            self.net_history.push((i.down, i.up));
            if self.net_history.len() > 40 {
                self.net_history.remove(0);
            }
        }
    }
}

/// How long a panel that just closed counts as closed by the click that is still coming.
pub const SAME_CLICK: Duration = Duration::from_millis(250);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds() {
        assert_eq!(rate(0.0), "0 kbps");
        assert_eq!(rate(1_250_000.0), "10.0 Mbps");
        assert_eq!(link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(link_speed(2_500_000_000), "2.5 Gbps");
        assert_eq!(link_speed(100_000_000), "100 Mbps");
    }
}
