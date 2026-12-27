//! Driftbar: a floating bar for Windows 10.
//!
//! Window procedures only write down what happened (see `push`); the main loop
//! then hands each event to `App`. Nothing re-enters `App` while it is busy, even
//! when a call into Windows sends messages back to our own windows.

#![windows_subsystem = "windows"]

mod anim;
mod bar;
mod bt;
mod content;
#[cfg(feature = "demo")]
mod demo;
mod drag;
mod edit;
mod flyouts;
mod follow;
mod gfx;
mod index;
mod keys;
mod launcher;
mod media;
mod notes;
mod panel;
mod pins;
mod search;
mod settings;
mod status;
mod sys;
mod taskbar;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use gfx::{rgb, Gfx, Surface};

pub const WM_INDEX: u32 = WM_APP + 1;
pub const WM_MEDIA: u32 = WM_APP + 2;
pub const WM_APPBAR: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
pub const TICK: usize = 1;
pub const ANIM: usize = 2;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Win {
    Bar,
    Panel,
}

pub enum Ev {
    Move(Win, i32, i32),
    Leave(Win),
    Down(Win, i32, i32),
    Up(Win, i32, i32),
    Middle(Win, i32, i32),
    Right(Win, i32, i32),
    Wheel(Win, i32, i32, i32),
    Char(u16),
    Key(u32),
    Deactivated,
    Hotkey,
    Timer(usize),
    Changed,
    Index,
    Media,
    Display,
    AppBar,
    TaskbarCreated,
    WinKey,
    Files,
    Status,
    Bluetooth,
    Notes,
}

thread_local! {
    static QUEUE: RefCell<VecDeque<Ev>> = const { RefCell::new(VecDeque::new()) };
}

fn push(e: Ev) {
    QUEUE.with(|q| q.borrow_mut().push_back(e));
}

fn pop() -> Option<Ev> {
    QUEUE.with(|q| q.borrow_mut().pop_front())
}

pub struct Todo {
    pub done: bool,
    pub text: String,
}

pub struct Colors {
    pub panel: D2D1_COLOR_F,
    pub rim: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub dim: D2D1_COLOR_F,
    pub faint: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub amber: D2D1_COLOR_F,
}

impl Colors {
    fn load() -> Colors {
        // The colour Windows uses for title bars and Start, made light enough to read on a dark bar.
        let mut accent = rgb(0x6E9BFF, 1.0);
        let mut argb = 0u32;
        let mut opaque = BOOL(0);
        if unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.is_ok() {
            let c = rgb(argb & 0xFFFFFF, 1.0);
            let l = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
            accent = if l < 0.42 { gfx::mix(c, rgb(0xFFFFFF, 1.0), 0.42 - l + 0.2) } else { c };
        }
        Colors {
            panel: rgb(0x1B1C23, 0.93),
            rim: rgb(0xFFFFFF, 0.13),
            text: rgb(0xF3F3F6, 1.0),
            dim: rgb(0xFFFFFF, 0.62),
            faint: rgb(0xFFFFFF, 0.30),
            accent,
            amber: rgb(0xFFB44A, 1.0),
        }
    }
}

pub struct App {
    pub gfx: Gfx,
    pub c: Colors,
    pub bar: bar::Bar,
    pub panel: panel::Panel,
    pub todos: Vec<Todo>,
    pub timer_end: Option<Instant>,
    pub timer_len: Duration,
    pub times_up: Option<Instant>,
    pub volume_flash: Option<(f32, bool, Instant)>,
    pub note: Option<(String, Instant)>,
    pub links: Vec<search::Link>,
    index: Arc<Mutex<Option<Vec<search::Link>>>>,
    indexed_at: Option<Instant>,
    pub media: media::Link,
    pub m: media::Media,
    pub paused_at: Option<Instant>,
    pub hotkey: String,
    pub hide_taskbar: bool,
    pub settings: settings::Settings,
    pub autostart: bool,
    pub files: Arc<index::Shared>,
    pub usage: Arc<RwLock<index::Usage>>,
    pub finder: launcher::Finder,
    pub pins: Vec<pins::Pin>,
    pub watch: status::Watch,
    pub tray_last: Option<(u64, Instant)>,
    pub bt: bt::Link,
    pub notes: notes::Link,
    pub note_list: notes::State,
    /// Notifications that were on screen in the panel before.
    pub seen: std::collections::HashSet<u32>,
    pub net_history: Vec<(f32, f32)>,
    pub drag: Option<drag::Drag>,
    pub follow: Option<follow::Follow>,
    /// Tray icons that opened a small window when they were clicked.
    pub flyout_icons: std::collections::HashSet<u64>,
    /// The icon that hangs on the pointer while it is dragged.
    pub ghost: Surface,
    appbar: bool,
    pub quit: bool,
    frame_ms: u32,
    last_frame: Instant,
    pub dirty: bool,
    changed: bool,
    pub ticks: u64,
}

