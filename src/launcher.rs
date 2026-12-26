//! Start and search.
//!
//! The Windows key, or the button at the left of the bar, opens Start above the
//! bar: the apps you use most, every app, and the power buttons. The shortcut
//! (Alt+Space unless you change it) opens the search on its own, near the top
//! of the screen. Typing in either searches apps, open windows, settings, every
//! file and folder in the index, sums and the web; a preview on the right shows
//! the chosen result.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{ease_out_back, ease_out_cubic, SNAPPY};
use crate::content::{self, TextHit};
use crate::gfx::{fade, rgb, Align, Font, R};
use crate::index::{FileHit, Shared, Usage};
use crate::panel::{Mode, PHit};
use crate::search::{self, Act, Icon, Kind, Res};
use crate::{sys, App};

pub const W: f32 = 720.0;
pub const WM_FILES: u32 = WM_APP + 5;
pub const FIELD_H: f32 = 60.0;
const ROW_H: f32 = 44.0;
const HEAD_H: f32 = 28.0;
const LIST_VIEW: f32 = 440.0;
const LIST_MIN: f32 = 300.0;
const LIST_W: f32 = 372.0;
const COLS: usize = 7;
const CELL_W: f32 = (W - 40.0) / COLS as f32;
const CELL_H: f32 = 94.0;
const GRID_VIEW: f32 = 380.0;
const POWER_H: f32 = 62.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Power {
    Settings,
    Lock,
    SignOut,
    Sleep,
    Restart,
    ShutDown,
}

impl Power {
    fn glyph(self) -> char {
        match self {
            Power::Settings => '\u{E713}',
            Power::Lock => '\u{E72E}',
            Power::SignOut => '\u{E748}',
            Power::Sleep => '\u{E708}',
            Power::Restart => '\u{E72C}',
            Power::ShutDown => '\u{E7E8}',
        }
    }

    fn label(self) -> &'static str {
        match self {
            Power::Settings => "Driftbar settings",
            Power::Lock => "Lock",
            Power::SignOut => "Sign out",
            Power::Sleep => "Sleep",
            Power::Restart => "Restart",
            Power::ShutDown => "Shut down",
        }
    }

    fn needs_confirm(self) -> bool {
        matches!(self, Power::SignOut | Power::Restart | Power::ShutDown)
    }
}

/// Searches the file index on its own thread, always for the newest query only.
pub struct Finder {
    tx: mpsc::Sender<(u64, String)>,
    out: Arc<Mutex<Option<(u64, Vec<FileHit>)>>>,
    text: Arc<Mutex<Option<(u64, Vec<TextHit>)>>>,
    newest: Arc<AtomicU64>,
}

pub fn finder(shared: Arc<Shared>, usage: Arc<RwLock<Usage>>, notify: isize) -> Finder {
    let (tx, rx) = mpsc::channel::<(u64, String)>();
    let out = Arc::new(Mutex::new(None));
    let text = Arc::new(Mutex::new(None));
    let newest = Arc::new(AtomicU64::new(0));
    let (o, tx_out, new) = (out.clone(), text.clone(), newest.clone());
    std::thread::spawn(move || {
        while let Ok(mut job) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                job = newer;
            }
            let hits = {
                let u = usage.read().unwrap();
                shared.search(&job.1, &u, 16)
            };
            *o.lock().unwrap() = Some((job.0, hits));
            let tell = || unsafe {
                let _ = PostMessageW(sys::hwnd(notify), WM_FILES, WPARAM(0), LPARAM(0));
            };
            tell();
            // Names first, they are instant; then what is inside the files, unless more was typed.
            let stale = || new.load(Ordering::Relaxed) != job.0;
            let hits = content::search(&shared, &job.1, |p| usage.read().unwrap().boost(p), stale);
            if !stale() {
                *tx_out.lock().unwrap() = Some((job.0, hits));
                tell();
            }
        }
    });
    Finder { tx, out, text, newest }
}

impl Finder {
    fn ask(&self, id: u64, q: &str) {
        self.newest.store(id, Ordering::Relaxed);
        let _ = self.tx.send((id, q.to_string()));
    }
}

/// "Documents › Projects", or "D: › Games" outside your user folder.
fn place(path: &str) -> String {
    let parent = Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default();
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let inside = match (parent.get(..home.len()), parent.get(home.len()..)) {
        (Some(a), Some(b)) if !home.is_empty() && a.to_lowercase() == home.to_lowercase() && (b.is_empty() || b.starts_with('\\')) => Some(b.trim_start_matches('\\').to_string()),
        _ => None,
    };
    let rest = match inside {
        Some(r) if r.is_empty() => return "Your folder".into(),
        Some(r) => r,
        None => parent,
    };
    rest.split('\\').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" › ")
}

fn file_res(h: FileHit) -> Option<Res> {
    let low = h.name.to_lowercase();
    if !h.is_dir && (low.ends_with(".lnk") || low.ends_with(".url")) {
        return None; // shortcuts are already there as apps
    }
    Some(Res {
        sub: place(&h.path),
        title: h.name,
        icon: Icon::File(h.path.clone()),
        act: Act::Open(h.path.clone()),
        score: h.score,
        kind: if h.is_dir { Kind::Folder } else { Kind::File },
        path: Some(h.path),
    })
}

