//! The bar: a row of islands at the bottom of the screen.
//!
//! Every moving value is a spring, so a movement that is interrupted (the
//! pointer sliding on to the next app) turns around where it is instead of
//! jumping. Hovering never changes the size of anything, so the row stays still
//! under the pointer; the window's name appears in a label above it instead.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{ease_out_back, ease_out_cubic, Spring, BOUNCY, SNAPPY, SOFT};
use crate::gfx::{fade, mix, rgb, Align, Font, Gfx, Surface, R};
use crate::media::Cmd;
use crate::panel::Mode;
use crate::pins::Pin;
use crate::status::{one_line, Status};
use crate::{bt, drag, Win};
use crate::{sys, App, Colors, Ev};

pub const SIDE: f32 = 16.0;
/// Room above the islands for the window-name label and for icons that grow and hop.
pub const TOP: f32 = 50.0;
pub const ISL: f32 = 52.0;
const GAP: f32 = 8.0;
pub const BOT: f32 = 8.0;
const SLOT: f32 = 42.0;
const MAX_APPS: usize = 24;
/// Added to the number that stands in for the window of a pinned app that is not running.
const NOT_RUNNING: isize = 0x4000_0000_0000_0000;
const HOVER: (f32, f32) = (320.0, 32.0);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Hit {
    Search,
    App(isize),
    Pill,
    Prev,
    Play,
    Next,
    Volume,
    Cpu,
    Ram,
    Disk,
    Tray(u64),
    More,
    Net,
    Bluetooth,
    Battery,
    Bell,
    Clock,
}

/// What there is room for between the edges of the screen.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Fit {
    stats: bool,
    media: bool,
    apps: usize,
    pill: f32,
}

const THREE: f32 = 12.0 + 3.0 * 50.0;
const FOUR: f32 = 12.0 + 4.0 * 38.0 - 2.0;

/// On a small screen the bar first shortens the pill, then leaves out the meters, then the
/// music buttons, and only then the last apps of the row.
fn fit(room: f32, status_w: f32, clock_w: f32, apps: usize) -> Fit {
    let apps = apps.min(MAX_APPS);
    let row = if apps > 0 { 12.0 + apps as f32 * SLOT - 2.0 + GAP } else { 0.0 };
    let mut left = room - 2.0 * SIDE - (52.0 + GAP) - (118.0 + GAP) - (status_w + GAP) - clock_w - row;
    let media = left >= FOUR + GAP;
    if media {
        left -= FOUR + GAP;
    }
    let stats = media && left >= THREE + GAP;
    if stats {
        left -= THREE + GAP;
    }
    let over = (-left / SLOT).ceil().max(0.0) as usize;
    Fit { stats, media, apps: if apps == 0 { MAX_APPS } else { apps.saturating_sub(over).max(1) }, pill: (118.0 + left.max(0.0)).min(340.0) }
}

/// An open window, or a pinned app that is not running.
pub struct Btn {
    pub hwnd: isize,
    pub exe: Option<String>,
    /// What the app is known by, and what starts it (see `sys::app_id`).
    id: String,
    launch: String,
    pin: Option<usize>,
    pub title: String,
    pub min: bool,
    scale: Spring,
    x: Spring,
    born: Instant,
    hop: Option<Instant>,
}