unsafe fn make_window(class: PCWSTR, proc_: WNDPROC, ex: WINDOW_EX_STYLE) -> Result<HWND> {
    let inst = GetModuleHandleW(None)?;
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: proc_,
        hInstance: HINSTANCE(inst.0),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    CreateWindowExW(ex, class, w!("Driftbar"), WS_POPUP, 0, 0, 1, 1, None, None, HINSTANCE(inst.0), None)
}


impl App {
    fn new(live: bool) -> Result<App> {
        let gfx = Gfx::new()?;
        let scale = sys::scale();
        let (bar_w, panel_w, ghost_w) = unsafe {
            (
                make_window(w!("DriftbarBar"), Some(bar_proc), WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)?,
                make_window(w!("DriftbarPanel"), Some(panel_proc), WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?,
                make_window(w!("DriftbarDrag"), Some(ghost_proc), WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT)?,
            )
        };
        let bar = bar::Bar::new(Surface::new(&gfx, bar_w, scale)?);
        let panel = panel::Panel::new(Surface::new(&gfx, panel_w, scale)?);
        let ghost = Surface::new(&gfx, ghost_w, scale)?;

        let first_run = live && settings::Settings::first_run();
        let settings = settings::Settings::load();
        let mut hotkey = String::new();
        if live {
            let fallback = keys::Hotkey { mods: keys::MOD_CTRL_ | keys::MOD_ALT_, vk: 0x20 };
            if settings.hotkey.register(bar_w) {
                hotkey = settings.hotkey.name();
            } else if fallback.register(bar_w) {
                hotkey = fallback.name(); // for now; the saved choice is kept for next time
            }
            keys::ENABLED.store(settings.win_key, Ordering::Relaxed);
            keys::install(bar_w);
            unsafe {
                SetTimer(bar_w, TICK, 1000, None);
                // Hear about windows that open, close, hide, minimise or come forward, instead of only polling.
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(win_event), 0, 0, flags);
                SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, None, Some(win_event), 0, 0, flags);
                SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, None, Some(win_event), 0, 0, flags);
                SetWinEventHook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE, None, Some(win_event), 0, 0, flags);
                TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
            }
        }

        let files = index::Shared::new();
        index::start(files.clone(), live);
        if live {
            content::start(files.clone(), settings.read_files);
        } else {
            content::load(&files);
        }
        let usage = Arc::new(RwLock::new(index::Usage::load()));
        let finder = launcher::finder(files.clone(), usage.clone(), sys::key(bar_w));
        let mut app = App {
            gfx,
            c: Colors::load(),
            bar,
            panel,
            todos: load_todos(),
            timer_end: None,
            timer_len: Duration::from_secs(25 * 60),
            times_up: None,
            volume_flash: None,
            note: None,
            links: Vec::new(),
            index: Arc::new(Mutex::new(None)),
            indexed_at: None,
            media: media::start(sys::key(bar_w), WM_MEDIA),
            m: media::Media::default(),
            paused_at: None,
            hotkey,
            hide_taskbar: live && settings.hide_taskbar,
            settings,
            autostart: false,
            files,
            usage,
            finder,
            pins: pins::load(),
            watch: status::start(sys::key(bar_w), live),
            tray_last: None,
            bt: bt::start(sys::key(bar_w), live),
            notes: notes::start(sys::key(bar_w), live),
            note_list: notes::State::default(),
            seen: notes::load_seen(),
            net_history: Vec::new(),
            drag: None,
            follow: None,
            flyout_icons: Default::default(),
            ghost,
            appbar: false,
            quit: false,
            frame_ms: 0,
            last_frame: Instant::now(),
            dirty: true,
            changed: true,
            ticks: 0,
        };
        if live {
            if first_run {
                app.settings.save();
                // In the pill for a while: the one thing to know.
                let say = if app.hotkey.is_empty() { "Welcome to Driftbar".to_string() } else { format!("{} searches everything", app.hotkey) };
                app.note = Some((say, Instant::now() + Duration::from_secs(8)));
            }
            std::thread::spawn(sys::refresh_autostart);
            if app.hide_taskbar {
                app.apply_taskbar();
            }
        }
        app.refresh_apps();
        app.draw_bar();
        if live {
            unsafe {
                let _ = ShowWindow(bar_w, SW_SHOWNOACTIVATE);
            }
            app.kick();
        }
        // The rest can wait until the bar is there; at sign-in some of it is slow to answer.
        app.start_index();
        app.update_stats();
        app.update_volume();
        Ok(app)
    }

    /// Hides Windows' taskbar and keeps back a strip of the screen for the bar.
    fn apply_taskbar(&mut self) {
        let h = self.bar.surf.hwnd;
        if self.hide_taskbar {
            taskbar::hide();
            if !self.appbar {
                taskbar::appbar_add(h, WM_APPBAR);
                self.appbar = true;
            }
            self.bar.at_edge = true;
            self.reserve();
        } else {
            if self.appbar {
                taskbar::appbar_remove(h);
                self.appbar = false;
            }
            self.bar.reserved = 0;
            self.bar.at_edge = false;
            taskbar::restore(true);
        }
        self.dirty = true;
    }

    fn reserve(&mut self) {
        if !self.appbar {
            return;
        }
        let px = ((bar::ISL + bar::BOT + 4.0) * self.bar.surf.scale).round() as i32;
        taskbar::appbar_reserve(self.bar.surf.hwnd, sys::primary_screen(), px);
        self.bar.reserved = px;
    }

    pub fn set_hide_taskbar(&mut self, on: bool) {
        self.hide_taskbar = on;
        self.settings.hide_taskbar = on;
        self.settings.save();
        self.apply_taskbar();
    }

    fn shutdown(&mut self) {
        if self.appbar {
            taskbar::appbar_remove(self.bar.surf.hwnd);
            self.appbar = false;
        }
        if self.hide_taskbar {
            taskbar::restore(false);
        }
    }

    /// `--render <folder>`: paints the bar and the panels into pictures without showing anything.
    fn render(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        self.links = search::scan();
        self.update_stats();
        std::thread::sleep(Duration::from_millis(900));
        self.update_stats();
        self.m = self.media.state.lock().unwrap().clone();
        let settle = |a: &mut App| {
            for _ in 0..200 {
                a.step_bar(0.016);
            }
            a.step_panel(1.0);
        };
        let shot = |a: &mut App, name: &str| -> std::io::Result<()> {
            a.draw_bar();
            a.bar.surf.save_bmp(&dir.join(name))
        };
        self.status_changed();
        self.bt_changed();
        self.notes_changed();
        if self.pins.is_empty() {
            // For the picture only; nothing is saved.
            let some: Vec<pins::Pin> = self.links.iter().step_by(17).take(4).map(|l| pins::Pin::from_link(&l.name, &l.path)).collect();
            self.pins = some;
            self.refresh_apps();
        }
        self.bar_skip_intro();
        settle(self);
        shot(self, "bar.bmp")?;

        let slots: Vec<(f32, f32)> = self.bar_app_centers();
        if slots.len() >= 2 {
            let (a, b) = (slots[0], slots[1]);
            self.bar.mouse = Some(((a.0 + b.0) / 2.0, a.1)); // between two apps
            settle(self);
            shot(self, "bar-hover.bmp")?;
            self.bar.mouse = None;
        }

        self.m = media::Media { present: true, playing: true, title: "Midnight City".into(), artist: "M83".into(), app: "Spotify".into(), can_prev: true, can_next: true, can_toggle: true };
        settle(self);
        for _ in 0..30 {
            self.step_bar(0.016);
        }
        shot(self, "bar-music.bmp")?;

        self.timer_end = Some(Instant::now() + Duration::from_secs(17 * 60 + 42));
        settle(self);
        shot(self, "bar-timer.bmp")?;

        self.panel.anchor_x = self.bar.center_px();
        let modes = [(panel::Mode::Tray, "tray.bmp"), (panel::Mode::Net, "net.bmp"), (panel::Mode::Bluetooth, "bluetooth.bmp"), (panel::Mode::Notes, "notes.bmp"), (panel::Mode::Sound, "sound.bmp"), (panel::Mode::Home, "home.bmp")];
        for (mode, name) in modes {
            self.panel.mode = mode;
            self.panel.opened = Instant::now() - Duration::from_secs(5);
            self.panel.input = if mode == panel::Mode::Home { "Buy milk".into() } else { "".into() };
            self.panel.fly.snap(0.0);
            self.draw_panel(); // finds out how high it has to be
            settle(self);
            self.draw_panel();
            self.panel.surf.save_bmp(&dir.join(name))?;
        }
        self.timer_end = None;

        if self.files.count.load(Ordering::Relaxed) == 0 {
            index::build_now(&self.files);
        }
        let shots: [(bool, &str, &str); 9] = [
            (false, "mouse speed", "find-setting.bmp"),
            (false, "a long search that does not fit in the field at all, so it has to scroll along with the caret", "find-long.bmp"),
            (false, "momentum", "find-inside.bmp"),
            (true, "", "start.bmp"),
            (false, "", "spot.bmp"),
            (false, "no", "find.bmp"),
            (false, "driftbar", "find-files.bmp"),
            (false, "12*(3+4)", "find-calc.bmp"),
            (true, "set", "start-typed.bmp"),
        ];
        for (start, q, name) in shots {
            self.panel.mode = panel::Mode::Launcher;
            self.panel.start = start;
            self.panel.input = q.into();
            self.requery();
            if !q.is_empty() {
                for _ in 0..100 {
                    std::thread::sleep(Duration::from_millis(20));
                    if self.finder_done() {
                        break;
                    }
                }
                self.files_ready();
            }
            if name == "find-files.bmp" && self.panel.results.len() > 1 {
                self.panel.sel = 1; // a file, to show its preview
            }
            if name == "find-inside.bmp" {
                self.panel.sel = self.panel.results.iter().position(|r| r.kind == search::Kind::Text).unwrap_or(0);
            }
            if name == "find-setting.bmp" {
                self.panel.input.select_word(8);
            }
            self.panel_settled();
            settle(self);
            self.draw_panel();
            self.panel.surf.save_bmp(&dir.join(name))?;
        }
        self.panel.mode = panel::Mode::Settings;
        self.panel.input.clear();
        self.panel_settled();
        settle(self);
        self.draw_panel();
        self.panel.surf.save_bmp(&dir.join("settings.bmp"))?;
        self.panel.mode = panel::Mode::Hidden;
        Ok(())
    }

    pub fn start_index(&mut self) {
        let slot = self.index.clone();
        let target = sys::key(self.bar.surf.hwnd);
        self.indexed_at = Some(Instant::now());
        std::thread::spawn(move || {
            let v = search::scan();
            *slot.lock().unwrap() = Some(v);
            unsafe {
                let _ = PostMessageW(sys::hwnd(target), WM_INDEX, WPARAM(0), LPARAM(0));
            }
        });
    }

    pub fn index_stale(&self) -> bool {
        self.indexed_at.map(|t| t.elapsed() > Duration::from_secs(120)).unwrap_or(true)
    }

    fn handle(&mut self, e: Ev) {
        match e {
            Ev::Timer(TICK) => self.tick(),
            Ev::Timer(ANIM) => self.frame(),
            Ev::Timer(follow::FOLLOW) => self.follow_step(),
            Ev::Timer(panel::KEEP) => self.keep_panel(),
            Ev::Timer(_) => {}
            Ev::Changed => self.changed = true,
            Ev::Hotkey => self.open_launcher(false),
            Ev::WinKey => self.open_launcher(true),
            Ev::Files => self.files_ready(),
            Ev::Status => self.status_changed(),
            Ev::Bluetooth => self.bt_changed(),
            Ev::Notes => self.notes_changed(),
            Ev::Index => {
                let got = self.index.lock().unwrap().take();
                if let Some(v) = got {
                    self.links = v;
                    if self.panel.mode == panel::Mode::Launcher && (self.panel.grid || !self.panel.input.is_empty()) {
                        self.requery();
                    }
                }
            }
            Ev::Media => {
                let now = self.media.state.lock().unwrap().clone();
                if self.m.playing && !now.playing {
                    self.paused_at = Some(Instant::now());
                }
                self.m = now;
                self.dirty = true;
            }
            Ev::Display | Ev::AppBar => {
                self.reserve();
                self.dirty = true;
            }
            Ev::TaskbarCreated => {
                // Explorer restarted and made a new taskbar.
                if self.hide_taskbar {
                    self.appbar = false;
                    self.apply_taskbar();
                }
            }
            Ev::Move(Win::Bar, ..)
            | Ev::Leave(Win::Bar)
            | Ev::Down(Win::Bar, ..)
            | Ev::Up(Win::Bar, ..)
            | Ev::Middle(Win::Bar, ..)
            | Ev::Right(Win::Bar, ..)
            | Ev::Wheel(Win::Bar, ..) => self.bar_event(e),
            _ => self.panel_event(e),
        }
    }

    /// Runs once the queue is empty.
    fn settle(&mut self) {
        if self.changed {
            self.changed = false;
            self.check_fullscreen();
            self.refresh_apps();
            if self.hide_taskbar {
                taskbar::ensure_hidden();
            }
            self.dirty = true;
        }
        if self.dirty {
            self.dirty = false;
            self.kick();
        }
    }

    pub fn kick(&mut self) {
        if self.frame_ms != 15 {
            if self.frame_ms == 0 {
                self.last_frame = Instant::now();
            }
            self.set_frame_rate(15);
            self.frame();
        }
    }

    fn set_frame_rate(&mut self, ms: u32) {
        if self.frame_ms == ms {
            return;
        }
        self.frame_ms = ms;
        unsafe {
            if ms == 0 {
                let _ = KillTimer(self.bar.surf.hwnd, ANIM);
            } else {
                SetTimer(self.bar.surf.hwnd, ANIM, ms, None);
            }
        }
    }

    /// The bar makes way for games and full-screen videos, and comes back after them.
    fn check_fullscreen(&mut self) {
        let full = sys::fullscreen_in_front(&self.own_windows());
        if full != self.bar.hidden {
            self.bar.hidden = full;
            unsafe {
                let _ = ShowWindow(self.bar.surf.hwnd, if full { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            self.dirty = true;
        }
    }

    fn frame(&mut self) {
        if self.bar.hidden && !self.panel.visible() {
            self.set_frame_rate(0); // nobody sees it; leave the computer to the game
            return;
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let (busy, wave) = self.step_bar(dt);
        let mut panel_busy = self.step_panel(dt);
        self.draw_bar();
        if self.panel.visible() {
            self.draw_panel();
            panel_busy |= self.panel.unsettled();
        }
        // Full speed while something moves; a calmer pace when only the sound wave does; nothing at rest.
        let ms = if busy || panel_busy { 15 } else if wave && !self.bar.hidden { 33 } else { 0 };
        self.set_frame_rate(ms);
    }

    fn tick(&mut self) {
        self.ticks += 1;
        if let Some(end) = self.timer_end {
            if Instant::now() >= end {
                self.timer_end = None;
                self.times_up = Some(Instant::now());
                sys::beep();
            }
        }
        if self.ticks % 600 == 0 {
            std::thread::spawn(sys::autostart); // it can be switched off in Task Manager, too
        }
        self.check_fullscreen();
        if self.bar.hidden && !self.panel.visible() {
            return;
        }
        if self.ticks % 2 == 0 {
            self.update_stats();
        }
        self.update_volume();
        if self.ticks % 3 == 0 {
            self.changed = true; // catch title changes and anything the hooks missed
        }
        if self.ticks % 5 == 0 && !self.bar.hidden {
            unsafe {
                let _ = SetWindowPos(self.bar.surf.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        self.dirty = true;
    }

    pub fn start_timer(&mut self, minutes: f64) {
        self.timer_len = Duration::from_secs_f64(minutes * 60.0);
        self.timer_end = Some(Instant::now() + self.timer_len);
        self.times_up = None;
        self.dirty = true;
    }

    pub fn stop_timer(&mut self) {
        self.timer_end = None;
        self.times_up = None;
        self.dirty = true;
    }

    pub fn save_todos(&self) {
        let mut s = String::new();
        for t in &self.todos {
            s.push_str(if t.done { "1\t" } else { "0\t" });
            s.push_str(&t.text.replace(['\t', '\n', '\r'], " "));
            s.push('\n');
        }
        let path = sys::data_dir().join("todos.txt");
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn load_todos() -> Vec<Todo> {
    let path = sys::data_dir().join("todos.txt");
    let Ok(s) = std::fs::read_to_string(path) else { return Vec::new() };
    s.lines()
        .filter_map(|l| {
            let (flag, text) = l.split_once('\t')?;
            Some(Todo { done: flag == "1", text: text.to_string() })
        })
        .collect()
}

fn xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn common(win: Win, h: HWND, m: u32, w: WPARAM, l: LPARAM) -> bool {
    let (x, y) = xy(l);
    match m {
        WM_MOUSEMOVE => push(Ev::Move(win, x, y)),
        WM_MOUSELEAVE => push(Ev::Leave(win)),
        WM_LBUTTONDOWN => push(Ev::Down(win, x, y)),
        WM_LBUTTONUP => push(Ev::Up(win, x, y)),
        WM_MBUTTONUP => push(Ev::Middle(win, x, y)),
        WM_RBUTTONUP => push(Ev::Right(win, x, y)),
        WM_MOUSEWHEEL => {
            let d = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
            let (cx, cy) = sys::screen_to_client(h, x, y);
            push(Ev::Wheel(win, d, cx, cy));
        }
        _ => return false,
    }
    true
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if common(Win::Bar, h, m, w, l) {
        return LRESULT(0);
    }
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => push(Ev::Timer(w.0)),
        WM_HOTKEY => push(Ev::Hotkey),
        WM_INDEX => push(Ev::Index),
        WM_MEDIA => push(Ev::Media),
        keys::WM_WINKEY => push(Ev::WinKey),
        launcher::WM_FILES => push(Ev::Files),
        status::WM_STATUS => push(Ev::Status),
        bt::WM_BT => push(Ev::Bluetooth),
        notes::WM_NOTES => push(Ev::Notes),
        WM_APPBAR => {
            if w.0 as u32 == windows::Win32::UI::Shell::ABN_POSCHANGED {
                push(Ev::AppBar);
            }
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => push(Ev::Display),
        WM_ENDSESSION => {
            // Signing out or shutting down: put the taskbar back now, there may be no later.
            if w.0 != 0 {
                taskbar::session_ends();
            }
        }
        _ => {
            if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) {
                push(Ev::TaskbarCreated);
            }
        }
    }
    DefWindowProcW(h, m, w, l)
}

unsafe extern "system" fn ghost_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

unsafe extern "system" fn panel_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if common(Win::Panel, h, m, w, l) {
        return LRESULT(0);
    }
    match m {
        WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT && panel::OVER_TEXT.load(Ordering::Relaxed) => {
            if let Ok(c) = LoadCursorW(None, IDC_IBEAM) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        WM_CHAR => {
            push(Ev::Char(w.0 as u16));
            return LRESULT(0);
        }
        WM_KEYDOWN => push(Ev::Key(w.0 as u32)),
        WM_SYSKEYDOWN => {
            push(Ev::Key(w.0 as u32));
            if keys::RECORDING.load(Ordering::Relaxed) {
                return LRESULT(0);
            }
        }
        WM_SYSCHAR if keys::RECORDING.load(Ordering::Relaxed) => return LRESULT(0),
        WM_ACTIVATE => {
            if (w.0 & 0xFFFF) as u32 == WA_INACTIVE {
                push(Ev::Deactivated);
            }
        }
        WM_CLOSE => {
            push(Ev::Key(VK_ESCAPE.0 as u32));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

unsafe extern "system" fn win_event(_: HWINEVENTHOOK, event: u32, h: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if event >= EVENT_OBJECT_DESTROY && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }
    if event == EVENT_OBJECT_SHOW && taskbar::AWAY.load(Ordering::Relaxed) && matches!(sys::class(h).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        taskbar::hide_if_shown(h); // at once, before anything else
    }
    push(Ev::Changed);
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::write(sys::data_dir().join("crash.txt"), format!("{}", info));
    }));

    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).map(|i| args.get(i + 1).cloned().unwrap_or_default());
    unsafe {
        if args.iter().any(|a| a == "--quit") {
            if let Ok(h) = FindWindowW(w!("DriftbarBar"), PCWSTR::null()) {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if args.iter().any(|a| a == "--restore") {
            taskbar::restore(true);
            return;
        }
        if args.iter().any(|a| a == "--read-files") {
            std::process::exit(content::read_files());
        }
        if let Some(pid) = arg("--guard-launch") {
            taskbar::guard_launch(&pid);
            return;
        }
        if let Some(pid) = arg("--guard") {
            if let Ok(pid) = pid.parse() {
                taskbar::guard(pid);
            }
            return;
        }
        if args.iter().any(|a| a == "--signin") {
            // Started by the task at sign-in. Start again outside it, so that apps opened from
            // Driftbar do not belong to the task.
            taskbar::spawn(&[]);
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        #[cfg(feature = "demo")]
        if let Some(dir) = arg("--demo") {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            demo::prepare(&arg("--screen").unwrap_or_else(|| "3000x1800@2".into()));
            let done = App::new(false).map_err(|e| e.to_string()).and_then(|mut a| demo::run(&mut a, std::path::Path::new(&dir)).map_err(|e| e.to_string()));
            std::process::exit(if done.is_ok() { 0 } else { 1 });
        }
        if let Some(dir) = arg("--render") {
            let dir = if dir.is_empty() { "render".to_string() } else { dir };
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            match App::new(false) {
                Ok(mut app) => {
                    if let Err(e) = app.render(std::path::Path::new(&dir)) {
                        let _ = std::fs::write(sys::data_dir().join("crash.txt"), format!("render: {}", e));
                    }
                }
                Err(e) => {
                    let _ = std::fs::write(sys::data_dir().join("crash.txt"), format!("render could not start: {}", e));
                }
            }
            return;
        }
        // One copy at a time.
        let _mutex = CreateMutexW(None, true, w!("Local\\Driftbar.Single"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        taskbar::spawn_guard();
        if settings::Settings::load().hide_taskbar {
            taskbar::hide_from_the_start();
        }

        let mut app = match App::new(true) {
            Ok(a) => a,
            Err(e) => {
                let _ = std::fs::write(sys::data_dir().join("crash.txt"), format!("could not start: {}", e));
                taskbar::restore(false);
                return;
            }
        };

        let mut msg = MSG::default();
        loop {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            if msg.message == WM_CLOSE && msg.hwnd == app.bar.surf.hwnd {
                break; // --quit
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Some(e) = pop() {
                app.handle(e);
            }
            app.settle();
            if app.quit {
                break;
            }
        }
        app.shutdown();
        let _ = DestroyWindow(app.panel.surf.hwnd);
        let _ = DestroyWindow(app.bar.surf.hwnd);
    }
}