fn text_res(h: &TextHit) -> Res {
    Res {
        title: Path::new(&h.path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        sub: h.line.text.clone(),
        icon: Icon::File(h.path.clone()),
        act: Act::Open(h.path.clone()),
        score: h.score,
        kind: Kind::Text,
        path: Some(h.path.clone()),
    }
}

fn app_res(l: &search::Link) -> Res {
    Res { title: l.name.clone(), sub: "Application".into(), icon: Icon::File(l.path.clone()), act: Act::Open(l.path.clone()), score: 0, kind: Kind::App, path: Some(l.path.clone()) }
}

fn thumbable(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "tif" | "tiff" | "ico" | "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "pdf" | "psd"
    )
}

fn size_text(n: u64) -> String {
    match n {
        0..=1023 => format!("{} bytes", n),
        1024..=1_048_575 => format!("{:.0} KB", n as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.2} GB", n as f64 / 1_073_741_824.0),
    }
}

/// What the preview says about a file or folder; worked out once per selection.
pub struct Preview {
    pub key: String,
    kind: String,
    facts: Vec<(&'static str, String)>,
}

fn preview_for(r: &Res) -> Preview {
    let key = r.key();
    let mut facts = Vec::new();
    let kind = match (r.kind, &r.path) {
        (Kind::File | Kind::Folder | Kind::Text, Some(p)) => {
            use std::os::windows::fs::MetadataExt;
            let is_dir = r.kind == Kind::Folder;
            if let Ok(m) = std::fs::metadata(p) {
                if is_dir {
                    let n = std::fs::read_dir(p).map(|d| d.take(10_000).count()).unwrap_or(0);
                    facts.push(("Contains", if n >= 10_000 { "10,000+ items".into() } else if n == 1 { "1 item".into() } else { format!("{} items", n) }));
                } else {
                    facts.push(("Size", size_text(m.len())));
                }
                facts.push(("Modified", sys::file_time_text(m.last_write_time())));
                facts.push(("Created", sys::file_time_text(m.creation_time())));
            }
            facts.push(("Where", Path::new(p).parent().map(|x| x.display().to_string()).unwrap_or_default()));
            let t = sys::type_name(p, is_dir);
            if t.is_empty() {
                if is_dir { "Folder".into() } else { "File".into() }
            } else {
                t
            }
        }
        (Kind::App, Some(p)) => {
            facts.push(("Shortcut", Path::new(p).file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default()));
            "Application".into()
        }
        (Kind::Window, _) => "Open window".into(),
        (Kind::Setting, _) => "Windows setting".into(),
        (Kind::Calc, _) => "Calculator".into(),
        (Kind::Timer, _) => "Focus timer".into(),
        (Kind::Web, _) => "Web search".into(),
        _ => String::new(),
    };
    Preview { key, kind, facts }
}

impl App {
    /// For `--render`: whether the file search has answered.
    pub fn finder_done(&self) -> bool {
        self.finder.text.lock().unwrap().is_some()
    }

    /// For `--render`: as if the panel had been open for a while.
    pub fn panel_settled(&mut self) {
        let past = Instant::now() - Duration::from_secs(5);
        let p = &mut self.panel;
        p.opened = past;
        p.sel_at = past;
        for b in &mut p.born {
            *b = past;
        }
        self.ensure_visible(false);
    }

    /// Opens Start (`start`) or the search on its own, or closes it if it is what is open.
    pub fn open_launcher(&mut self, start: bool) {
        self.files.text.touch(); // catch files edited in place since the last look
        let p = &self.panel;
        if p.mode == Mode::Launcher && p.closing.is_none() {
            if p.start == start {
                self.dismiss();
            } else {
                self.panel.start = start;
                self.panel.opened = Instant::now();
                self.requery();
            }
            return;
        }
        self.panel.start = start;
        self.toggle_panel(Mode::Launcher);
    }

    pub fn requery(&mut self) {
        self.panel.qid += 1;
        let q = self.panel.input.trim().to_string();
        if q.is_empty() {
            self.panel.base.clear();
            self.panel.found.clear();
            self.panel.inside.clear();
            self.finder.newest.store(self.panel.qid, Ordering::Relaxed);
            if self.panel.start {
                let usage = self.usage.read().unwrap();
                let mut freq: Vec<Res> = Vec::new();
                for k in usage.top() {
                    if let Some(l) = self.links.iter().find(|l| l.path.to_lowercase() == k) {
                        if self.pin_at(&l.path).is_none() {
                            freq.push(app_res(l));
                        }
                    }
                    if freq.len() == COLS {
                        break;
                    }
                }
                drop(usage);
                let mut all: Vec<Res> = self
                    .pins
                    .iter()
                    .map(|p| Res { title: p.name.clone(), sub: String::new(), icon: Icon::File(p.path.clone()), act: Act::Open(p.path.clone()), score: 0, kind: Kind::App, path: Some(p.path.clone()) })
                    .collect();
                let (pinned, frequent) = (all.len(), freq.len());
                all.append(&mut freq);
                all.extend(self.links.iter().map(app_res));
                self.panel.groups = vec![("Pinned", pinned), ("Frequent", pinned + frequent), ("All apps", all.len())];
                self.panel.grid = true;
                self.set_results(all, false);
            } else {
                self.panel.grid = false;
                self.set_results(Vec::new(), false);
            }
        } else {
            let wins: Vec<(isize, String, Option<String>)> = self.bar.apps.iter().filter(|b| b.running()).map(|b| (b.hwnd, b.title.clone(), b.exe.clone())).collect();
            let base = {
                let usage = self.usage.read().unwrap();
                search::query(&q, &self.links, &wins, &usage)
            };
            self.panel.base = base;
            // Keep the files found a moment ago that still match, until the new list comes.
            let words: Vec<String> = crate::index::fold(&q).split_whitespace().map(|s| s.to_string()).collect();
            self.panel.found.retain(|r| crate::index::match_name(&crate::index::fold(&r.title), r.kind == Kind::Folder, &words).is_some());
            self.panel.inside.retain(|h| h.still_matches(&words));
            self.finder.ask(self.panel.qid, &q);
            self.panel.grid = false;
            self.merge(true);
        }
    }

