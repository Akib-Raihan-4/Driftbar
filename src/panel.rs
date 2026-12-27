//! The panel above the bar: the home panel (clock, calendar, focus timer, to-dos),
//! the search, and the sound flyout (what is playing, and a volume slider).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{ease_out_back, ease_out_cubic, Spring, SNAPPY};
use crate::gfx::{fade, rgb, Align, Font, Surface, R};
use crate::bar::Hit;
use crate::edit::Edit;
use crate::flyouts::{self, Fly};
use crate::launcher::{self, Power, Preview};
use crate::media::Cmd;
use crate::search::Res;
use crate::{sys, App, Colors, Ev, Todo, Win};

const M: f32 = 18.0; // room for the shadow around the card
const HOME_W: f32 = 600.0;
const HOME_H: f32 = 392.0;
const SOUND_W: f32 = 330.0;
const TODO_ROWS: usize = 5;
const OPEN: f32 = 0.30;
const CLOSE: f32 = 0.14;
/// The timer that keeps the panel in front of a game that is going away, and for how long.
pub const KEEP: usize = 4;
const HOLD: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Hidden,
    Home,
    Launcher,
    Sound,
    Settings,
    Tray,
    Net,
    Bluetooth,
    Notes,
    Battery,
}

/// The pointer is over a text field, so it should be the text pointer.
pub static OVER_TEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PHit {
    PrevMonth,
    NextMonth,
    Today,
    Timer(u32),
    Stop,
    Check(usize),
    Del(usize),
    Row(usize),
    Mute,
    Slider,
    MPrev,
    MPlay,
    MNext,
    Power(Power),
    Shortcut,
    Switch(u8),
    Rebuild,
    /// Something from beside the clock that is kept behind the arrow.
    Item(Hit),
    Fly(Fly),
}

pub struct Panel {
    pub surf: Surface,
    pub mode: Mode,
    last_mode: Mode,
    pub input: Edit,
    /// Where the text of the field is, and how large.
    pub field: (R, f32),
    text_drag: bool,
    clicks: (Instant, f32, u32),
    high: Option<u16>,
    pub sel: usize,
    pub sel_y: Spring,
    pub sel_x: Spring,
    pub sel_at: Instant,
    pub results: Vec<Res>,
    pub born: Vec<Instant>,
    pub base: Vec<Res>,
    pub found: Vec<Res>,
    pub inside: Vec<crate::content::TextHit>,
    pub cells: Vec<R>,
    pub heads: Vec<(f32, String)>,
    pub content_h: f32,
    pub body_h: Spring,
    pub scroll: Spring,
    pub scroll_to: f32,
    pub top: bool,
    pub grid: bool,
    /// The groups in Start: a heading and where the group ends.
    pub groups: Vec<(&'static str, usize)>,
    pub start: bool,
    pub qid: u64,
    pub preview: Option<Preview>,
    pub confirm: Option<(Power, Instant)>,
    pub recording: bool,
    pub rec_note: Option<(String, Instant, bool)>,
    pub sw: [Spring; 4],
    month: (u16, u16),
    hidden_at: Instant,
    pub items: Vec<(R, PHit)>,
    pub mouse: Option<(f32, f32)>,
    tracking: bool,
    pub opened: Instant,
    pub closing: Option<Instant>,
    todo_scroll: usize,
    drag: bool,
    slider: R,
    knob: Spring,
    vol: Spring,
    pub anchor_x: i32,
    pub prev_fg: isize,
    refocus: bool,
    /// Opened over a game: until then, losing the keyboard is the game going away, not you.
    hold: Option<Instant>,
    /// Alt was down as it opened, being part of the shortcut, and has not been let go since.
    alt: bool,
    /// The height of a panel that changes with what it holds.
    pub fly: Spring,
    pub fly_to: f32,
    bt_sw: Spring,
    bt_to: f32,
}

impl Panel {
    pub fn new(surf: Surface) -> Panel {
        let st = sys::now();
        Panel {
            surf,
            mode: Mode::Hidden,
            last_mode: Mode::Hidden,
            input: Edit::default(),
            field: (R::default(), 14.0),
            text_drag: false,
            clicks: (Instant::now(), 0.0, 0),
            high: None,
            sel: 0,
            sel_y: Spring::new(0.0),
            sel_x: Spring::new(0.0),
            sel_at: Instant::now(),
            results: Vec::new(),
            born: Vec::new(),
            base: Vec::new(),
            found: Vec::new(),
            inside: Vec::new(),
            cells: Vec::new(),
            heads: Vec::new(),
            content_h: 0.0,
            body_h: Spring::new(0.0),
            scroll: Spring::new(0.0),
            scroll_to: 0.0,
            top: false,
            grid: false,
            groups: Vec::new(),
            start: false,
            qid: 0,
            preview: None,
            confirm: None,
            recording: false,
            rec_note: None,
            sw: [Spring::new(0.0); 4],
            month: (st.wYear, st.wMonth),
            hidden_at: Instant::now() - Duration::from_secs(10),
            items: Vec::new(),
            mouse: None,
            tracking: false,
            opened: Instant::now(),
            closing: None,
            todo_scroll: 0,
            drag: false,
            slider: R::default(),
            knob: Spring::new(7.0),
            vol: Spring::new(0.5),
            anchor_x: 0,
            prev_fg: 0,
            refocus: false,
            hold: None,
            alt: false,
            fly: Spring::new(0.0),
            fly_to: 0.0,
            bt_sw: Spring::new(0.0),
            bt_to: 0.0,
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<PHit> {
        self.items.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Where the Bluetooth switch stands on its way to `to`.
    pub fn knob_to(&mut self, to: f32) -> f32 {
        self.bt_to = to;
        self.bt_sw.x.clamp(0.0, 1.0)
    }

    /// Drawing found out that something has yet to move.
    pub fn unsettled(&self) -> bool {
        self.mode.is_flyout() && ((self.fly.x - self.fly_to).abs() > 0.1 || (self.bt_sw.x - self.bt_to).abs() > 0.01 || (self.scroll.x - self.scroll_to).abs() > 0.1)
    }

    pub fn visible(&self) -> bool {
        self.mode != Mode::Hidden
    }
}

fn days_in(y: u16, m: u16) -> u16 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// Day of the week, 0 = Monday.
fn weekday(y: u16, m: u16, d: u16) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = y as i32;
    if m < 3 {
        y -= 1;
    }
    let sun0 = (y + y / 4 - y / 100 + y / 400 + T[m as usize - 1] + d as i32) % 7;
    ((sun0 + 6) % 7) as u32
}

fn is_down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(k.0 as i32) < 0 }
}

fn hovered(mouse: &Option<(f32, f32)>, r: R) -> bool {
    mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false)
}