impl Btn {
    pub fn running(&self) -> bool {
        self.hwnd < NOT_RUNNING
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PillKind {
    Idle,
    Media,
    Timer,
    TimesUp,
    Volume,
    Note,
}

#[derive(Clone)]
pub struct PillView {
    pub kind: PillKind,
    pub title: String,
    pub sub: String,
    pub color: D2D1_COLOR_F,
    pub progress: Option<f32>,
    pub wave: bool,
}

impl PillView {
    fn key(&self) -> String {
        match self.kind {
            PillKind::Media | PillKind::Note | PillKind::TimesUp => format!("{:?}{}", self.kind, self.title),
            k => format!("{:?}", k),
        }
    }
}

pub struct Bar {
    pub surf: Surface,
    pub apps: Vec<Btn>,
    pub mouse: Option<(f32, f32)>,
    tracking: bool,
    items: Vec<(R, Hit, usize)>,
    islands: Vec<R>,
    isl_hover: Vec<Spring>,
    hover: HashMap<Hit, Spring>,
    press: Option<(Hit, Instant)>,
    ripple: Option<(Hit, f32, f32, Instant)>,
    pill_w: Spring,
    apps_w: Spring,
    hl_x: Spring,
    hl_a: Spring,
    ind_x: Spring,
    ind_w: Spring,
    ind_a: Spring,
    label_x: Spring,
    label_a: Spring,
    label: String,
    label_prev: Option<(String, Instant)>,
    label_since: Instant,
    pill: Option<PillView>,
    pill_prev: Option<(PillView, Instant)>,
    pill_since: Instant,
    play_pop: Option<Instant>,
    pub hidden: bool,
    pub cpu: f32,
    pub ram: (f32, f64, f64),
    pub disk: (f64, f32),
    meters: [Spring; 3],
    pub volume: f32,
    pub muted: bool,
    pub status: Status,
    status_w: Spring,
    status_x: HashMap<Hit, Spring>,
    pub bt: bt::State,
    /// Notifications not seen yet.
    pub unread: u32,
    /// The icons beside the clock, by key; everything else is behind the arrow.
    pub order: Vec<String>,
    /// The user has arranged them.
    pub own_order: bool,
    last_times: Option<(u64, u64, u64)>,
    pub x: i32,
    pub y: i32,
    pub w: f32,
    fit: Fit,
    clock_w: f32,
    intro: Instant,
    pub at_edge: bool,
    pub reserved: i32,
    epoch: Instant,
    start_glow: Spring,
}

impl Bar {
    pub fn new(surf: Surface) -> Bar {
        let now = Instant::now();
        let order = drag::load();
        Bar {
            surf,
            apps: Vec::new(),
            mouse: None,
            tracking: false,
            items: Vec::new(),
            islands: Vec::new(),
            isl_hover: Vec::new(),
            hover: HashMap::new(),
            press: None,
            ripple: None,
            pill_w: Spring::new(58.0),
            apps_w: Spring::new(0.0),
            hl_x: Spring::new(0.0),
            hl_a: Spring::new(0.0),
            ind_x: Spring::new(0.0),
            ind_w: Spring::new(5.0),
            ind_a: Spring::new(0.0),
            label_x: Spring::new(0.0),
            label_a: Spring::new(0.0),
            label: String::new(),
            label_prev: None,
            label_since: now,
            pill: None,
            pill_prev: None,
            pill_since: now,
            play_pop: None,
            hidden: false,
            cpu: 0.0,
            ram: (0.0, 0.0, 0.0),
            disk: (0.0, 0.0),
            meters: [Spring::new(0.0); 3],
            volume: 0.5,
            muted: false,
            status: Status::default(),
            status_w: Spring::new(0.0),
            status_x: HashMap::new(),
            bt: bt::State::default(),
            unread: 0,
            own_order: order.is_some(),
            order: order.unwrap_or_default(),
            last_times: None,
            x: 0,
            y: 0,
            w: 0.0,
            fit: Fit { stats: true, media: true, apps: MAX_APPS, pill: 340.0 },
            clock_w: 92.0,
            intro: now,
            at_edge: false,
            reserved: 0,
            epoch: now,
            start_glow: Spring::new(0.0),
        }
    }

    #[cfg(feature = "demo")]
    pub fn demo_row(&mut self, v: Vec<(String, String)>) {
        let past = Instant::now() - Duration::from_secs(5);
        self.apps = v
            .into_iter()
            .enumerate()
            .map(|(i, (title, path))| Btn { hwnd: i as isize + 1, exe: Some(path.clone()), id: path.to_lowercase(), launch: path, pin: None, title, min: i == 4, scale: Spring::new(1.0), x: Spring::new(6.0 + i as f32 * SLOT), born: past, hop: None })
            .collect();
        self.intro = past;
    }

    #[cfg(feature = "demo")]
    pub fn demo_intro(&mut self) {
        self.intro = Instant::now();
        for (i, b) in self.apps.iter_mut().enumerate() {
            b.born = self.intro + Duration::from_millis(250 + i as u64 * 60);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        // Between two app icons counts as the nearer one, so there is no gap to fall into.
        if let Some(i) = self.hovered_slot(x, y) {
            return Some(Hit::App(self.apps[i].hwnd));
        }
        self.items.iter().find(|(r, h, _)| !matches!(h, Hit::App(_)) && r.contains(x, y)).map(|(_, h, _)| *h)
    }

    fn apps_island(&self) -> Option<R> {
        self.items.iter().find(|(_, h, _)| matches!(h, Hit::App(_))).map(|(_, _, i)| self.islands[*i])
    }

    fn hovered_slot(&self, mx: f32, my: f32) -> Option<usize> {
        let r = self.apps_island()?;
        let n = self.apps.len().min(self.fit.apps);
        if n == 0 || mx < r.x || mx >= r.right() || my < r.y - 2.0 || my >= r.bottom() {
            return None;
        }
        Some((((mx - r.x - 5.0) / SLOT).floor().max(0.0) as usize).min(n - 1))
    }

    /// Everything that can stand beside the clock, in no chosen order.
    fn available(&self) -> Vec<(Hit, String)> {
        let s = &self.status;
        let mut v: Vec<(Hit, String)> = s.tray.iter().map(|t| (Hit::Tray(t.id()), t.key.clone())).collect();
        if self.bt.radio.is_some() {
            v.push((Hit::Bluetooth, "bluetooth".into()));
        }
        v.push((Hit::Net, "net".into()));
        if s.battery.is_some() {
            v.push((Hit::Battery, "battery".into()));
        }
        v.push((Hit::Bell, "bell".into()));
        v
    }

    /// How it is until the user moves something: what Windows shows, but OneDrive behind the arrow.
    pub fn first_order(&self) -> Vec<String> {
        let tray = self.status.tray.iter().filter(|t| t.shown && t.key != "tray:onedrive").map(|t| t.key.clone());
        tray.chain(["bluetooth", "net", "battery", "bell"].map(String::from)).collect()
    }

    pub fn key_of(&self, h: Hit) -> Option<String> {
        self.available().into_iter().find(|(o, _)| *o == h).map(|(_, k)| k)
    }

    /// What is behind the arrow.
    pub fn kept_away(&self) -> Vec<Hit> {
        self.available().into_iter().filter(|(_, k)| !self.order.contains(k)).map(|(h, _)| h).collect()
    }

    /// What the notification island holds, and how wide each is. The arrow is always last.
    fn status_items(&self) -> Vec<(Hit, f32)> {
        let all = self.available();
        let mut v: Vec<(Hit, f32)> = self.order.iter().filter_map(|k| all.iter().find(|(_, o)| o == k)).map(|(h, _)| (*h, match h {
            Hit::Tray(_) => 32.0,
            Hit::Battery => 62.0,
            _ => 36.0,
        })).collect();
        v.push((Hit::More, 28.0));
        v
    }

    /// The island beside the clock.
    pub fn status_island(&self) -> R {
        self.items.iter().find(|(_, h, _)| *h == Hit::More).map(|(_, _, i)| self.islands[*i]).unwrap_or_default()
    }

    /// The first icon to the right of `x`, not counting `what`, which is being moved.
    pub fn item_after(&self, x: f32, what: Hit) -> Option<String> {
        let on: Vec<Hit> = self.status_items().into_iter().map(|i| i.0).filter(|h| *h != what && *h != Hit::More).collect();
        let next = on.into_iter().find(|h| self.items.iter().any(|(r, o, _)| o == h && r.cx() > x))?;
        self.key_of(next)
    }

    /// Moves an app to the place in the row that is at `x`.
    pub fn move_app(&mut self, h: isize, x: f32) {
        let Some(r) = self.apps_island() else { return };
        let n = self.apps.len().min(self.fit.apps);
        let to = (((x - r.x - 5.0) / SLOT).floor().max(0.0) as usize).min(n.saturating_sub(1));
        if let Some(from) = self.apps.iter().position(|b| b.hwnd == h) {
            let b = self.apps.remove(from);
            self.apps.insert(to, b);
        }
    }

    /// The pins the row shows, from left to right.
    pub fn pins_in_row(&self) -> Vec<usize> {
        self.apps.iter().filter_map(|b| b.pin).collect()
    }

    /// Draws one movable icon in the middle of `r`: in the arrow's panel, and under the pointer.
    pub fn draw_item(&self, surf: &mut Surface, gfx: &mut Gfx, c: &Colors, h: Hit, r: R, zoom: f32) {
        if let Hit::App(w) = h {
            let Some(b) = self.apps.iter().find(|b| b.hwnd == w) else { return };
            let s = 22.0 * zoom;
            let ir = R::new(r.cx() - s / 2.0, r.cy() - s / 2.0, s, s);
            let (exe, running, launch) = (b.exe.clone(), b.running(), b.launch.clone());
            if !surf.picture(gfx, &format!("w{}", w), ir, 1.0, || if running { sys::window_icon(w, exe.as_deref()) } else { sys::big_icon(&launch) }) {
                surf.glyph(gfx, '\u{E8A7}', ir, 18.0, c.text);
            }
            return;
        }
        draw_status(surf, gfx, c, (&self.status, &self.bt, self.unread), h, r, zoom);
    }

    fn status_width(&self) -> f32 {
        12.0 + self.status_items().iter().map(|i| i.1).sum::<f32>()
    }

    /// The words that explain an item of the notification island.
    pub fn status_label(&self, h: Hit) -> Option<String> {
        let s = &self.status;
        Some(match h {
            Hit::Tray(id) => one_line(&s.tray.iter().find(|t| t.id() == id)?.tip),
            Hit::More => "More icons".into(),
            Hit::Bluetooth => self.bt.text(),
            Hit::Net => s.net.text(),
            Hit::Battery => s.battery.as_ref()?.text(),
            Hit::Bell => match self.unread {
                0 => "Notifications".into(),
                1 => "1 new notification".into(),
                n => format!("{} new notifications", n),
            },
            _ => return None,
        })
    }

    /// Where the islands start, in screen pixels: panels open above this.
    pub fn islands_top_px(&self) -> i32 {
        self.y + (TOP * self.surf.scale) as i32
    }

    pub fn center_px(&self) -> i32 {
        self.x + self.surf.pw / 2
    }

    pub fn item_center_px(&self, hit: Hit) -> Option<i32> {
        self.items.iter().find(|(_, h, _)| *h == hit).map(|(r, _, _)| self.x + (r.cx() * self.surf.scale) as i32)
    }

    fn layout(&mut self, clock_w: f32) -> (f32, f32) {
        self.items.clear();
        self.islands.clear();
        let y = TOP;
        let mut x = SIDE;

        let add = |bar: &mut Bar, x: &mut f32, w: f32, gap: f32| -> usize {
            bar.islands.push(R::new(*x, y, w, ISL));
            *x += w + gap;
            bar.islands.len() - 1
        };

        let i = add(self, &mut x, 52.0, GAP);
        self.items.push((R::new(SIDE + 6.0, y + 6.0, 40.0, 40.0), Hit::Search, i));

        let aw = self.apps_w.x.max(0.0);
        if aw > 0.5 {
            let gap = GAP * (aw / 30.0).min(1.0);
            let ax = x;
            let i = add(self, &mut x, aw, gap);
            let n = self.apps.len().min(self.fit.apps);
            for b in self.apps.iter().take(n) {
                self.items.push((R::new(ax + b.x.x, y + 6.0, 40.0, 40.0), Hit::App(b.hwnd), i));
            }
        }

        let pw = self.pill_w.x;
        let px = x;
        let i = add(self, &mut x, pw, GAP);
        self.items.push((R::new(px, y, pw, ISL), Hit::Pill, i));

        if self.fit.media {
            let mx = x;
            let i = add(self, &mut x, FOUR, GAP);
            for (k, h) in [Hit::Prev, Hit::Play, Hit::Next, Hit::Volume].into_iter().enumerate() {
                self.items.push((R::new(mx + 6.0 + k as f32 * 38.0, y + 6.0, 36.0, 40.0), h, i));
            }
        }

        if self.fit.stats {
            let sx = x;
            let i = add(self, &mut x, THREE, GAP);
            for (k, h) in [Hit::Cpu, Hit::Ram, Hit::Disk].into_iter().enumerate() {
                self.items.push((R::new(sx + 6.0 + k as f32 * 50.0, y + 6.0, 50.0, 40.0), h, i));
            }
        }

        let tx = x;
        let items = self.status_items();
        let w = self.status_w.x.max(20.0);
        let i = add(self, &mut x, w, GAP);
        let mut at = 6.0;
        for (h, w) in items {
            let px = tx + self.status_x.get(&h).map(|s| s.x).unwrap_or(at);
            self.items.push((R::new(px, y + 6.0, w, 40.0), h, i));
            at += w;
        }

        let cx = x;
        let i = add(self, &mut x, clock_w, 0.0);
        self.items.push((R::new(cx, y, clock_w, ISL), Hit::Clock, i));

        (x + SIDE, TOP + ISL + BOT)
    }
}

/// One icon of the notification area, in the middle of `g`.
fn draw_status(surf: &mut Surface, gfx: &mut Gfx, c: &Colors, (s, bt, unread): (&Status, &bt::State, u32), h: Hit, g: R, k: f32) {
    match h {
        Hit::Tray(id) => {
            let Some(t) = s.tray.iter().find(|t| t.id() == id) else { return };
            let z = 18.0 * k;
            let r = R::new(g.cx() - z / 2.0, g.cy() - z / 2.0, z, z);
            if !surf.picture(gfx, &t.picture(), r, 1.0, || t.load()) {
                surf.glyph(gfx, '\u{E8A7}', r, 14.0 * k, c.text);
            }
        }
        Hit::More => surf.glyph(gfx, '\u{E70E}', g, 11.0 * k, c.text),
        Hit::Net => surf.glyph(gfx, s.net.glyph(), g, 15.0 * k, if s.net.online() { c.text } else { c.amber }),
        Hit::Bluetooth => {
            let on = bt.radio == Some(true);
            surf.glyph(gfx, '\u{E702}', g, 15.0 * k, if on { c.text } else { c.faint });
            if on && !bt.connected().is_empty() {
                surf.fill_circle(g.cx() + 7.5 * k, g.cy() - 7.0 * k, 3.0, c.accent);
            }
        }
        Hit::Battery => {
            let Some(b) = &s.battery else { return };
            let col = if b.percent <= 20 && !b.charging { c.amber } else { c.text };
            if g.w < 56.0 {
                surf.glyph(gfx, b.glyph(), g, 16.0 * k, col);
                return;
            }
            surf.glyph(gfx, b.glyph(), R::new(g.x + 2.0, g.y, 26.0, g.h), 16.0 * k, col);
            surf.text(gfx, &format!("{}%", b.percent), R::new(g.x + 28.0, g.y, g.w - 28.0, g.h), Font::Ui, 12.0, 600, Align::Left, col);
        }
        Hit::Bell => {
            surf.glyph(gfx, '\u{EA8F}', g, 15.0 * k, c.text);
            if unread > 0 {
                let text = if unread > 9 { "9+".to_string() } else { unread.to_string() };
                let b = R::new(g.cx() + 1.0, g.cy() - 15.0, if unread > 9 { 19.0 } else { 14.0 }, 14.0);
                surf.fill_round(b.grow(1.5), 8.5, rgb(0x1B1C23, 1.0));
                surf.fill_round(b, 7.0, c.accent);
                surf.text(gfx, &text, b, Font::Ui, 9.5, 700, Align::Center, rgb(0x111217, 1.0));
            }
        }
        _ => {}
    }
}

/// The number a pinned app goes by while it has no window; no real window has one this large.
fn stand_in(p: &Pin) -> isize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.path.to_lowercase().hash(&mut h);
    NOT_RUNNING | (h.finish() & 0x3FFF_FFFF_FFFF_FFFF) as isize
}

fn press_scale(p: Option<(Hit, Instant)>, hit: Hit) -> f32 {
    match p {
        Some((h, t)) if h == hit => {
            let s = t.elapsed().as_secs_f32();
            if s < 0.07 {
                1.0 - 0.14 * (s / 0.07)
            } else if s < 0.7 {
                let u = s - 0.07;
                1.0 - 0.14 * (-u * 9.0).exp() * (u * 22.0).cos()
            } else {
                1.0
            }
        }
        _ => 1.0,
    }
}

fn hop(t: Option<Instant>) -> f32 {
    match t {
        Some(t) => {
            let s = t.elapsed().as_secs_f32();
            if s < 0.36 {
                -10.0 * (std::f32::consts::PI * s / 0.36).sin()
            } else {
                0.0
            }
        }
        None => 0.0,
    }
}

fn level_glyph(v: f32, muted: bool) -> char {
    if muted {
        '\u{E74F}'
    } else if v < 0.01 {
        '\u{E992}'
    } else if v < 0.34 {
        '\u{E993}'
    } else if v < 0.67 {
        '\u{E994}'
    } else {
        '\u{E995}'
    }
}

pub fn volume_glyph(v: f32, muted: bool) -> char {
    level_glyph(v, muted)
}

/// Four bars that dance while music plays and lie flat when it stops.
fn draw_wave(surf: &Surface, x: f32, cy: f32, t: f32, live: f32, c: D2D1_COLOR_F) {
    let f = [7.3f32, 9.1, 6.2, 8.4];
    let p = [0.0f32, 1.7, 3.1, 4.4];
    for i in 0..4 {
        let a = ((t * f[i] + p[i]).sin() * 0.5 + 0.5) * (0.55 + 0.45 * (t * 1.9 + i as f32).sin().abs());
        let h = 3.0 + 13.0 * a * live;
        surf.fill_round(R::new(x + i as f32 * 5.0, cy - h / 2.0, 3.0, h), 1.5, c);
    }
}

fn draw_pill_view(surf: &Surface, gfx: &mut crate::gfx::Gfx, c: &Colors, v: &PillView, r: R, alpha: f32, dy: f32, t: f32) {
    if alpha <= 0.01 {
        return;
    }
    if v.kind == PillKind::Idle {
        surf.glyph(gfx, '\u{E80F}', R::new(r.x, r.y + dy, r.w, r.h), 15.0, fade(c.dim, alpha));
        return;
    }
    let (tx, tw, align) = if v.wave {
        draw_wave(surf, r.x + 19.0, r.cy() + dy, t, if v.kind == PillKind::Media && v.wave { 1.0 } else { 0.0 }, fade(c.accent, alpha));
        (r.x + 46.0, r.w - 62.0, Align::Left)
    } else if v.kind == PillKind::Media {
        surf.glyph(gfx, '\u{E8D6}', R::new(r.x + 12.0, r.y + dy, 26.0, r.h), 13.0, fade(c.dim, alpha));
        (r.x + 46.0, r.w - 62.0, Align::Left)
    } else {
        (r.x + 16.0, r.w - 32.0, Align::Center)
    };
    let has_sub = !v.sub.is_empty();
    let ty = if has_sub { r.y + 7.0 } else { r.y + 15.0 };
    surf.text(gfx, &v.title, R::new(tx, ty + dy, tw, 22.0), Font::Ui, 14.5, 600, align, fade(v.color, alpha));
    if has_sub {
        surf.text(gfx, &v.sub, R::new(tx, r.y + 28.0 + dy, tw, 15.0), Font::Ui, 11.0, 400, align, fade(c.dim, alpha));
    }
    if let Some(p) = v.progress {
        let br = R::new(r.x + 22.0, r.bottom() - 7.0 + dy, r.w - 44.0, 3.0);
        surf.fill_round(br, 1.5, fade(c.faint, alpha));
        let col = if v.kind == PillKind::Volume { c.accent } else { c.amber };
        surf.fill_round(R::new(br.x, br.y, (br.w * p.clamp(0.0, 1.0)).max(3.0), br.h), 1.5, fade(col, alpha));
    }
}

impl App {
    /// For `--render`: as if the bar had been on screen for a while.
    pub fn bar_skip_intro(&mut self) {
        let past = Instant::now() - Duration::from_secs(5);
        self.bar.intro = past;
        for b in &mut self.bar.apps {
            b.born = past;
        }
    }

    pub fn bar_app_centers(&mut self) -> Vec<(f32, f32)> {
        self.draw_bar();
        self.bar.items.iter().filter(|(_, h, _)| matches!(h, Hit::App(_))).map(|(r, _, _)| (r.cx(), r.cy())).collect()
    }

    /// The row of apps: each pinned app in its place, as its open windows or as a button
    /// that starts it, and then every other window in the order they opened.
    pub fn refresh_apps(&mut self) {
        let found = sys::app_windows();
        let first = self.bar.apps.is_empty();
        let was: Vec<(isize, String)> = self.bar.apps.iter().map(|b| (b.hwnd, b.id.clone())).collect();
        let old = std::mem::take(&mut self.bar.apps);
        let (mut open, mut idle): (Vec<Btn>, Vec<Btn>) = old.into_iter().partition(|b| b.running());
        let surf = &mut self.bar.surf;
        open.retain(|b| {
            let keep = found.contains(&b.hwnd);
            if !keep {
                surf.forget(&format!("w{}", b.hwnd));
            }
            keep
        });
        let fresh = |hwnd: isize, exe: Option<String>, id: String, launch: String, i: usize| Btn {
            hwnd,
            exe,
            id,
            launch,
            pin: None,
            title: String::new(),
            min: false,
            scale: Spring::new(1.0),
            x: Spring::new(-1.0), // set once its place is known
            born: if first { Instant::now() + Duration::from_millis(250 + i as u64 * 35) } else { Instant::now() },
            hop: None,
        };
        for (i, h) in found.into_iter().enumerate() {
            if !open.iter().any(|b| b.hwnd == h) {
                let exe = sys::exe(sys::hwnd(h));
                let (id, launch) = sys::app_id(h, exe.as_deref());
                open.push(fresh(h, exe, id, launch, i));
            }
        }
        let mut row: Vec<Btn> = Vec::with_capacity(open.len() + self.pins.len());
        for (k, p) in self.pins.iter().enumerate() {
            let hwnd = stand_in(p);
            let mine: Vec<usize> = (0..open.len()).filter(|&i| p.owns(&open[i].id)).collect();
            let waiting = idle.iter().position(|b| b.hwnd == hwnd).map(|i| idle.swap_remove(i));
            if mine.is_empty() {
                let mut b = waiting.unwrap_or_else(|| fresh(hwnd, None, p.id.clone(), p.path.clone(), k));
                b.pin = Some(k);
                b.title = p.name.clone();
                row.push(b);
                continue;
            }
            for (n, i) in mine.into_iter().enumerate() {
                let mut b = open.remove(i - n);
                b.pin = Some(k);
                b.launch = p.path.clone();
                if let (Some(w), true) = (&waiting, n == 0 && b.x.x < 0.0) {
                    // The app has started: its window takes over the button.
                    b.x = w.x;
                    b.scale = w.scale;
                    b.born = w.born;
                    b.hop = w.hop;
                }
                row.push(b);
            }
        }
        for mut b in open {
            b.pin = None;
            row.push(b);
        }
        // Everything stays where it was, however it got there; a window that takes the place of
        // a pin's button, or the other way round, takes its place in the row as well.
        let pins = &self.pins;
        let rank = |b: &Btn| -> f32 {
            let at = |i: Option<usize>| i.map(|i| i as f32);
            let same = at(was.iter().position(|w| w.0 == b.hwnd));
            let pin = b.pin.and_then(|k| pins.get(k)).and_then(|p| {
                let button = stand_in(p);
                let last = at(was.iter().rposition(|w| p.owns(&w.1))).map(|i| i + 0.5);
                at(was.iter().position(|w| w.0 == button)).or(last)
            });
            same.or(pin).unwrap_or(f32::MAX)
        };
        row.sort_by(|a, b| rank(a).total_cmp(&rank(b)));
        for (i, b) in row.iter_mut().enumerate() {
            if b.x.x < 0.0 {
                b.x.snap(6.0 + i as f32 * SLOT);
            }
            if b.running() {
                b.title = sys::title(sys::hwnd(b.hwnd));
                b.min = sys::is_minimized(b.hwnd);
            }
        }
        self.bar.apps = row;
    }

    pub fn update_stats(&mut self) {
        if let Some(t) = sys::cpu_times() {
            if let Some(l) = self.bar.last_times {
                let idle = t.0.saturating_sub(l.0) as f64;
                let total = (t.1.saturating_sub(l.1) + t.2.saturating_sub(l.2)) as f64;
                if total > 0.0 {
                    self.bar.cpu = (1.0 - idle / total).clamp(0.0, 1.0) as f32;
                }
            }
            self.bar.last_times = Some(t);
        }
        self.bar.ram = sys::memory();
        if let Some(d) = sys::disk() {
            self.bar.disk = d;
        }
    }

    pub fn update_volume(&mut self) {
        if let Some((v, m)) = sys::volume() {
            let changed = (v - self.bar.volume).abs() > 0.005 || m != self.bar.muted;
            self.bar.volume = v;
            self.bar.muted = m;
            if changed && self.panel.mode != Mode::Sound && self.ticks > 2 {
                self.volume_flash = Some((v, m, Instant::now())); // changed elsewhere, e.g. by the keyboard
            }
        }
    }

    /// What the pill should say now.
    pub fn pill_view(&self) -> PillView {
        let c = &self.c;
        if let Some((v, muted, at)) = self.volume_flash {
            if at.elapsed() < Duration::from_millis(1600) {
                return PillView {
                    kind: PillKind::Volume,
                    title: if muted { "Muted".into() } else { format!("{}%", (v * 100.0).round()) },
                    sub: "Volume".into(),
                    color: c.text,
                    progress: Some(if muted { 0.0 } else { v }),
                    wave: false,
                };
            }
        }
        if let Some((text, at)) = &self.note {
            if at.elapsed() < Duration::from_millis(1800) {
                return PillView { kind: PillKind::Note, title: text.clone(), sub: String::new(), color: c.text, progress: None, wave: false };
            }
        }
        if let Some(at) = self.times_up {
            if at.elapsed() < Duration::from_secs(12) {
                return PillView { kind: PillKind::TimesUp, title: "Time's up".into(), sub: "Focus session finished".into(), color: c.amber, progress: None, wave: false };
            }
        }
        if let Some(end) = self.timer_end {
            let left = end.saturating_duration_since(Instant::now());
            let done = 1.0 - left.as_secs_f32() / self.timer_len.as_secs_f32().max(1.0);
            return PillView { kind: PillKind::Timer, title: fmt_left(left), sub: "Focus".into(), color: c.amber, progress: Some(done), wave: false };
        }
        let m = &self.m;
        let recent_pause = self.paused_at.map(|t| t.elapsed() < Duration::from_secs(20)).unwrap_or(false);
        if m.present && (m.playing || recent_pause) && !m.title.is_empty() {
            let sub = if m.artist.is_empty() { m.app.clone() } else { m.artist.clone() };
            return PillView { kind: PillKind::Media, title: m.title.clone(), sub, color: c.text, progress: None, wave: m.playing };
        }
        PillView { kind: PillKind::Idle, title: String::new(), sub: String::new(), color: c.dim, progress: None, wave: false }
    }

    fn pill_width(&mut self, v: &PillView) -> f32 {
        if v.kind == PillKind::Idle {
            return 58.0;
        }
        let wa = self.gfx.measure(&v.title, Font::Ui, 14.5, 600);
        let wb = self.gfx.measure(&v.sub, Font::Ui, 11.0, 400);
        let extra = if v.kind == PillKind::Media { 64.0 } else { 36.0 };
        (wa.max(wb) + extra).max(118.0).min(self.bar.fit.pill)
    }

    /// Moves every animated value one step. Returns (something is moving, only the sound wave is).
    pub fn step_bar(&mut self, dt: f32) -> (bool, bool) {
        let mut busy = false;
        let fg = if cfg!(feature = "demo") { 1 } else { sys::foreground() };
        let mouse = self.bar.mouse;
        self.bar.fit = fit(sys::room().0, self.bar.status_width(), self.bar.clock_w, self.bar.apps.len());
        let now = Instant::now();
        let n = self.bar.apps.len().min(self.bar.fit.apps);
        let isl = self.bar.apps_island();
        let hovered = mouse.and_then(|(mx, my)| self.bar.hovered_slot(mx, my));
        // Over an open panel the label would only be in the way.
        let covered = self.follow_open() || (self.panel.mode.is_flyout() && self.panel.closing.is_none());
        let label = match (hovered, isl, mouse) {
            (Some(i), Some(r), _) => Some((r.x + 6.0 + i as f32 * SLOT + 20.0, self.bar.apps[i].title.clone())),
            (None, _, Some((mx, my))) if !covered => self.bar.hit(mx, my).and_then(|h| {
                let r = self.bar.items.iter().find(|(_, o, _)| *o == h)?.0;
                Some((r.cx(), self.bar.status_label(h)?))
            }),
            _ => None,
        }
        .filter(|l| !l.1.is_empty());
        let status_w = self.bar.status_width();
        if self.bar.status_w.x < 1.0 {
            self.bar.status_w.snap(status_w);
        }
        busy |= self.bar.status_w.step(status_w, dt, SNAPPY, 0.05);
        // The icons slide to their places; one that is new starts there.
        let mut at = 6.0;
        let items = self.bar.status_items();
        self.bar.status_x.retain(|h, _| items.iter().any(|i| i.0 == *h));
        for (h, w) in items {
            busy |= self.bar.status_x.entry(h).or_insert(Spring::new(at)).step(at, dt, SNAPPY, 0.05);
            at += w;
        }

        let bar = &mut self.bar;
        for (i, b) in bar.apps.iter_mut().enumerate().take(n) {
            let tx = 6.0 + i as f32 * SLOT;
            busy |= b.x.step(tx, dt, SNAPPY, 0.05);
            // The row swells around the pointer: the icon under it most, its neighbours a little.
            let target = match (mouse, isl, hovered) {
                (Some((mx, _)), Some(r), Some(_)) => {
                    let d = ((r.x + tx + 20.0) - mx).abs();
                    1.0 + 0.30 * (1.0 - d / 90.0).max(0.0).powf(1.5)
                }
                _ => 1.0,
            };
            busy |= b.scale.step(target, dt, BOUNCY, 0.001);
            if b.hop.map(|t| t.elapsed() < Duration::from_millis(400)).unwrap_or(false) {
                busy = true;
            }
            if now < b.born + Duration::from_millis(450) {
                busy = true;
            }
        }
        let aw = if n > 0 { 12.0 + n as f32 * SLOT - 2.0 } else { 0.0 };
        busy |= bar.apps_w.step(aw, dt, SNAPPY, 0.05);

        // One highlight that slides from app to app instead of each lighting up on its own.
        match hovered {
            Some(i) => {
                let tx = 6.0 + i as f32 * SLOT;
                if bar.hl_a.x < 0.05 {
                    bar.hl_x.snap(tx);
                }
                busy |= bar.hl_x.step(tx, dt, SNAPPY, 0.05);
                busy |= bar.hl_a.step(1.0, dt, SOFT, 0.002);
            }
            None => busy |= bar.hl_a.step(0.0, dt, SOFT, 0.002),
        }
        match label {
            Some((cx, title)) => {
                if title != bar.label {
                    if bar.label_a.x > 0.05 {
                        bar.label_prev = Some((std::mem::take(&mut bar.label), now));
                    }
                    bar.label = title;
                    bar.label_since = now;
                }
                if bar.label_a.x < 0.05 {
                    bar.label_x.snap(cx);
                }
                busy |= bar.label_x.step(cx, dt, SNAPPY, 0.05);
                busy |= bar.label_a.step(1.0, dt, SOFT, 0.002);
            }
            None => busy |= bar.label_a.step(0.0, dt, SOFT, 0.002),
        }
        if bar.label_prev.as_ref().map(|p| p.1.elapsed() < Duration::from_millis(220)).unwrap_or(false) {
            busy = true;
        } else {
            bar.label_prev = None;
        }

        // The line under the app in front slides to the next one.
        match bar.apps.iter().take(n).position(|b| b.hwnd == fg) {
            Some(i) => {
                let cx = 6.0 + i as f32 * SLOT + 20.0;
                if bar.ind_a.x < 0.05 {
                    bar.ind_x.snap(cx);
                }
                busy |= bar.ind_x.step(cx, dt, BOUNCY, 0.05);
                busy |= bar.ind_w.step(16.0, dt, BOUNCY, 0.05);
                busy |= bar.ind_a.step(1.0, dt, SOFT, 0.002);
            }
            None => {
                busy |= bar.ind_w.step(5.0, dt, SOFT, 0.05);
                busy |= bar.ind_a.step(0.0, dt, SOFT, 0.002);
            }
        }

        let items = bar.items.clone();
        for (r, h, _) in &items {
            if matches!(h, Hit::App(_)) {
                continue;
            }
            let target = match mouse {
                Some((mx, my)) if r.contains(mx, my) => 1.0,
                _ => 0.0,
            };
            busy |= bar.hover.entry(*h).or_insert(Spring::new(0.0)).step(target, dt, HOVER, 0.002);
        }
        bar.isl_hover.resize(bar.islands.len(), Spring::new(0.0));
        for (k, r) in bar.islands.clone().iter().enumerate() {
            let target = match mouse {
                Some((mx, my)) if r.contains(mx, my) => 1.0,
                _ => 0.0,
            };
            busy |= bar.isl_hover[k].step(target, dt, SOFT, 0.002);
        }
        if let Some((_, t)) = bar.press {
            if t.elapsed() < Duration::from_millis(750) {
                busy = true;
            } else {
                bar.press = None;
            }
        }
        if let Some((.., t)) = bar.ripple {
            if t.elapsed() < Duration::from_millis(520) {
                busy = true;
            } else {
                bar.ripple = None;
            }
        }
        if bar.play_pop.map(|t| t.elapsed() < Duration::from_millis(450)).unwrap_or(false) {
            busy = true;
        }
        if bar.intro.elapsed() < Duration::from_millis(1400) {
            busy = true;
        }
        let start_on = self.panel.mode == Mode::Launcher && self.panel.start && self.panel.closing.is_none();
        let bar = &mut self.bar;
        busy |= bar.start_glow.step(if start_on { 1.0 } else { 0.0 }, dt, SOFT, 0.002);
        let targets = [bar.cpu, bar.ram.0, bar.disk.1];
        for (s, t) in bar.meters.iter_mut().zip(targets) {
            busy |= s.step(t, dt, SOFT, 0.002);
        }

        // The pill: cross-fade when what it shows changes, and grow or shrink to fit.
        let view = self.pill_view();
        let changed = self.bar.pill.as_ref().map(|p| p.key() != view.key()).unwrap_or(true);
        if changed {
            if let Some(old) = self.bar.pill.take() {
                self.bar.pill_prev = Some((old, now));
            }
            self.bar.pill_since = now;
        }
        let target = self.pill_width(&view);
        let wave = view.wave;
        self.bar.pill = Some(view);
        let bar = &mut self.bar;
        busy |= bar.pill_w.step(target, dt, BOUNCY, 0.1);
        if bar.pill_since.elapsed() < Duration::from_millis(380) {
            busy = true;
        } else {
            bar.pill_prev = None;
        }
        if self.volume_flash.map(|f| f.2.elapsed() < Duration::from_millis(1700)).unwrap_or(false) {
            busy = true;
        }
        (busy, wave && !busy)
    }

    pub fn draw_bar(&mut self) {
        let st = sys::now();
        let (clock_t, clock_d) = (sys::time_text(&st), sys::date_text(&st, "ddd d MMM"));
        let clock_w = (self.gfx.measure(&clock_t, Font::Ui, 15.0, 600).max(self.gfx.measure(&clock_d, Font::Ui, 11.0, 400)) + 34.0).max(92.0);
        self.bar.clock_w = clock_w;
        let (w, h) = self.bar.layout(clock_w);
        let label_w = if self.bar.label_a.x > 0.01 { self.gfx.measure(&self.bar.label, Font::Ui, 12.5, 600).min(380.0) + 26.0 } else { 0.0 };
        let start_open = self.bar.start_glow.x.clamp(0.0, 1.0);
        let (in_hand, over_arrow) = self.drag.as_ref().filter(|d| d.on).map(|d| (Some(d.what), d.over_arrow)).unwrap_or((None, false));
        let App { gfx, bar, c, m, .. } = self;
        let t = bar.epoch.elapsed().as_secs_f32();
        let drive = format!("{} FREE", sys::system_drive());
        bar.w = w;
        bar.surf.begin(w, h);
        let intro = bar.intro.elapsed().as_secs_f32();
        let islands = bar.islands.clone();
        let items = bar.items.clone();
        let mut apps_dy = 0.0;
        for (i, isl) in islands.iter().enumerate() {
            if isl.w < 14.0 {
                continue;
            }
            // On start the islands rise from the bottom edge one after another.
            let k = ((intro - 0.06 * i as f32) / 0.55).clamp(0.0, 1.0);
            let dy = (1.0 - ease_out_back(k)) * (ISL + BOT + 16.0);
            bar.surf.transform(1.0, 0.0, 0.0, 0.0, dy);
            let ih = bar.isl_hover.get(i).map(|s| s.x).unwrap_or(0.0);
            bar.surf.shadow(*isl, 20.0, 1.0 + 0.4 * ih);
            bar.surf.fill_round(*isl, 20.0, c.panel);
            bar.surf.stroke_round(isl.inset(0.5), 19.5, rgb(0xFFFFFF, 0.12 + 0.10 * ih), 1.0);

            let is_apps = items.iter().any(|(_, h, k)| *k == i && matches!(h, Hit::App(_)));
            if is_apps {
                apps_dy = dy;
                bar.surf.clip(isl.inset(1.0));
                if bar.hl_a.x > 0.01 {
                    bar.surf.fill_round(R::new(isl.x + bar.hl_x.x, isl.y + 6.0, 40.0, 40.0), 12.0, rgb(0xFFFFFF, 0.10 * bar.hl_a.x));
                }
                bar.surf.unclip();
            }

            for (r, hit, _) in items.iter().filter(|(_, _, k)| *k == i) {
                let (r, hit) = (*r, *hit);
                if in_hand == Some(hit) {
                    continue; // it hangs on the pointer, and its place stays free
                }
                let hv = if over_arrow && hit == Hit::More { 1.6 } else { bar.hover.get(&hit).map(|s| s.x).unwrap_or(0.0) };
                let ps = press_scale(bar.press, hit);
                if let Some((rh, px, py, at)) = bar.ripple {
                    if rh == hit && !matches!(hit, Hit::App(_)) {
                        // A round light spreads from where the click landed.
                        let k = at.elapsed().as_secs_f32() / 0.5;
                        let rad = 6.0 + 46.0 * ease_out_cubic(k);
                        let cr = R::new((px - rad).max(r.x + 2.0), (py - rad).max(r.y + 2.0), 0.0, 0.0);
                        let cr = R::new(cr.x, cr.y, (px + rad).min(r.right() - 2.0) - cr.x, (py + rad).min(r.bottom() - 2.0) - cr.y);
                        bar.surf.fill_round(cr, rad.min(12.0), rgb(0xFFFFFF, 0.16 * (1.0 - k).max(0.0)));
                    }
                }
                match hit {
                    Hit::App(hw) => {
                        let Some(b) = bar.apps.iter().find(|b| b.hwnd == hw) else { continue };
                        let pop = {
                            let s = Instant::now().saturating_duration_since(b.born).as_secs_f32();
                            if Instant::now() < b.born { 0.0 } else { ease_out_back(s / 0.42) }
                        };
                        let (scale, min, exe, running, launch) = (b.scale.x, b.min, b.exe.clone(), b.running(), b.launch.clone());
                        let lift = hop(b.hop);
                        let size = 26.0 * scale * ps * pop;
                        if size < 0.5 {
                            continue;
                        }
                        let ir = R::new(r.cx() - size / 2.0, r.bottom() - 8.0 - size + lift - 4.0 * (scale - 1.0) / 0.3, size, size);
                        let key = format!("w{}", hw);
                        let ok = bar.surf.picture(gfx, &key, ir, if min { 0.5 } else { 1.0 }, || if running { sys::window_icon(hw, exe.as_deref()) } else { sys::big_icon(&launch) });
                        if !ok {
                            bar.surf.glyph(gfx, '\u{E8A7}', ir, 18.0 * scale * pop, c.text);
                        }
                        if running {
                            bar.surf.fill_round(R::new(r.cx() - 2.0, r.bottom() - 3.5, 4.0, 3.0), 1.5, fade(if min { c.faint } else { c.dim }, pop));
                        }
                    }
                    Hit::Pill => {
                        if hv > 0.01 {
                            bar.surf.fill_round(r.inset(4.0), 16.0, rgb(0xFFFFFF, 0.06 * hv));
                        }
                        bar.surf.clip(r.inset(2.0));
                        let k = ease_out_cubic(bar.pill_since.elapsed().as_secs_f32() / 0.34);
                        if let Some((old, _)) = &bar.pill_prev {
                            draw_pill_view(&bar.surf, gfx, c, old, r, 1.0 - k, -12.0 * k, t);
                        }
                        if let Some(v) = &bar.pill {
                            let dy = if bar.pill_prev.is_some() { 12.0 * (1.0 - k) } else { 0.0 };
                            draw_pill_view(&bar.surf, gfx, c, v, r, if bar.pill_prev.is_some() { k } else { 1.0 }, dy, t);
                        }
                        bar.surf.unclip();
                    }
                    Hit::Search => {
                        // Start: four tiles that part a little under the pointer and spin into place when pressed.
                        if hv > 0.01 {
                            bar.surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.10 * hv));
                        }
                        let open = start_open;
                        let gap = 2.0 + 1.5 * hv + 1.0 * open;
                        let tile = 7.0 * ps;
                        let (cx, cy) = (r.cx(), r.cy());
                        for (k, (sx, sy)) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].into_iter().enumerate() {
                            let x = cx + sx * (gap / 2.0 + tile / 2.0) - tile / 2.0;
                            let y = cy + sy * (gap / 2.0 + tile / 2.0) - tile / 2.0;
                            let col = mix(c.text, c.accent, (open * 1.2 - k as f32 * 0.1).clamp(0.0, 1.0).max(hv * 0.35));
                            bar.surf.fill_round(R::new(x, y, tile, tile), 2.0, col);
                        }
                    }
                    Hit::Prev | Hit::Play | Hit::Next | Hit::Volume => {
                        if hv > 0.01 {
                            bar.surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.10 * hv));
                        }
                        let enabled = match hit {
                            Hit::Prev => !m.present || m.can_prev,
                            Hit::Next => !m.present || m.can_next,
                            _ => true,
                        };
                        let mut size = match hit {
                            Hit::Search => 16.0,
                            Hit::Play => 14.0,
                            Hit::Volume => 15.0,
                            _ => 13.0,
                        } * ps;
                        let g = match hit {
                            Hit::Search => '\u{E721}',
                            Hit::Prev => '\u{E892}',
                            Hit::Next => '\u{E893}',
                            Hit::Play => {
                                if let Some(at) = bar.play_pop {
                                    size *= 0.75 + 0.25 * ease_out_back(at.elapsed().as_secs_f32() / 0.4);
                                }
                                if m.playing { '\u{E769}' } else { '\u{E768}' }
                            }
                            _ => level_glyph(bar.volume, bar.muted),
                        };
                        let col = if enabled { c.text } else { c.faint };
                        bar.surf.glyph(gfx, g, R::new(r.x, r.y - 1.5 * hv, r.w, r.h), size, col);
                    }
                    Hit::Cpu | Hit::Ram | Hit::Disk => {
                        if hv > 0.01 {
                            bar.surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.07 * hv));
                        }
                        let (label, value, k) = match hit {
                            Hit::Cpu => ("CPU", format!("{}%", (bar.cpu * 100.0).round()), 0),
                            Hit::Ram => ("RAM", format!("{}%", (bar.ram.0 * 100.0).round()), 1),
                            _ => (drive.as_str(), format!("{:.0} GB", bar.disk.0), 2),
                        };
                        let frac = bar.meters[k].x;
                        bar.surf.text(gfx, label, R::new(r.x, r.y + 2.0, r.w, 12.0), Font::Ui, 9.0, 600, Align::Center, c.dim);
                        bar.surf.text(gfx, &value, R::new(r.x, r.y + 14.0, r.w, 18.0), Font::Ui, 13.0, 600, Align::Center, c.text);
                        let br = R::new(r.x + 10.0, r.y + 34.0, r.w - 20.0, 3.0);
                        bar.surf.fill_round(br, 1.5, c.faint);
                        let col = mix(c.accent, c.amber, ((frac - 0.75) / 0.15).clamp(0.0, 1.0));
                        bar.surf.fill_round(R::new(br.x, br.y, br.w * frac.clamp(0.02, 1.0), br.h), 1.5, col);
                    }
                    Hit::Tray(_) | Hit::More | Hit::Net | Hit::Bluetooth | Hit::Battery | Hit::Bell => {
                        if hv > 0.01 {
                            bar.surf.fill_round(r.inset(1.0), 11.0, rgb(0xFFFFFF, 0.10 * hv));
                        }
                        let g = R::new(r.x, r.y - 1.5 * hv, r.w, r.h);
                        let zoom = if matches!(hit, Hit::Tray(_)) { ps * (1.0 + 0.12 * hv) } else { ps };
                        draw_status(&mut bar.surf, gfx, c, (&bar.status, &bar.bt, bar.unread), hit, g, zoom);
                    }
                    Hit::Clock => {
                        if hv > 0.01 {
                            bar.surf.fill_round(r.inset(4.0), 16.0, rgb(0xFFFFFF, 0.06 * hv));
                        }
                        bar.surf.text(gfx, &clock_t, R::new(r.x, r.y + 7.0, r.w, 22.0), Font::Ui, 15.0, 600, Align::Center, c.text);
                        bar.surf.text(gfx, &clock_d, R::new(r.x, r.y + 28.0, r.w, 15.0), Font::Ui, 11.0, 400, Align::Center, c.dim);
                    }
                }
            }

            if is_apps && bar.ind_a.x > 0.01 {
                let iw = bar.ind_w.x;
                bar.surf.fill_round(R::new(isl.x + bar.ind_x.x - iw / 2.0, isl.y + 42.5, iw, 3.0), 1.5, fade(c.accent, bar.ind_a.x));
            }
        }
        bar.surf.reset_transform();

        // The window's name, in a label that follows the pointer along the row.
        {
            let a = bar.label_a.x;
            if a > 0.01 && label_w > 0.0 {
                let cx = bar.label_x.x.min(w - label_w / 2.0 - 4.0).max(label_w / 2.0 + 4.0);
                let lr = R::new(cx - label_w / 2.0, TOP - 40.0 + (1.0 - a) * 8.0 + apps_dy, label_w, 28.0);
                bar.surf.shadow(lr, 14.0, a * 0.8);
                bar.surf.fill_round(lr, 14.0, rgb(0x24252D, 0.97 * a));
                bar.surf.stroke_round(lr.inset(0.5), 13.5, rgb(0xFFFFFF, 0.14 * a), 1.0);
                bar.surf.clip(lr.inset(1.0));
                let k = ease_out_cubic(bar.label_since.elapsed().as_secs_f32() / 0.2);
                if let Some((old, _)) = &bar.label_prev {
                    bar.surf.text(gfx, old, R::new(lr.x + 13.0, lr.y - 8.0 * k, lr.w - 26.0, lr.h), Font::Ui, 12.5, 600, Align::Center, fade(c.text, a * (1.0 - k)));
                }
                let (dy, ka) = if bar.label_prev.is_some() { (8.0 * (1.0 - k), k) } else { (0.0, 1.0) };
                bar.surf.text(gfx, &bar.label, R::new(lr.x + 13.0, lr.y + dy, lr.w - 26.0, lr.h), Font::Ui, 12.5, 600, Align::Center, fade(c.text, a * ka));
                bar.surf.unclip();
            }
        }

        let (pw, ph) = (bar.surf.pw, bar.surf.ph);
        let bottom = if bar.at_edge { sys::primary_screen().bottom } else { sys::work_area().bottom };
        let screen = sys::primary_screen();
        bar.x = screen.left + ((screen.right - screen.left) - pw) / 2;
        bar.y = bottom - ph;
        bar.surf.end(bar.x, bar.y, 255);
    }

    pub fn bar_event(&mut self, e: Ev) {
        let s = self.bar.surf.scale;
        let at = |x: i32, y: i32| (x as f32 / s, y as f32 / s);
        match e {
            Ev::Move(_, x, y) => {
                if self.drag_move() {
                    self.bar.mouse = None;
                    return;
                }
                self.bar.mouse = Some(at(x, y));
                if !self.bar.tracking {
                    self.bar.tracking = true;
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.bar.surf.hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                }
            }
            Ev::Leave(_) => {
                self.bar.mouse = None;
                self.bar.tracking = false;
            }
            Ev::Down(_, x, y) => {
                let (px, py) = at(x, y);
                if let Some(h) = self.bar.hit(px, py) {
                    self.bar.press = Some((h, Instant::now()));
                    self.bar.ripple = Some((h, px, py, Instant::now()));
                    self.drag_ready(h, Win::Bar);
                }
            }
            Ev::Up(_, x, y) => {
                self.dirty = true;
                if self.drag_end() {
                    return; // it was moved, not clicked
                }
                let (px, py) = at(x, y);
                if let Some(h) = self.bar.hit(px, py) {
                    self.click(h);
                }
            }
            Ev::Middle(_, x, y) => {
                let (px, py) = at(x, y);
                if let Some(Hit::App(h)) = self.bar.hit(px, py) {
                    self.new_window(h);
                }
            }
            Ev::Right(_, x, y) => {
                let (px, py) = at(x, y);
                match self.bar.hit(px, py) {
                    Some(Hit::App(h)) => self.app_menu(h),
                    Some(Hit::Tray(id)) => self.press_tray(id, true),
                    Some(h @ (Hit::Net | Hit::Bluetooth | Hit::Battery | Hit::Bell)) => self.item_menu(h),
                    _ => self.bar_menu(),
                }
            }
            Ev::Wheel(_, d, x, y) => {
                let (px, py) = at(x, y);
                if matches!(self.bar.hit(px, py), Some(Hit::Prev | Hit::Play | Hit::Next | Hit::Volume | Hit::Pill)) {
                    self.nudge_volume(d);
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    pub fn nudge_volume(&mut self, wheel: i32) {
        let steps = (wheel as f32 / 120.0).clamp(-5.0, 5.0);
        if let Some((v, m)) = sys::change_volume(0.04 * steps) {
            self.bar.volume = v;
            self.bar.muted = m;
            if self.panel.mode != Mode::Sound {
                self.volume_flash = Some((v, m, Instant::now()));
            }
        }
    }

    pub fn media_cmd(&mut self, cmd: Cmd) {
        // Without a media session the keyboard's media keys are the only way to reach a player.
        let key = match cmd {
            Cmd::Toggle => VK_MEDIA_PLAY_PAUSE,
            Cmd::Next => VK_MEDIA_NEXT_TRACK,
            Cmd::Prev => VK_MEDIA_PREV_TRACK,
        };
        if matches!(cmd, Cmd::Toggle) {
            self.bar.play_pop = Some(Instant::now());
            if self.m.present {
                self.m.playing = !self.m.playing; // show it at once; the session confirms a moment later
            }
        }
        if !(self.m.present && self.media.send(cmd)) {
            sys::tap(key.0);
        }
    }

    fn click(&mut self, h: Hit) {
        match h {
            Hit::Search => self.open_launcher(true),
            Hit::Pill | Hit::Clock => self.toggle_panel(Mode::Home),
            Hit::App(w) => {
                if let Some(b) = self.bar.apps.iter_mut().find(|b| b.hwnd == w) {
                    b.hop = Some(Instant::now());
                    if !b.running() {
                        let path = b.launch.clone();
                        self.usage.write().unwrap().record(&path);
                        sys::open(&path);
                        return;
                    }
                }
                sys::toggle_window(w);
            }
            Hit::Tray(id) => {
                self.begin_close();
                self.press_tray(id, false);
            }
            Hit::More | Hit::Net | Hit::Bluetooth | Hit::Battery | Hit::Bell => self.open_flyout(h),
            Hit::Prev => self.media_cmd(Cmd::Prev),
            Hit::Play => self.media_cmd(Cmd::Toggle),
            Hit::Next => self.media_cmd(Cmd::Next),
            Hit::Volume => {
                self.panel.anchor_x = self.bar.item_center_px(Hit::Volume).unwrap_or(self.bar.center_px());
                self.toggle_panel(Mode::Sound);
            }
            Hit::Cpu | Hit::Ram | Hit::Disk => sys::open("taskmgr"),
        }
    }

    fn new_window(&mut self, h: isize) {
        if let Some(b) = self.bar.apps.iter_mut().find(|b| b.hwnd == h) {
            b.hop = Some(Instant::now());
            // A shortcut may only bring the open window forward, so the program itself is started.
            let target = match &b.exe {
                Some(e) if !b.launch.starts_with("shell:") => e.clone(),
                _ => b.launch.clone(),
            };
            if !target.is_empty() {
                sys::open(&target);
            }
        }
    }

    fn app_menu(&mut self, h: isize) {
        let Some(i) = self.bar.apps.iter().position(|b| b.hwnd == h) else { return };
        let b = &self.bar.apps[i];
        let (running, pin, id, launch) = (b.running(), b.pin, b.id.clone(), b.launch.clone());
        let mut items = Vec::new();
        if !running {
            items.push((1, "Open", false));
        } else if !launch.is_empty() {
            items.push((1, "New window", false));
        }
        items.push((0, "", false));
        if i > 0 {
            items.push((4, "Move left", false));
        }
        if i + 1 < self.bar.apps.len() {
            items.push((5, "Move right", false));
        }
        if pin.is_some() {
            items.push((3, "Unpin from bar and Start", false));
        } else if !launch.is_empty() {
            items.push((3, "Pin to bar and Start", false));
        }
        if running {
            items.push((0, "", false));
            items.push((2, "Close window", false));
        }
        match (popup(self.bar.surf.hwnd, &items), pin) {
            (1, _) if running => self.new_window(h),
            (1, _) => self.click(Hit::App(h)),
            (2, _) => sys::close_window(h),
            (3, Some(i)) => self.unpin(i),
            (3, None) => {
                let p = Pin::from_window(&id, &launch, &self.links);
                self.pin(p);
            }
            (n @ (4 | 5), _) => {
                // The row may have changed while the menu was open.
                if let Some(i) = self.bar.apps.iter().position(|b| b.hwnd == h) {
                    let to = if n == 4 { i.saturating_sub(1) } else { (i + 1).min(self.bar.apps.len() - 1) };
                    self.bar.apps.swap(i, to);
                    self.keep_pins();
                }
            }
            _ => {}
        }
    }

    fn bar_menu(&mut self) {
        let search = if self.hotkey.is_empty() { "Search".to_string() } else { format!("Search\t{}", self.hotkey) };
        let auto = sys::autostart();
        let hide = self.hide_taskbar;
        let cmd = popup(self.bar.surf.hwnd, &[
            (1, &search, false),
            (2, "Home panel", false),
            (6, "Settings…", false),
            (0, "", false),
            (3, "Hide Windows taskbar", hide),
            (4, "Start with Windows", auto),
            (0, "", false),
            (5, "Exit Driftbar", false),
        ]);
        match cmd {
            1 => self.open_launcher(false),
            6 => self.toggle_panel(Mode::Settings),
            2 => self.toggle_panel(Mode::Home),
            3 => self.set_hide_taskbar(!hide),
            4 => sys::set_autostart(!auto),
            5 => self.quit = true,
            _ => {}
        }
    }
}

/// A Windows menu at the pointer; returns the number of what was chosen, or 0.
pub fn popup(owner: HWND, items: &[(u32, &str, bool)]) -> u32 {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        for (id, text, checked) in items {
            if *id == 0 {
                let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
            } else {
                let flags = MF_STRING | if *checked { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(m, flags, *id as usize, &HSTRING::from(*text));
            }
        }
        let p = sys::cursor();
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, p.x, p.y, 0, owner, None);
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
        cmd.0 as u32
    }
}

pub fn fmt_left(d: Duration) -> String {
    let t = d.as_secs();
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
    } else {
        format!("{:02}:{:02}", t / 60, t % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_every_screen() {
        // Room, status and clock as on a laptop with a battery.
        let (status, clock) = (218.0, 100.0);
        for (room, apps) in [(1024.0, 3), (1024.0, 20), (1093.0, 12), (1280.0, 8), (1280.0, 30), (1366.0, 6), (1366.0, 14), (1536.0, 10), (1920.0, 24), (3440.0, 24)] {
            let f = fit(room, status, clock, apps);
            let n = apps.min(f.apps) as f32;
            let w = 2.0 * SIDE + 52.0 + GAP + 12.0 + n * SLOT - 2.0 + GAP + f.pill + GAP + status + GAP + clock + if f.media { FOUR + GAP } else { 0.0 } + if f.stats { THREE + GAP } else { 0.0 };
            assert!(w <= room + 0.5, "{w} on {room} with {apps} apps: {f:?}");
        }
        assert_eq!(fit(1920.0, status, clock, 10), Fit { stats: true, media: true, apps: 10, pill: 340.0 });
        assert_eq!(fit(1366.0, status, clock, 6).apps, 6);
        assert!(fit(1280.0, status, clock, 3).stats);
    }
}