    /// The file search finished.
    pub fn files_ready(&mut self) {
        let names = self.finder.out.lock().unwrap().take();
        let inside = self.finder.text.lock().unwrap().take();
        if self.panel.mode != Mode::Launcher || self.panel.input.trim().is_empty() {
            return;
        }
        let now = self.panel.qid;
        let mut any = false;
        if let Some((_, hits)) = names.filter(|n| n.0 == now) {
            self.panel.found = hits.into_iter().filter_map(file_res).collect();
            any = true;
        }
        if let Some((_, hits)) = inside.filter(|n| n.0 == now) {
            self.panel.inside = hits;
            any = true;
        }
        if any {
            self.merge(false);
            self.dirty = true;
        }
    }

    fn merge(&mut self, new_query: bool) {
        let p = &self.panel;
        let mut all: Vec<Res> = p.base.iter().chain(p.found.iter().filter(|f| p.inside.is_empty() || f.score >= 30)).cloned().collect(); // no guesses at names when the words are really in a file
        all.extend(p.inside.iter().filter(|h| !p.found.iter().any(|f| f.path.as_deref() == Some(h.path.as_str()))).map(text_res));
        let (v, top) = search::arrange(all);
        // When only more files arrive, keep the same result chosen.
        let keep = if new_query || self.panel.sel == 0 { None } else { self.panel.results.get(self.panel.sel).map(|r| r.key()) };
        self.set_results(v, top);
        if let Some(k) = keep {
            if let Some(i) = self.panel.results.iter().position(|r| r.key() == k) {
                self.panel.sel = i;
            }
        }
        self.ensure_visible(true);
    }

    fn set_results(&mut self, v: Vec<Res>, top: bool) {
        let now = Instant::now();
        let p = &mut self.panel;
        // Rows already on screen stay; new ones fade in one after another.
        let mut born = Vec::with_capacity(v.len());
        let mut fresh = 0u64;
        for r in &v {
            let k = r.key();
            match p.results.iter().position(|o| o.key() == k) {
                Some(i) if !p.grid => born.push(p.born[i]),
                _ => {
                    born.push(now + Duration::from_millis(14 * fresh.min(24)));
                    fresh += 1;
                }
            }
        }
        p.results = v;
        p.born = born;
        p.top = top;
        p.sel = 0;
        p.sel_at = now;
        self.relayout();
        let p = &mut self.panel;
        if let Some(c) = p.cells.first() {
            p.sel_y.snap(c.y);
            p.sel_x.snap(c.x);
        }
        p.scroll_to = 0.0;
        p.scroll.snap(0.0);
    }

    /// Where every row (or grid cell) and group heading sits, from the top of the list.
    fn relayout(&mut self) {
        let p = &mut self.panel;
        p.cells.clear();
        p.heads.clear();
        let mut y = 0.0;
        if p.grid {
            let add_section =|p: &mut crate::panel::Panel, label: &str, from: usize, to: usize, y: &mut f32| {
                if from >= to {
                    return;
                }
                p.heads.push((*y, label.to_string()));
                *y += HEAD_H;
                for k in 0..(to - from) {
                    let (row, col) = (k / COLS, k % COLS);
                    p.cells.push(R::new(col as f32 * CELL_W, *y + row as f32 * CELL_H, CELL_W, CELL_H));
                }
                *y += ((to - from + COLS - 1) / COLS) as f32 * CELL_H + 6.0;
            };
            let mut from = 0;
            for (label, to) in p.groups.clone() {
                let to = to.min(p.results.len());
                add_section(p, label, from, to, &mut y);
                from = to;
            }
        } else {
            for i in 0..p.results.len() {
                if let Some(h) = head_for(p, i) {
                    if i > 0 {
                        y += 4.0;
                    }
                    p.heads.push((y, h.to_string()));
                    y += HEAD_H;
                }
                p.cells.push(R::new(0.0, y, LIST_W, ROW_H));
                y += ROW_H;
            }
        }
        p.content_h = y + 4.0;
    }

    fn view_h(&self) -> f32 {
        let p = &self.panel;
        // On a small screen the list ends before the panel would run off it.
        let room = sys::room().1;
        let most = if p.start { room - 250.0 } else { room * 0.8 - 110.0 }.max(180.0);
        if p.results.is_empty() {
            0.0
        } else if p.grid {
            p.content_h.min(GRID_VIEW).min(most)
        } else {
            p.content_h.clamp(LIST_MIN, LIST_VIEW).min(most)
        }
    }