impl App {
    pub fn toggle_panel(&mut self, mode: Mode) {
        if self.panel.closing.is_some() {
            self.finish_close();
        }
        if self.panel.mode == mode {
            self.begin_close();
            return;
        }
        // The click that closed the panel also lands on the button that opened it.
        if self.panel.mode == Mode::Hidden && self.panel.last_mode == mode && self.panel.hidden_at.elapsed() < flyouts::SAME_CLICK {
            return;
        }
        if self.panel.mode == Mode::Settings {
            self.stop_recording();
        }
        let fg = sys::foreground();
        let over_game = sys::fullscreen_in_front(&self.own_windows());
        let p = &mut self.panel;
        if p.mode == Mode::Hidden && fg != sys::key(p.surf.hwnd) && fg != sys::key(self.bar.surf.hwnd) {
            p.prev_fg = fg;
        }
        p.refocus = false;
        p.mode = mode;
        p.input = Edit::default();
        p.sel = 0;
        p.sel_y.snap(0.0);
        p.sel_x.snap(0.0);
        p.todo_scroll = 0;
        p.results.clear();
        p.born.clear();
        p.found.clear();
        p.inside.clear();
        p.base.clear();
        p.preview = None;
        p.confirm = None;
        p.rec_note = None;
        p.body_h.snap(0.0);
        p.opened = Instant::now();
        p.drag = false;
        p.vol.snap(self.bar.volume);
        let st = sys::now();
        p.month = (st.wYear, st.wMonth);
        let on = [self.settings.win_key, self.settings.hide_taskbar, self.autostart, self.settings.read_files];
        for (s, v) in self.panel.sw.iter_mut().zip(on) {
            s.snap(if v { 1.0 } else { 0.0 });
        }
        if mode == Mode::Settings {
            self.autostart = sys::autostart();
            let a = self.autostart;
            self.panel.sw[2].snap(if a { 1.0 } else { 0.0 });
        }
        if mode == Mode::Launcher {
            if self.index_stale() {
                self.start_index();
            }
            self.requery();
            self.panel.body_h.snap(0.0);
        }
        if mode.is_flyout() {
            let p = &mut self.panel;
            p.fly.snap(0.0);
            p.scroll.snap(0.0);
            p.scroll_to = 0.0;
            p.bt_to = if self.bar.bt.radio == Some(true) { 1.0 } else { 0.0 };
            p.bt_sw.snap(p.bt_to);
        }
        self.flyout_changed();
        self.draw_panel();
        unsafe {
            let h = self.panel.surf.hwnd;
            let _ = ShowWindow(h, SW_SHOW);
        }
        if over_game {
            self.panel.hold = Some(Instant::now() + HOLD);
            self.panel.alt = is_down(VK_MENU);
            unsafe {
                SetTimer(self.bar.surf.hwnd, KEEP, 40, None);
            }
        }
        sys::force_foreground(self.panel.surf.hwnd);
        self.kick();
    }

    /// A mouse button or Alt is down: the window that came forward was chosen.
    fn chose_another(&mut self) -> bool {
        self.panel.alt &= is_down(VK_MENU);
        is_down(VK_LBUTTON) || is_down(VK_RBUTTON) || (is_down(VK_MENU) && !self.panel.alt)
    }

    pub fn own_windows(&self) -> [isize; 2] {
        [sys::key(self.bar.surf.hwnd), sys::key(self.panel.surf.hwnd)]
    }