    fn power_shown(&self) -> bool {
        self.panel.start && self.panel.input.is_empty()
    }

    /// The height of everything under the search field.
    pub fn launcher_body(&self) -> f32 {
        let v = self.view_h();
        let mut h = if v > 0.0 { v + 14.0 } else { 0.0 };
        if self.power_shown() {
            h += POWER_H + if v > 0.0 { 0.0 } else { 6.0 };
        }
        h
    }

    fn ensure_visible(&mut self, snap: bool) {
        let view = self.view_h();
        let p = &mut self.panel;
        let Some(c) = p.cells.get(p.sel).copied() else { return };
        let head_above = p.heads.iter().any(|(y, _)| (c.y - HEAD_H - *y).abs() < 0.5);
        let top = if head_above { c.y - HEAD_H } else { c.y };
        if top < p.scroll_to {
            p.scroll_to = top;
        } else if c.bottom() > p.scroll_to + view {
            p.scroll_to = c.bottom() - view + 4.0;
        }
        p.scroll_to = p.scroll_to.clamp(0.0, (p.content_h - view).max(0.0));
        if snap && p.sel == 0 {
            p.scroll.snap(p.scroll_to);
        }
    }

    fn select(&mut self, i: usize) {
        if i < self.panel.results.len() && i != self.panel.sel {
            self.panel.sel = i;
            self.panel.sel_at = Instant::now();
        }
    }

    pub fn step_launcher(&mut self, dt: f32) -> bool {
        let target = self.launcher_body();
        let p = &mut self.panel;
        let mut busy = p.body_h.step(target, dt, SNAPPY, 0.1);
        busy |= p.scroll.step(p.scroll_to, dt, SNAPPY, 0.1);
        if let Some(c) = p.cells.get(p.sel) {
            busy |= p.sel_y.step(c.y, dt, SNAPPY, 0.05);
            busy |= p.sel_x.step(c.x, dt, SNAPPY, 0.05);
        }
        let now = Instant::now();
        busy |= p.born.iter().take(30).any(|b| now < *b + Duration::from_millis(260));
        busy |= p.sel_at.elapsed() < Duration::from_millis(400);
        busy |= p.opened.elapsed() < Duration::from_millis(700);
        busy
    }

    fn launch(&mut self, i: usize) {
        let Some(r) = self.panel.results.get(i).cloned() else { return };
        if let Some(path) = &r.path {
            self.usage.write().unwrap().record(path);
        }
        self.begin_close();
        match r.act {
            Act::Open(t) => sys::open(&t),
            Act::Window(h) => sys::focus_window(h),
            Act::Timer(m) => self.start_timer(m),
            Act::Copy(s) => {
                sys::set_clipboard(self.bar.surf.hwnd, &s);
                self.note = Some((format!("Copied {}", s), Instant::now()));
            }
        }
    }

    fn reveal(&mut self, i: usize) {
        let Some(r) = self.panel.results.get(i) else { return };
        if let (Some(path), Kind::File | Kind::Folder | Kind::Text | Kind::App) = (r.path.clone(), r.kind) {
            if path.starts_with("shell:") {
                return; // a Store app has no folder to show
            }
            self.usage.write().unwrap().record(&path);
            self.begin_close();
            sys::reveal(&path);
        }
    }

    pub fn copy_selected(&mut self) {
        let Some(r) = self.panel.results.get(self.panel.sel) else { return };
        let (text, what) = match (&r.path, &r.act) {
            (Some(p), _) if matches!(r.kind, Kind::File | Kind::Folder | Kind::Text) => (p.clone(), "path"),
            (_, Act::Copy(s)) => (s.clone(), "answer"),
            _ => (r.title.clone(), "name"),
        };
        sys::set_clipboard(self.bar.surf.hwnd, &text);
        self.note = Some((format!("Copied {}", what), Instant::now()));
        self.begin_close();
    }

    fn power(&mut self, p: Power) {
        if p.needs_confirm() {
            let again = matches!(self.panel.confirm, Some((q, t)) if q == p && t.elapsed() < Duration::from_secs(4));
            if !again {
                self.panel.confirm = Some((p, Instant::now()));
                return;
            }
        }
        self.panel.confirm = None;
        match p {
            Power::Settings => {
                self.begin_close();
                self.finish_close();
                self.toggle_panel(Mode::Settings);
            }
            Power::Lock => {
                self.begin_close();
                sys::lock();
            }
            Power::Sleep => {
                self.begin_close();
                sys::sleep();
            }
            Power::SignOut => sys::shutdown("/l"),
            Power::Restart => sys::shutdown("/r"),
            Power::ShutDown => sys::shutdown("/s"),
        }
    }

    pub fn launcher_click(&mut self, h: PHit) {
        match h {
            PHit::Row(i) => self.launch(i),
            PHit::Power(p) => self.power(p),
            _ => {}
        }
    }

    /// Right-click on a result, or on an app in Start.
    pub fn result_menu(&mut self, i: usize) {
        let Some(r) = self.panel.results.get(i).cloned() else { return };
        self.select(i);
        let file = matches!(r.kind, Kind::File | Kind::Folder | Kind::Text);
        let store = r.path.as_deref().map(|p| p.starts_with("shell:")).unwrap_or(true);
        let mut items = vec![(1, "Open", false)];
        if (file || r.kind == Kind::App) && !store {
            items.push((2, "Show in folder", false));
        }
        if file {
            items.push((3, "Copy path", false));
        }
        if let (Kind::App, Some(p)) = (r.kind, &r.path) {
            items.push((0, "", false));
            items.push((4, if self.pin_at(p).is_some() { "Unpin from bar and Start" } else { "Pin to bar and Start" }, false));
        }
        match crate::bar::popup(self.panel.surf.hwnd, &items) {
            1 => self.launch(i),
            2 => self.reveal(i),
            3 => {
                self.panel.sel = i;
                self.copy_selected();
            }
            4 => {
                self.toggle_pin(&r);
                if self.panel.grid {
                    // Stay where the list was scrolled to.
                    let at = self.panel.scroll_to;
                    self.requery();
                    let max = (self.panel.content_h - self.view_h()).max(0.0);
                    self.panel.scroll_to = at.min(max);
                    self.panel.scroll.snap(at.min(max));
                }
            }
            _ => {}
        }
    }

    pub fn launcher_hover(&mut self, i: usize) {
        self.select(i);
    }

    pub fn launcher_key(&mut self, vk: u32) {
        let n = self.panel.results.len();
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let grid = self.panel.grid;
        let sel = self.panel.sel;
        match VIRTUAL_KEY(vk as u16) {
            VK_ESCAPE => {
                if self.panel.input.is_empty() {
                    self.dismiss();
                } else {
                    self.panel.input.clear();
                    self.requery();
                }
                return;
            }
            VK_RETURN if ctrl => self.reveal(sel),
            VK_RETURN => self.launch(sel),
            _ if n == 0 => {}
            VK_DOWN | VK_UP if grid => {
                // The nearest app in the row below or above; groups end in rows of any length.
                let down = vk == VK_DOWN.0 as u32;
                let cells = &self.panel.cells;
                let c = cells[sel];
                let rows = cells.iter().map(|o| o.y).filter(|&y| if down { y > c.y + 1.0 } else { y < c.y - 1.0 });
                let row = if down { rows.reduce(f32::min) } else { rows.reduce(f32::max) };
                if let Some(y) = row {
                    let to = (0..n).filter(|&i| (cells[i].y - y).abs() < 1.0).min_by(|&a, &b| (cells[a].x - c.x).abs().total_cmp(&(cells[b].x - c.x).abs()));
                    self.select(to.unwrap_or(sel));
                }
            }
            VK_RIGHT if grid => self.select((sel + 1).min(n - 1)),
            VK_LEFT if grid => self.select(sel.saturating_sub(1)),
            VK_DOWN => self.select((sel + 1) % n),
            VK_UP => self.select((sel + n - 1) % n),
            VK_TAB => {
                // Jump to the next group.
                let kind = self.panel.results[sel].kind;
                let next = (sel + 1..n).find(|&i| self.panel.results[i].kind != kind).unwrap_or(0);
                self.select(next);
            }
            _ => return,
        }
        self.ensure_visible(false);
    }

    pub fn launcher_wheel(&mut self, d: i32) {
        let view = self.view_h();
        let p = &mut self.panel;
        p.scroll_to = (p.scroll_to - d as f32 / 120.0 * 72.0).clamp(0.0, (p.content_h - view).max(0.0));
    }

    pub fn draw_launcher(&mut self, anim: (f32, f32)) -> f32 {
        let body = self.panel.body_h.x.max(0.0);
        let h = FIELD_H + 16.0 + body;
        let card = self.card(W, h, anim);
        let view_h = self.view_h();
        let power = self.power_shown();
        let hotkey = self.hotkey.clone();
        let user = sys::user_name();
        // Work out the preview first, once per selection.
        let sel_key = self.panel.results.get(self.panel.sel).map(|r| r.key());
        if !self.panel.grid && sel_key.is_some() && self.panel.preview.as_ref().map(|p| Some(&p.key) != sel_key.as_ref()).unwrap_or(true) {
            let pv = preview_for(&self.panel.results[self.panel.sel]);
            self.panel.preview = Some(pv);
        }
        let App { gfx, panel, c, .. } = self;
        panel.items.clear();
        let now = Instant::now();
        let surf = &mut panel.surf;
        let hover = |r: R| panel.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false);

        // The field. Its magnifier pops in as the card opens.
        let field = R::new(card.x + 12.0, card.y + 8.0, card.w - 24.0, FIELD_H);
        let k = ease_out_back(panel.opened.elapsed().as_secs_f32() / 0.5);
        surf.glyph(gfx, '\u{E721}', R::new(field.x + 4.0, field.y, 44.0, field.h), 19.0 * (0.5 + 0.5 * k), fade(c.text, 0.75));
        let hint = if panel.start {
            "Search apps, files, settings and the web".to_string()
        } else if hotkey.is_empty() {
            "Search apps, files, settings and the web".to_string()
        } else {
            format!("Search apps, files, settings and the web   ·   {}", hotkey)
        };
        let tr = R::new(field.x + 52.0, field.y, field.w - 64.0, field.h);
        panel.field = (tr, 21.0);
        crate::panel::draw_input(surf, gfx, c, &mut panel.input, &hint, tr, 21.0, 16.0);