    /// Many games minimise themselves when another window comes forward, some after changing the
    /// screen back first, and Windows then hands the keyboard to whatever is next. For a short
    /// while after opening over a game, take it back, unless you clicked or switched yourself.
    pub fn keep_panel(&mut self) {
        let over = match self.panel.hold {
            Some(t) => Instant::now() >= t,
            None => true,
        };
        self.panel.alt &= is_down(VK_MENU);
        let shown = self.panel.mode != Mode::Hidden && self.panel.closing.is_none();
        let away = shown && !self.own_windows().contains(&sys::foreground());
        if shown && !over {
            if !away {
                return;
            }
            if !self.chose_another() {
                unsafe {
                    let _ = SetWindowPos(self.panel.surf.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
                sys::force_foreground(self.panel.surf.hwnd);
                self.dirty = true;
                return;
            }
        }
        self.panel.hold = None;
        unsafe {
            let _ = KillTimer(self.bar.surf.hwnd, KEEP);
        }
        if away {
            self.begin_close();
        }
    }

    /// Starts the closing fade; the window goes once it has run.
    pub fn begin_close(&mut self) {
        if self.panel.mode == Mode::Hidden || self.panel.closing.is_some() {
            return;
        }
        self.stop_recording();
        self.drag_end();
        if self.panel.drag || self.panel.text_drag {
            self.panel.drag = false;
            self.panel.text_drag = false;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        OVER_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
        self.panel.closing = Some(Instant::now());
        self.panel.hidden_at = Instant::now();
        self.panel.last_mode = self.panel.mode;
        self.flyout_changed();
        self.kick();
    }

    /// Closes with Esc: the app you were in gets the keyboard back.
    pub fn dismiss(&mut self) {
        self.panel.refocus = true;
        self.begin_close();
    }

    pub fn finish_close(&mut self) {
        unsafe {
            let ours = GetForegroundWindow() == self.panel.surf.hwnd;
            let _ = ShowWindow(self.panel.surf.hwnd, SW_HIDE);
            let prev = sys::hwnd(self.panel.prev_fg);
            if self.panel.refocus && ours && self.panel.prev_fg != 0 && IsWindow(prev).as_bool() && !IsIconic(prev).as_bool() {
                let _ = SetForegroundWindow(prev);
            }
        }
        self.panel.refocus = false;
        self.panel.mode = Mode::Hidden;
        self.panel.closing = None;
        self.panel.mouse = None;
        self.dirty = true;
    }

    /// Steps the panel's springs; true while something still moves.
    pub fn step_panel(&mut self, dt: f32) -> bool {
        let p = &mut self.panel;
        if p.mode == Mode::Hidden {
            return false;
        }
        if let Some(t) = p.closing {
            if t.elapsed().as_secs_f32() >= CLOSE {
                self.finish_close();
                return false;
            }
            return true;
        }
        let mut busy = p.opened.elapsed().as_secs_f32() < OPEN;
        match p.mode {
            Mode::Launcher => return self.step_launcher(dt) || busy,
            Mode::Settings => return self.step_settings(dt) || busy,
            m if m.is_flyout() => {
                busy |= p.fly.step(p.fly_to, dt, SNAPPY, 0.1);
                busy |= p.scroll.step(p.scroll_to, dt, SNAPPY, 0.1);
                busy |= p.bt_sw.step(p.bt_to, dt, SNAPPY, 0.005);
                return busy | self.flyout_busy();
            }
            _ => {}
        }
        let p = &mut self.panel;
        let knob = if p.drag || hovered(&p.mouse, p.slider.grow(6.0)) { 9.5 } else { 7.0 };
        busy |= p.knob.step(knob, dt, SNAPPY, 0.01);
        let target = if self.bar.muted { 0.0 } else { self.bar.volume };
        if p.drag {
            p.vol.snap(target);
        } else {
            busy |= p.vol.step(target, dt, SNAPPY, 0.001);
        }
        busy
    }

    fn add_todo(&mut self) {
        let t = self.panel.input.trim().to_string();
        if t.is_empty() {
            return;
        }
        self.todos.insert(0, Todo { done: false, text: t });
        self.panel.input.clear();
        self.panel.todo_scroll = 0;
        self.save_todos();
    }

    fn type_char(&mut self, c: u16) {
        if !self.has_field() {
            return;
        }
        let launcher = self.panel.mode == Mode::Launcher;
        let p = &mut self.panel;
        match c {
            8 => {
                p.input.backspace(false);
            }
            127 => {
                p.input.backspace(true); // Ctrl+Backspace: the word before
            }
            1 => {
                p.input.select_all();
                return;
            }
            3 | 24 if p.input.selected().is_some() => {
                sys::set_clipboard(p.surf.hwnd, p.input.selected().unwrap_or(""));
                if c == 3 {
                    return;
                }
                p.input.delete_selection();
            }
            26 => p.input.undo(),
            3 if launcher => {
                self.copy_selected();
                return;
            }
            22 => {
                if let Some(s) = sys::get_clipboard(p.surf.hwnd) {
                    p.input.insert(&s.trim_end().replace("\r\n", " ").replace(['\r', '\n', '\t'], " "));
                }
            }
            0xD800..=0xDBFF => p.high = Some(c),
            0xDC00..=0xDFFF => {
                if let Some(h) = p.high.take() {
                    p.input.insert(&String::from_utf16_lossy(&[h, c]));
                }
            }
            c if c >= 32 => {
                if let Some(ch) = char::from_u32(c as u32) {
                    p.input.insert(ch.encode_utf8(&mut [0; 4]));
                }
            }
            _ => return,
        }
        if self.panel.mode == Mode::Launcher {
            self.requery();
        }
    }

    fn has_field(&self) -> bool {
        matches!(self.panel.mode, Mode::Home | Mode::Launcher)
    }

    /// Keys that move the caret or delete forwards. False if the key is not for the text.
    fn edit_key(&mut self, vk: u32) -> bool {
        if !self.has_field() || self.panel.input.is_empty() {
            return false; // in Start the arrows move around the apps until something is typed
        }
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
        let stops: Vec<usize> = self.gfx.stops(&self.panel.input, self.panel.field.1).into_iter().map(|s| s.0).collect();
        let e = &mut self.panel.input;
        match VIRTUAL_KEY(vk as u16) {
            VK_LEFT => e.left(ctrl, shift, &stops),
            VK_RIGHT => e.right(ctrl, shift, &stops),
            VK_HOME => e.go(0, shift),
            VK_END => e.go(usize::MAX, shift),
            VK_DELETE => {
                e.delete(ctrl, &stops);
                if self.panel.mode == Mode::Launcher {
                    self.requery();
                }
            }
            _ => return false,
        }
        true
    }

    /// The place in the text nearest to `x`.
    fn text_at(&mut self, x: f32) -> usize {
        let (r, size) = self.panel.field;
        let x = x - r.x + self.panel.input.scroll;
        let stops = self.gfx.stops(&self.panel.input, size);
        stops.into_iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map(|s| s.0).unwrap_or(0)
    }

    /// A press in the field: once puts the caret there, twice takes the word, three times everything.
    fn text_down(&mut self, x: f32) {
        let soon = self.panel.clicks.0.elapsed() < Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        let n = if soon && (self.panel.clicks.1 - x).abs() < 5.0 { self.panel.clicks.2 % 3 + 1 } else { 1 };
        self.panel.clicks = (Instant::now(), x, n);
        let at = self.text_at(x);
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        match n {
            1 => {
                self.panel.input.go(at, shift);
                self.panel.text_drag = true;
                unsafe {
                    SetCapture(self.panel.surf.hwnd);
                }
            }
            2 => self.panel.input.select_word(at),
            _ => self.panel.input.select_all(),
        }
    }

    fn over_field(&self, (x, y): (f32, f32)) -> bool {
        self.has_field() && self.panel.field.0.grow(8.0).contains(x, y)
    }

    fn slide_volume(&mut self, px: f32) {
        let s = self.panel.slider;
        if s.w <= 0.0 {
            return;
        }
        let v = ((px - s.x) / s.w).clamp(0.0, 1.0);
        if let Some((v, m)) = sys::set_volume(v) {
            self.bar.volume = v;
            self.bar.muted = m;
        }
    }

    pub fn panel_event(&mut self, e: Ev) {
        if self.panel.mode == Mode::Hidden || self.panel.closing.is_some() {
            return;
        }
        let s = self.panel.surf.scale;
        let at = |x: i32, y: i32| (x as f32 / s, y as f32 / s);
        match e {
            Ev::Deactivated => {
                if self.panel.hold.is_some() && !self.chose_another() {
                    self.keep_panel();
                } else if !self.panel.drag {
                    self.begin_close();
                }
            }
            Ev::Char(c) => self.type_char(c),
            Ev::Key(vk) if self.edit_key(vk) => {}
            Ev::Key(vk) => {
                match (self.panel.mode, VIRTUAL_KEY(vk as u16)) {
                    (Mode::Launcher, _) => self.launcher_key(vk),
                    (Mode::Settings, _) => self.settings_key(vk),
                    (_, VK_ESCAPE) => self.dismiss(),
                    (Mode::Home, VK_RETURN) => self.add_todo(),
                    (Mode::Sound, VK_UP | VK_RIGHT) => self.nudge_volume(120),
                    (Mode::Sound, VK_DOWN | VK_LEFT) => self.nudge_volume(-120),
                    (Mode::Sound, VK_SPACE) => self.media_cmd(Cmd::Toggle),
                    _ => {}
                }
            }
            Ev::Move(_, x, y) => {
                if self.drag_move() {
                    self.panel.mouse = None;
                    return;
                }
                let p = at(x, y);
                self.panel.mouse = Some(p);
                OVER_TEXT.store(self.panel.text_drag || self.over_field(p), std::sync::atomic::Ordering::Relaxed);
                if self.panel.text_drag {
                    let to = self.text_at(p.0);
                    self.panel.input.go(to, true);
                } else if self.panel.drag {
                    self.slide_volume(p.0);
                } else if let Some(PHit::Row(i)) = self.panel.hit(p.0, p.1) {
                    self.launcher_hover(i);
                }
                if !self.panel.tracking {
                    self.panel.tracking = true;
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.panel.surf.hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                }
            }
            Ev::Leave(_) => {
                self.panel.mouse = None;
                self.panel.tracking = false;
            }
            Ev::Down(_, x, y) => {
                let (px, py) = at(x, y);
                if let Some(PHit::Item(h)) = self.panel.hit(px, py) {
                    self.drag_ready(h, Win::Panel);
                } else if self.panel.hit(px, py) == Some(PHit::Slider) {
                    self.panel.drag = true;
                    unsafe {
                        SetCapture(self.panel.surf.hwnd);
                    }
                    self.slide_volume(px);
                } else if self.over_field((px, py)) {
                    self.text_down(px);
                }
            }
            Ev::Right(_, x, y) => {
                let (px, py) = at(x, y);
                match self.panel.hit(px, py) {
                    Some(PHit::Row(i)) if self.panel.mode == Mode::Launcher => self.result_menu(i),
                    Some(PHit::Item(Hit::Tray(id))) => self.press_tray(id, true),
                    Some(PHit::Item(h)) => self.item_menu(h),
                    _ => {}
                }
            }
            Ev::Up(_, x, y) => {
                let (px, py) = at(x, y);
                if self.drag_end() {
                    // it was moved, not clicked
                } else if self.panel.drag || self.panel.text_drag {
                    self.panel.drag = false;
                    self.panel.text_drag = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                } else if let Some(h) = self.panel.hit(px, py) {
                    self.panel_click(h);
                }
            }
            Ev::Wheel(_, d, _, _) => match self.panel.mode {
                Mode::Home => {
                    let max = self.todos.len().saturating_sub(TODO_ROWS);
                    if d < 0 {
                        self.panel.todo_scroll = (self.panel.todo_scroll + 1).min(max);
                    } else {
                        self.panel.todo_scroll = self.panel.todo_scroll.saturating_sub(1);
                    }
                }
                Mode::Launcher => self.launcher_wheel(d),
                Mode::Sound => self.nudge_volume(d),
                m if m.is_flyout() => self.flyout_wheel(d),
                _ => {}
            },
            _ => {}
        }
        self.dirty = true;
    }

    fn panel_click(&mut self, h: PHit) {
        match self.panel.mode {
            Mode::Launcher => return self.launcher_click(h),
            Mode::Settings => return self.settings_click(h),
            _ => {}
        }
        let p = &mut self.panel;
        match h {
            PHit::PrevMonth => {
                p.month = if p.month.1 == 1 { (p.month.0 - 1, 12) } else { (p.month.0, p.month.1 - 1) };
            }
            PHit::NextMonth => {
                p.month = if p.month.1 == 12 { (p.month.0 + 1, 1) } else { (p.month.0, p.month.1 + 1) };
            }
            PHit::Today => {
                let st = sys::now();
                p.month = (st.wYear, st.wMonth);
            }
            PHit::Timer(m) => self.start_timer(m as f64),
            PHit::Stop => self.stop_timer(),
            PHit::Check(i) => {
                if let Some(t) = self.todos.get_mut(i) {
                    t.done = !t.done;
                    self.save_todos();
                }
            }
            PHit::Del(i) => {
                if i < self.todos.len() {
                    self.todos.remove(i);
                    let max = self.todos.len().saturating_sub(TODO_ROWS);
                    self.panel.todo_scroll = self.panel.todo_scroll.min(max);
                    self.save_todos();
                }
            }
            PHit::Mute => {
                if let Some((v, m)) = sys::toggle_mute() {
                    self.bar.volume = v;
                    self.bar.muted = m;
                }
            }
            PHit::Slider => {}
            PHit::MPrev => self.media_cmd(Cmd::Prev),
            PHit::MPlay => self.media_cmd(Cmd::Toggle),
            PHit::MNext => self.media_cmd(Cmd::Next),
            PHit::Item(Hit::Tray(id)) => self.press_tray(id, false),
            PHit::Item(h) => self.open_flyout(h),
            PHit::Fly(f) => self.flyout_click(f),
            _ => {}
        }
    }

    pub fn draw_panel(&mut self) {
        let (appear, scale) = match self.panel.closing {
            Some(t) => {
                let k = ease_out_cubic(t.elapsed().as_secs_f32() / CLOSE);
                (1.0 - k, 1.0 - 0.035 * k)
            }
            None => {
                let k = self.panel.opened.elapsed().as_secs_f32() / OPEN;
                (ease_out_cubic(k * 1.6), 0.92 + 0.08 * ease_out_back(k))
            }
        };
        let spot = self.panel.mode == Mode::Launcher && !self.panel.start;
        let rise = if spot { -14.0 } else { 16.0 };
        let anim = (scale, (1.0 - appear) * rise);
        let (w, h) = match self.panel.mode {
            Mode::Home => {
                self.draw_home(anim);
                (HOME_W, HOME_H)
            }
            Mode::Launcher => (launcher::W, self.draw_launcher(anim)),
            Mode::Sound => (SOUND_W, self.draw_sound(anim)),
            Mode::Settings => (crate::settings::W, self.draw_settings(anim)),
            Mode::Tray => (flyouts::TRAY_W, self.draw_tray(anim)),
            Mode::Net => (flyouts::NET_W, self.draw_net(anim)),
            Mode::Bluetooth => (flyouts::BT_W, self.draw_bluetooth(anim)),
            Mode::Notes => (flyouts::NOTES_W, self.draw_notes(anim)),
            Mode::Battery => (flyouts::BATTERY_W, self.draw_battery(anim)),
            Mode::Hidden => return,
        };
        let s = self.panel.surf.scale;
        let pw = ((w + 2.0 * M) * s).ceil() as i32;
        let ph = ((h + 2.0 * M) * s).ceil() as i32;
        let wa = sys::work_area();
        let above_bar = self.bar.islands_top_px() - ph + ((M - 10.0) * s) as i32;
        let screen = sys::primary_screen();
        let (x, y) = match self.panel.mode {
            Mode::Home | Mode::Settings => (self.bar.center_px() - pw / 2, above_bar),
            Mode::Launcher if self.panel.start => (self.bar.center_px() - pw / 2, above_bar),
            Mode::Launcher => (screen.left + ((screen.right - screen.left) - pw) / 2, screen.top + (screen.bottom - screen.top) * 20 / 100),
            Mode::Sound | Mode::Tray | Mode::Net | Mode::Bluetooth | Mode::Notes | Mode::Battery => {
                let x = (self.panel.anchor_x - pw / 2).min(wa.right - pw).max(wa.left); // a game may have left a tiny screen
                (x, above_bar)
            }
            Mode::Hidden => return,
        };
        self.panel.surf.end(x, y, (255.0 * appear.clamp(0.0, 1.0)) as u8);
    }

    /// Starts a frame with the card drawn; everything after it scales and slides with the card.
    pub fn card(&mut self, w: f32, h: f32, (scale, dy): (f32, f32)) -> R {
        let card = R::new(M, M, w, h);
        let c = &self.c;
        let surf = &mut self.panel.surf;
        surf.begin(w + 2.0 * M, h + 2.0 * M);
        surf.transform(scale, card.cx(), card.cy(), 0.0, dy);
        surf.shadow(card, 24.0, 1.7);
        surf.fill_round(card, 24.0, rgb(0x1B1C23, 0.97));
        surf.stroke_round(card.inset(0.5), 23.5, c.rim, 1.0);
        card
    }

    fn draw_home(&mut self, anim: (f32, f32)) {
        let card = self.card(HOME_W, HOME_H, anim);
        let Split { gfx, panel, c, todos, timer_end, timer_len, .. } = self_split(self);
        panel.items.clear();
        let surf = &mut panel.surf;
        let st = sys::now();
        let x0 = card.x + 26.0;
        let y0 = card.y + 22.0;

        // Clock and date.
        surf.text(gfx, &sys::time_text(&st), R::new(x0 - 2.0, y0, 260.0, 54.0), Font::Ui, 44.0, 300, Align::Left, c.text);
        surf.text(gfx, &sys::date_text(&st, "dddd, d MMMM"), R::new(x0, y0 + 54.0, 260.0, 20.0), Font::Ui, 14.0, 400, Align::Left, c.dim);

        // Month.
        let (yy, mm) = panel.month;
        let first = SYSTEMTIME { wYear: yy, wMonth: mm, wDay: 1, ..Default::default() };
        let hy = y0 + 92.0;
        let title_r = R::new(x0, hy, 190.0, 28.0);
        surf.text(gfx, &sys::date_text(&first, "MMMM yyyy"), title_r, Font::Ui, 14.0, 600, Align::Left, c.text);
        panel.items.push((title_r, PHit::Today));
        for (i, (g, hit)) in [('\u{E76B}', PHit::PrevMonth), ('\u{E76C}', PHit::NextMonth)].into_iter().enumerate() {
            let r = R::new(x0 + 196.0 + i as f32 * 32.0, hy, 30.0, 28.0);
            if hovered(&panel.mouse, r) {
                surf.fill_round(r, 9.0, rgb(0xFFFFFF, 0.10));
            }
            surf.glyph(gfx, g, r, 11.0, c.text);
            panel.items.push((r, hit));
        }
        let names = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
        let fw = sys::first_weekday();
        let cw = 260.0 / 7.0;
        for i in 0..7 {
            let n = names[((fw + i) % 7) as usize];
            surf.text(gfx, n, R::new(x0 + i as f32 * cw, hy + 34.0, cw, 18.0), Font::Ui, 11.0, 600, Align::Center, c.dim);
        }
        let offset = (weekday(yy, mm, 1) + 7 - fw) % 7;
        for d in 1..=days_in(yy, mm) {
            let idx = offset + d as u32 - 1;
            let (row, col) = (idx / 7, idx % 7);
            let r = R::new(x0 + col as f32 * cw, hy + 56.0 + row as f32 * 32.0, cw, 32.0);
            let today = yy == st.wYear && mm == st.wMonth && d == st.wDay;
            if today {
                surf.fill_circle(r.cx(), r.cy(), 14.0, c.accent);
            } else if hovered(&panel.mouse, r) {
                surf.fill_circle(r.cx(), r.cy(), 14.0, rgb(0xFFFFFF, 0.08));
            }
            let col_c = if today { rgb(0x111217, 1.0) } else { c.text };
            surf.text(gfx, &d.to_string(), r, Font::Ui, 13.0, if today { 700 } else { 400 }, Align::Center, col_c);
        }

        // Focus timer.
        let x1 = x0 + 260.0 + 34.0;
        let w1 = card.right() - 26.0 - x1;
        surf.text(gfx, "FOCUS", R::new(x1, y0, w1, 16.0), Font::Ui, 11.0, 600, Align::Left, c.dim);
        let (ttext, tcol) = match timer_end {
            Some(end) => (crate::bar::fmt_left(end.saturating_duration_since(Instant::now())), c.amber),
            None => ("Ready".to_string(), c.text),
        };
        surf.text(gfx, &ttext, R::new(x1 - 1.0, y0 + 16.0, w1, 46.0), Font::Ui, 34.0, 300, Align::Left, tcol);
        if let Some(end) = timer_end {
            let left = end.saturating_duration_since(Instant::now()).as_secs_f32();
            let done = 1.0 - left / timer_len.as_secs_f32().max(1.0);
            let br = R::new(x1 + 130.0, y0 + 38.0, w1 - 130.0, 4.0);
            surf.fill_round(br, 2.0, c.faint);
            surf.fill_round(R::new(br.x, br.y, br.w * done.clamp(0.0, 1.0), br.h), 2.0, c.amber);
        }
        let mut cx = x1;
        let chips: [(&str, PHit); 5] = [("5m", PHit::Timer(5)), ("15m", PHit::Timer(15)), ("25m", PHit::Timer(25)), ("50m", PHit::Timer(50)), ("Stop", PHit::Stop)];
        for (label, hit) in chips {
            let tw = gfx.measure(label, Font::Ui, 12.5, 600) + 24.0;
            let r = R::new(cx, y0 + 68.0, tw, 28.0);
            let hov = hovered(&panel.mouse, r);
            surf.fill_round(r, 14.0, if hov { fade(c.accent, 0.35) } else { rgb(0xFFFFFF, 0.09) });
            surf.text(gfx, label, r, Font::Ui, 12.5, 600, Align::Center, c.text);
            panel.items.push((r, hit));
            cx += tw + 6.0;
        }

        // To-dos.
        let ty = y0 + 116.0;
        let open = todos.iter().filter(|t| !t.done).count();
        let head = if open > 0 { format!("TO-DO · {}", open) } else { "TO-DO".to_string() };
        surf.text(gfx, &head, R::new(x1, ty, w1, 16.0), Font::Ui, 11.0, 600, Align::Left, c.dim);
        let field = R::new(x1, ty + 22.0, w1, 38.0);
        surf.fill_round(field, 11.0, rgb(0xFFFFFF, 0.08));
        surf.stroke_round(field.inset(0.5), 10.5, fade(c.accent, 0.45), 1.0);
        let tr = R::new(field.x + 12.0, field.y, field.w - 24.0, field.h);
        panel.field = (tr, 13.5);
        draw_input(surf, gfx, c, &mut panel.input, "Add a to-do and press Enter", tr, 13.5, 11.0);
        let ly = field.bottom() + 8.0;
        if todos.is_empty() {
            surf.text(gfx, "Nothing to do. Nice.", R::new(x1, ly, w1, 30.0), Font::Ui, 13.0, 400, Align::Left, c.faint);
        }
        for (row, (i, t)) in todos.iter().enumerate().skip(panel.todo_scroll).take(TODO_ROWS).enumerate() {
            let r = R::new(x1, ly + row as f32 * 31.0, w1, 31.0);
            let hov = hovered(&panel.mouse, r);
            if hov {
                surf.fill_round(r, 9.0, rgb(0xFFFFFF, 0.05));
            }
            let cr = R::new(r.x + 4.0, r.y + 6.0, 19.0, 19.0);
            if t.done {
                surf.fill_circle(cr.cx(), cr.cy(), 9.5, c.accent);
                surf.glyph(gfx, '\u{E73E}', cr, 10.0, rgb(0x111217, 1.0));
            } else {
                surf.stroke_circle(cr.cx(), cr.cy(), 8.75, if hovered(&panel.mouse, cr.grow(4.0)) { c.accent } else { c.dim }, 1.5);
            }
            panel.items.push((cr.grow(4.0), PHit::Check(i)));
            let txt = R::new(r.x + 32.0, r.y, r.w - 64.0, r.h);
            surf.text(gfx, &t.text, txt, Font::Ui, 13.5, 400, Align::Left, if t.done { c.faint } else { c.text });
            if t.done {
                let tw = gfx.measure(&t.text, Font::Ui, 13.5, 400).min(txt.w);
                surf.line(txt.x, txt.cy() + 1.0, txt.x + tw, txt.cy() + 1.0, c.faint, 1.0);
            }
            if hov {
                let dr = R::new(r.right() - 28.0, r.y + 4.0, 24.0, 23.0);
                let dh = hovered(&panel.mouse, dr);
                if dh {
                    surf.fill_round(dr, 8.0, rgb(0xFFFFFF, 0.12));
                }
                surf.glyph(gfx, '\u{E711}', dr, 10.0, if dh { c.text } else { c.dim });
                panel.items.push((dr, PHit::Del(i)));
            }
        }
        if todos.len() > TODO_ROWS {
            let more = format!("{}–{} of {} · scroll for more", panel.todo_scroll + 1, (panel.todo_scroll + TODO_ROWS).min(todos.len()), todos.len());
            surf.text(gfx, &more, R::new(x1, ly + TODO_ROWS as f32 * 31.0 + 2.0, w1, 16.0), Font::Ui, 10.5, 400, Align::Left, c.faint);
        }
    }

    fn draw_sound(&mut self, anim: (f32, f32)) -> f32 {
        let m = self.m.clone();
        let h = if m.present { 196.0 } else { 98.0 };
        let card = self.card(SOUND_W, h, anim);
        let (volume, muted) = (self.bar.volume, self.bar.muted);
        let Split { gfx, panel, c, .. } = self_split(self);
        panel.items.clear();
        let surf = &mut panel.surf;
        let x0 = card.x + 20.0;
        let w = card.w - 40.0;
        let y0 = card.y + 18.0;

        if m.present {
            let app = if m.app.is_empty() { "NOW PLAYING".to_string() } else { m.app.to_uppercase() };
            surf.text(gfx, &app, R::new(x0, y0, w, 14.0), Font::Ui, 10.5, 600, Align::Left, c.dim);
            let title = if m.title.is_empty() { "Nothing playing".to_string() } else { m.title.clone() };
            surf.text(gfx, &title, R::new(x0, y0 + 16.0, w, 24.0), Font::Ui, 16.0, 600, Align::Left, c.text);
            surf.text(gfx, &m.artist, R::new(x0, y0 + 40.0, w, 18.0), Font::Ui, 12.0, 400, Align::Left, c.dim);
            let row_y = y0 + 66.0;
            let bw = 46.0;
            let start = card.cx() - bw * 1.5 - 8.0;
            let buttons = [
                ('\u{E892}', PHit::MPrev, m.can_prev, 13.0),
                (if m.playing { '\u{E769}' } else { '\u{E768}' }, PHit::MPlay, m.can_toggle, 16.0),
                ('\u{E893}', PHit::MNext, m.can_next, 13.0),
            ];
            for (i, (g, hit, enabled, size)) in buttons.into_iter().enumerate() {
                let r = R::new(start + i as f32 * (bw + 8.0), row_y, bw, 40.0);
                let main = hit == PHit::MPlay;
                if main {
                    surf.fill_circle(r.cx(), r.cy(), 20.0, if hovered(&panel.mouse, r) { fade(c.accent, 0.9) } else { fade(c.accent, 0.75) });
                } else if hovered(&panel.mouse, r) && enabled {
                    surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.10));
                }
                let col = if main { rgb(0x111217, 1.0) } else if enabled { c.text } else { c.faint };
                surf.glyph(gfx, g, r, size, col);
                if enabled {
                    panel.items.push((r, hit));
                }
            }
            surf.line(card.x + 18.0, y0 + 120.0, card.right() - 18.0, y0 + 120.0, rgb(0xFFFFFF, 0.08), 1.0);
        }

        // Volume: speaker (mute), slider, percentage.
        let vy = card.bottom() - 18.0 - 40.0;
        let mr = R::new(x0 - 6.0, vy, 40.0, 40.0);
        if hovered(&panel.mouse, mr) {
            surf.fill_round(mr, 12.0, rgb(0xFFFFFF, 0.10));
        }
        surf.glyph(gfx, crate::bar::volume_glyph(volume, muted), mr, 16.0, if muted { c.amber } else { c.text });
        panel.items.push((mr, PHit::Mute));
        let track = R::new(x0 + 46.0, vy + 18.0, w - 46.0 - 58.0, 4.0);
        panel.slider = track;
        let v = panel.vol.x.clamp(0.0, 1.0);
        surf.fill_round(track, 2.0, rgb(0xFFFFFF, 0.14));
        surf.fill_round(R::new(track.x, track.y, (track.w * v).max(4.0), track.h), 2.0, if muted { c.faint } else { c.accent });
        let kx = track.x + track.w * v;
        let kr = panel.knob.x;
        surf.fill_circle(kx, track.cy() + 1.0, kr + 1.5, rgb(0, 0.25));
        surf.fill_circle(kx, track.cy(), kr, rgb(0xF5F5F8, 1.0));
        panel.items.push((R::new(track.x - 10.0, vy, track.w + 20.0, 40.0), PHit::Slider));
        let pct = if muted { "Muted".to_string() } else { format!("{}%", (volume * 100.0).round()) };
        surf.text(gfx, &pct, R::new(card.right() - 20.0 - 52.0, vy, 52.0, 40.0), Font::Ui, 13.0, 600, Align::Right, if muted { c.amber } else { c.text });
        h
    }
}

/// Typed text (or a hint while empty) with its caret and selection. Text longer than
/// the field scrolls so the caret stays in view.
pub fn draw_input(surf: &Surface, gfx: &mut crate::gfx::Gfx, c: &Colors, e: &mut Edit, hint: &str, r: R, size: f32, inset: f32) {
    if e.is_empty() {
        e.scroll = 0.0;
        surf.text(gfx, hint, r, Font::Ui, size, 400, Align::Left, c.faint);
        surf.line(r.x, r.y + inset, r.x, r.bottom() - inset, c.accent, 1.6);
        return;
    }
    let stops = gfx.stops(e, size);
    let x_of = |at: usize| stops.iter().find(|s| s.0 >= at).or(stops.last()).map(|s| s.1).unwrap_or(0.0);
    let (total, caret) = (stops.last().map(|s| s.1).unwrap_or(0.0), x_of(e.caret()));
    let room = r.w - 4.0;
    e.scroll = e.scroll.clamp(caret - room, caret).min(total - room).max(0.0);
    let x0 = r.x - e.scroll;
    surf.clip(R::new(r.x - 2.0, r.y, r.w + 2.0, r.h));
    let (a, b) = e.range();
    if a < b {
        surf.fill_round(R::new(x0 + x_of(a), r.y + inset - 1.0, x_of(b) - x_of(a), r.h - 2.0 * inset + 2.0), 3.0, fade(c.accent, 0.42));
    }
    surf.text(gfx, e, R::new(x0, r.y, total + 20.0, r.h), Font::Ui, size, 400, Align::Left, c.text);
    surf.line(x0 + caret + 1.0, r.y + inset, x0 + caret + 1.0, r.bottom() - inset, c.accent, 1.6);
    surf.unclip();
}
/// Borrows the parts of `App` the panel drawing needs, separately.
struct Split<'a> {
    gfx: &'a mut crate::gfx::Gfx,
    panel: &'a mut Panel,
    c: &'a Colors,
    todos: &'a Vec<Todo>,
    timer_end: Option<Instant>,
    timer_len: Duration,
}

fn self_split(a: &mut App) -> Split<'_> {
    Split { gfx: &mut a.gfx, panel: &mut a.panel, c: &a.c, todos: &a.todos, timer_end: a.timer_end, timer_len: a.timer_len }
}