        if body < 2.0 {
            return h;
        }
        let top = field.bottom() + 6.0;
        surf.line(card.x + 16.0, top, card.right() - 16.0, top, rgb(0xFFFFFF, 0.08 * (body / 20.0).min(1.0)), 1.0);
        let view = R::new(card.x, top + 6.0, card.w, view_h.min(body - 8.0).max(0.0));
        let oy = view.y - panel.scroll.x;

        if view.h > 1.0 && !panel.results.is_empty() {
            surf.clip(R::new(card.x + 1.0, view.y - 2.0, card.w - 2.0, view.h + 4.0));
            if panel.grid {
                let ox = card.x + 20.0;
                for (y, label) in &panel.heads {
                    surf.text(gfx, label, R::new(ox + 10.0, oy + y + 6.0, 300.0, 18.0), Font::Ui, 12.0, 600, Align::Left, c.dim);
                }
                let hl = R::new(ox + panel.sel_x.x + 4.0, oy + panel.sel_y.x + 2.0, CELL_W - 8.0, CELL_H - 6.0);
                surf.fill_round(hl, 16.0, fade(c.accent, 0.22));
                for i in 0..panel.results.len() {
                    let cell = panel.cells[i];
                    let r = R::new(ox + cell.x + 4.0, oy + cell.y + 2.0, cell.w - 8.0, cell.h - 6.0);
                    if r.bottom() < view.y || r.y > view.bottom() {
                        continue;
                    }
                    if i != panel.sel && panel.mouse.map(|(x, y)| r.contains(x, y)).unwrap_or(false) {
                        surf.fill_round(r, 16.0, rgb(0xFFFFFF, 0.06));
                    }
                    let b = panel.born[i];
                    let pop = if now < b { 0.0 } else { ease_out_back(now.duration_since(b).as_secs_f32() / 0.38) };
                    let size = 44.0 * pop;
                    if size > 0.5 {
                        let ir = R::new(r.cx() - size / 2.0, r.y + 12.0 + 22.0 - size / 2.0, size, size);
                        let res = &panel.results[i];
                        if let Icon::File(path) = &res.icon {
                            let p2 = path.clone();
                            if !surf.picture(gfx, &format!("x{}", path), ir, 1.0, move || sys::big_icon(&p2)) {
                                surf.glyph(gfx, '\u{E8A7}', ir, 22.0 * pop, c.text);
                            }
                        }
                        let a = pop.clamp(0.0, 1.0);
                        surf.text(gfx, &res.title, R::new(r.x + 4.0, r.y + 62.0, r.w - 8.0, 20.0), Font::Ui, 12.0, 400, Align::Center, fade(c.text, a));
                    }
                    let vis = R::new(r.x, r.y.max(view.y), r.w, r.bottom().min(view.bottom()) - r.y.max(view.y));
                    if vis.h > 4.0 {
                        panel.items.push((vis, PHit::Row(i)));
                    }
                }
            } else {
                let ox = card.x + 10.0;
                for (y, label) in &panel.heads {
                    surf.text(gfx, label, R::new(ox + 12.0, oy + y + 8.0, LIST_W - 20.0, 18.0), Font::Ui, 11.5, 600, Align::Left, c.dim);
                }
                let hl = R::new(ox, oy + panel.sel_y.x, LIST_W, ROW_H - 2.0);
                surf.fill_round(hl, 12.0, fade(c.accent, 0.26));
                for i in 0..panel.results.len() {
                    let cell = panel.cells[i];
                    let b = panel.born[i];
                    let a = if now < b { 0.0 } else { ease_out_cubic(now.duration_since(b).as_secs_f32() / 0.2) };
                    let r = R::new(ox + cell.x + (1.0 - a) * 10.0, oy + cell.y, cell.w, ROW_H - 2.0);
                    if r.bottom() < view.y || r.y > view.bottom() {
                        continue;
                    }
                    let res = &panel.results[i];
                    let ir = R::new(r.x + 10.0, r.cy() - 14.0, 28.0, 28.0);
                    let drawn = match &res.icon {
                        Icon::File(path) => {
                            let p2 = path.clone();
                            surf.picture(gfx, &format!("f{}", path), ir, a, move || sys::file_icon(&p2))
                        }
                        Icon::Window(hw, exe) => {
                            let (hw, exe) = (*hw, exe.clone());
                            surf.picture(gfx, &format!("w{}", hw), ir, a, move || sys::window_icon(hw, exe.as_deref()))
                        }
                        Icon::Glyph(_) => false,
                    };
                    if !drawn {
                        let g = if let Icon::Glyph(g) = res.icon { g } else { '\u{E8A7}' };
                        surf.fill_round(ir, 8.0, rgb(0xFFFFFF, 0.09 * a));
                        surf.glyph(gfx, g, ir, 14.0, fade(c.text, a));
                    }
                    let one_line = res.sub.is_empty();
                    let ty = if one_line { r.y + 11.0 } else { r.y + 4.0 };
                    surf.text(gfx, &res.title, R::new(r.x + 48.0, ty, r.w - 58.0, 20.0), Font::Ui, 14.0, 600, Align::Left, fade(c.text, a));
                    let hit = if res.kind == Kind::Text { panel.inside.iter().find(|h| Some(h.path.as_str()) == res.path.as_deref()) } else { None };
                    if let Some(h) = hit {
                        surf.marked(gfx, &h.line.text, &h.line.marks, R::new(r.x + 48.0, r.y + 23.0, r.w - 58.0, 16.0), 11.0, false, fade(c.dim, a), fade(c.text, a));
                    } else if !one_line {
                        surf.text(gfx, &res.sub, R::new(r.x + 48.0, r.y + 23.0, r.w - 58.0, 16.0), Font::Ui, 11.0, 400, Align::Left, fade(c.dim, a));
                    }
                    let vis = R::new(r.x, r.y.max(view.y), r.w, r.bottom().min(view.bottom()) - r.y.max(view.y));
                    if vis.h > 4.0 {
                        panel.items.push((vis, PHit::Row(i)));
                    }
                }
            }
            surf.unclip();

            // A thin scroll indicator when there is more than fits.
            if panel.content_h > view.h + 1.0 {
                let frac = view.h / panel.content_h;
                let th = (view.h * frac).max(24.0);
                let ty = view.y + (view.h - th) * (panel.scroll.x / (panel.content_h - view.h)).clamp(0.0, 1.0);
                let sx = if panel.grid { card.right() - 8.0 } else { card.x + 10.0 + LIST_W + 3.0 };
                surf.fill_round(R::new(sx, ty, 3.0, th), 1.5, rgb(0xFFFFFF, 0.18));
            }

            // The preview of the chosen result.
            if !panel.grid {
                let px = card.x + 10.0 + LIST_W + 12.0;
                let pr = R::new(px, view.y, card.right() - 14.0 - px, view.h);
                surf.line(px - 2.0, view.y + 4.0, px - 2.0, view.bottom() - 4.0, rgb(0xFFFFFF, 0.07), 1.0);
                if let (Some(res), Some(pv)) = (panel.results.get(panel.sel), panel.preview.as_ref()) {
                    let k = ease_out_cubic(panel.sel_at.elapsed().as_secs_f32() / 0.22);
                    let dy = (1.0 - k) * 8.0;
                    let hit = if res.kind == Kind::Text { panel.inside.iter().find(|h| Some(h.path.as_str()) == res.path.as_deref()) } else { None };
                    let pic = R::new(pr.x + 16.0, pr.y + 14.0 + dy, pr.w - 32.0, if hit.is_some() { 48.0 } else { 132.0 });
                    let mut shown = false;
                    if let (Some(path), Kind::File) = (&res.path, res.kind) {
                        let tkey = format!("t{}", path);
                        let dwell = panel.sel_at.elapsed() > Duration::from_millis(140);
                        if thumbable(path) && (dwell || surf.has_picture(&tkey)) {
                            let p2 = path.clone();
                            if let Some(d) = surf.thumb(gfx, &tkey, pic, k, move || sys::thumbnail(&p2)) {
                                surf.stroke_round(d, 3.0, rgb(0xFFFFFF, 0.12 * k), 1.0);
                                shown = true;
                            }
                        }
                    }
                    if !shown {
                        let s = if hit.is_some() { 48.0 } else { 68.0 } * (0.85 + 0.15 * ease_out_back(panel.sel_at.elapsed().as_secs_f32() / 0.3));
                        let ir = R::new(pic.cx() - s / 2.0, pic.cy() - s / 2.0, s, s);
                        let drawn = match &res.icon {
                            Icon::File(path) => {
                                let p2 = path.clone();
                                surf.picture(gfx, &format!("x{}", path), ir, k, move || sys::big_icon(&p2))
                            }
                            Icon::Window(hw, exe) => {
                                let (hw, exe) = (*hw, exe.clone());
                                surf.picture(gfx, &format!("w{}", hw), ir, k, move || sys::window_icon(hw, exe.as_deref()))
                            }
                            Icon::Glyph(_) => false,
                        };
                        if !drawn {
                            let g = if let Icon::Glyph(g) = res.icon { g } else { '\u{E8A7}' };
                            surf.fill_circle(ir.cx(), ir.cy(), s / 2.0, fade(c.accent, 0.20 * k));
                            surf.glyph(gfx, g, ir, 28.0, fade(c.text, k));
                        }
                    }
                    let ny = pic.bottom() + 12.0;
                    let big = res.kind == Kind::Calc;
                    surf.text(gfx, &res.title, R::new(pr.x + 12.0, ny + dy, pr.w - 24.0, if big { 40.0 } else { 24.0 }), Font::Ui, if big { 28.0 } else { 16.0 }, 600, Align::Center, fade(c.text, k));
                    let ky = ny + if big { 42.0 } else { 26.0 };
                    let kind = match hit {
                        Some(h) if h.count == 1 => format!("{}  ·  1 match", pv.kind),
                        Some(h) => format!("{}  ·  {}{} matches", pv.kind, h.count, if h.count >= 1000 { "+" } else { "" }),
                        None => pv.kind.clone(),
                    };
                    surf.text(gfx, &kind, R::new(pr.x + 12.0, ky + dy, pr.w - 24.0, 18.0), Font::Ui, 12.0, 400, Align::Center, fade(c.dim, k));
                    let mut fy = ky + 30.0;
                    if let Some(h) = hit {
                        // The passage around the match.
                        let bh = (pr.bottom() - 34.0 - fy - 48.0).clamp(84.0, 176.0);
                        let b = R::new(pr.x + 10.0, fy - 2.0 + dy, pr.w - 20.0, bh);
                        surf.fill_round(b, 12.0, rgb(0xFFFFFF, 0.05 * k));
                        surf.marked(gfx, &h.more.text, &h.more.marks, R::new(b.x + 12.0, b.y + 10.0, b.w - 24.0, b.h - 18.0), 12.5, true, fade(c.text, 0.6 * k), fade(c.text, k));
                        fy += bh + 10.0;
                    }
                    for (label, value) in &pv.facts {
                        if hit.is_some() && !matches!(label.as_ref(), "Modified" | "Where") {
                            continue; // the passage needs the room
                        }
                        if fy + 18.0 > pr.bottom() - 30.0 {
                            break;
                        }
                        surf.text(gfx, label, R::new(pr.x + 10.0, fy + dy, 74.0, 18.0), Font::Ui, 11.5, 400, Align::Right, fade(c.faint, k));
                        surf.text(gfx, value, R::new(pr.x + 92.0, fy + dy, pr.w - 100.0, 18.0), Font::Ui, 11.5, 400, Align::Left, fade(c.text, k));
                        fy += 21.0;
                    }
                    let hints = match res.kind {
                        Kind::File | Kind::Folder | Kind::Text => "↵ Open    Ctrl+↵ Show in folder    Ctrl+C Copy path",
                        Kind::App => "↵ Open    Ctrl+↵ Show in folder",
                        Kind::Calc => "↵ Copy the answer",
                        Kind::Window => "↵ Switch to it",
                        _ => "↵ Open",
                    };
                    surf.text(gfx, hints, R::new(pr.x + 4.0, pr.bottom() - 24.0, pr.w - 8.0, 18.0), Font::Ui, 10.5, 400, Align::Center, fade(c.faint, k));
                }
            }
        }

        // Your name and the power buttons, at the bottom of Start.
        if power {
            let pr = R::new(card.x, card.bottom() - 8.0 - POWER_H, card.w, POWER_H);
            surf.line(card.x + 16.0, pr.y, card.right() - 16.0, pr.y, rgb(0xFFFFFF, 0.08), 1.0);
            let av = R::new(pr.x + 22.0, pr.cy() - 17.0, 34.0, 34.0);
            surf.fill_circle(av.cx(), av.cy(), 17.0, fade(c.accent, 0.85));
            let initial: String = user.chars().next().map(|ch| ch.to_uppercase().collect()).unwrap_or_default();
            surf.text(gfx, &initial, av, Font::Ui, 15.0, 700, Align::Center, rgb(0x111217, 1.0));
            let buttons = [Power::Settings, Power::Lock, Power::SignOut, Power::Sleep, Power::Restart, Power::ShutDown];
            let bw = 40.0;
            let bx0 = card.right() - 18.0 - buttons.len() as f32 * (bw + 4.0);
            let mut label: Option<(String, bool)> = None;
            for (i, b) in buttons.iter().enumerate() {
                let r = R::new(bx0 + i as f32 * (bw + 4.0), pr.cy() - 20.0, bw, 40.0);
                let hov = hover(r);
                let armed = matches!(panel.confirm, Some((q, t)) if q == *b && t.elapsed() < Duration::from_secs(4));
                if armed {
                    let pulse = 0.5 + 0.5 * (panel.confirm.unwrap().1.elapsed().as_secs_f32() * 6.0).sin().abs();
                    surf.fill_round(r, 12.0, fade(c.amber, 0.18 + 0.12 * pulse));
                } else if hov {
                    surf.fill_round(r, 12.0, rgb(0xFFFFFF, 0.10));
                }
                surf.glyph(gfx, b.glyph(), r, 15.0, if armed { c.amber } else { c.text });
                panel.items.push((r, PHit::Power(*b)));
                if armed {
                    label = Some((format!("Click again to {}", b.label().to_lowercase()), true));
                } else if hov && label.is_none() {
                    label = Some((b.label().to_string(), false));
                }
            }
            match label {
                Some((t, warn)) => surf.text(gfx, &t, R::new(av.right() + 12.0, pr.y, bx0 - av.right() - 24.0, pr.h), Font::Ui, 13.0, 600, Align::Left, if warn { c.amber } else { c.text }),
                None => surf.text(gfx, &user, R::new(av.right() + 12.0, pr.y, bx0 - av.right() - 24.0, pr.h), Font::Ui, 13.5, 600, Align::Left, c.text),
            }
        }
        h
    }
}

fn head_for(p: &crate::panel::Panel, i: usize) -> Option<&'static str> {
    if p.top && i == 0 {
        return Some("Top Hit");
    }
    let k = p.results[i].kind;
    let prev_same = i > 0 && !(p.top && i == 1) && p.results[i - 1].kind == k;
    if prev_same {
        None
    } else {
        Some(k.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_places() {
        assert_eq!(size_text(512), "512 bytes");
        assert_eq!(size_text(2048), "2 KB");
        assert_eq!(size_text(5 * 1_048_576), "5.0 MB");
        assert_eq!(place(r"D:\Games\Steam\x.exe"), "D: › Games › Steam");
        assert!(thumbable(r"C:\a\photo.JPG"));
        assert!(!thumbable(r"C:\a\notes.txt"));
    }
}
