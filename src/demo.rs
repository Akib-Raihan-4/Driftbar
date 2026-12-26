//! The pictures and the animation in the README, painted by Driftbar itself with
//! made-up files, devices and notifications, so nobody's own are in them.
//!
//! `cargo run --release --features demo -- --demo <folder>`; not in the normal program.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::panel::Mode;
use crate::{bar, bt, gfx, media, notes, status, App, Todo};

const HOME: &str = r"C:\DriftbarDemo\Alex";
/// Apps every Windows 10 has, for the row, and more of them for Start.
const ROW: [&str; 6] = ["Microsoft Edge", "File Explorer", "Photos", "Calculator", "Notepad", "Microsoft Store"];
const APPS: [&str; 26] = [
    "Alarms & Clock", "Calculator", "Calendar", "Camera", "Character Map", "Command Prompt", "Control Panel", "Feedback Hub", "File Explorer", "Magnifier", "Maps", "Microsoft Edge", "Microsoft Store",
    "Movies & TV", "Notepad", "Paint", "Photos", "Snip & Sketch", "Snipping Tool", "Sticky Notes", "Task Manager", "Tips", "Voice Recorder", "Weather", "Windows PowerShell", "WordPad",
];

const FILES: [(&str, &str); 14] = [
    (r"Documents\Physics\Waves and sound.md", "Waves and sound\n\nA wave carries energy from one place to another without moving matter along with it. The wavelength is the distance from one crest to the next, and the frequency says how many crests pass in a second. Sound is a longitudinal wave: the air moves back and forth along the way the wave travels."),
    (r"Documents\Physics\Light.md", "Light\n\nLight is a transverse wave. Its wavelength decides its colour, from about 400 nm for violet to 700 nm for red."),
    (r"Documents\Physics\Lab report.txt", "Lab report: speed of a wave on a string. We measured the frequency and the wavelength and multiplied them."),
    (r"Documents\Trip to Norway\Packing list.txt", "Rain jacket, boots, camera, charger"),
    (r"Documents\Trip to Norway\Budget.csv", "What,Cost\nFerry,120\nCabin,640"),
    (r"Documents\Trip to Norway\Itinerary.md", "Day 1: Bergen. Day 2: the ferry through the fjord. Bring something for the waves."),
    (r"Documents\Recipes\Pancakes.txt", "Flour, milk, eggs"),
    (r"Documents\Recipes\Tomato soup.txt", "Tomatoes, onion, basil"),
    (r"Documents\Budget 2026.xlsx", ""),
    (r"Documents\Résumé.docx", ""),
    (r"Projects\weather-station\readme.md", "Reads a sensor every minute and draws the last day."),
    (r"Projects\weather-station\main.py", "import time"),
    (r"Music\Waves at night.mp3", ""),
    (r"Pictures\Norway\Fjord.jpg", ""),
];

/// Before anything else runs: a data folder and files of its own.
pub fn prepare(screen: &str) {
    let data = PathBuf::from(r"C:\DriftbarDemo\Data");
    let _ = std::fs::remove_dir_all(data.join("Driftbar"));
    let _ = std::fs::create_dir_all(&data);
    for (name, text) in FILES {
        let p = Path::new(HOME).join(name);
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, text);
    }
    std::env::set_var("LOCALAPPDATA", &data);
    std::env::set_var("USERPROFILE", HOME);
    std::env::set_var("USERNAME", "Alex");
    std::env::set_var("DRIFTBAR_ROOT", HOME);
    std::env::set_var("DRIFTBAR_SCREEN", screen);
    let _ = std::process::Command::new(std::env::current_exe().unwrap()).arg("--read-files").status();
}

fn fill(a: &mut App) {
    crate::index::build_now(&a.files);
    crate::content::load(&a.files);
    a.c.accent = gfx::rgb(0x7FA6FF, 1.0);
    a.links = crate::search::scan().into_iter().filter(|l| APPS.contains(&l.name.as_str())).collect();
    let row: Vec<(String, String)> = ROW.iter().filter_map(|n| a.links.iter().find(|l| l.name == *n)).map(|l| (l.name.clone(), l.path.clone())).collect();
    a.bar.demo_row(row);
    a.bar.status = status::Status {
        net: status::Net::Wifi { name: "Fjordnet".into(), signal: 88, online: true },
        battery: Some(status::Battery { percent: 82, charging: false, minutes: Some(312) }),
        tray: Vec::new(),
        notes: 0,
        info: Some(status::Info { name: "Fjordnet".into(), adapter: "Wireless network adapter".into(), speed: 866_000_000, ip: "192.168.1.24".into(), down: 2_450_000.0, up: 310_000.0, turn: 1 }),
    };
    status::HAS_WIFI.store(true, std::sync::atomic::Ordering::Relaxed);
    a.net_history = (0..40).map(|i| { let t = i as f32; ((t * 0.31).sin().abs() * 2.0e6 + 6.0e5 + (t * 0.9).sin() * 3.0e5, (t * 0.23).cos().abs() * 3.0e5) }).collect();
    a.bar.bt = bt::demo();
    a.bar.order = ["bluetooth", "net", "battery", "bell"].map(String::from).to_vec();
    a.bar.own_order = true;
    a.bar.at_edge = true;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64 + 11_644_473_600;
    let note = |id, app: &str, title: &str, body: &str, min: i64| notes::Note { id, app: app.into(), launch: String::new(), title: title.into(), body: body.into(), time: (now - min * 60) * 10_000_000 };
    a.note_list = notes::State {
        ok: true,
        list: vec![
            note(1, "Calendar", "Study group", "Library, second floor, at 16:00", 4),
            note(2, "Weather", "Rain from 15:00", "Take an umbrella this afternoon", 38),
            note(3, "Photos", "New memories", "Norway, one year ago", 190),
        ],
    };
    a.count_notes();
    a.hotkey = "Alt+Space".into();
    a.todos = [("Finish the lab report", false), ("Book the ferry", false), ("Water the plants", true)].map(|(t, done)| Todo { done, text: t.into() }).into();
    a.m = media::Media { present: true, playing: true, title: "Waves at night".into(), artist: "The Lanterns".into(), app: "Media Player".into(), can_prev: true, can_next: true, can_toggle: true };
    (a.bar.cpu, a.bar.ram, a.bar.disk) = (0.18, (0.46, 7.3, 15.9), (212.0, 0.55));
    (a.bar.volume, a.bar.muted) = (0.62, false);
}

fn show(a: &mut App, mode: Mode, start: bool, text: &str) {
    a.panel.mode = mode;
    a.panel.start = start;
    a.panel.closing = None;
    a.panel.opened = Instant::now();
    a.panel.mouse = None;
    a.panel.results.clear();
    a.panel.born.clear();
    a.panel.sw = [crate::anim::Spring::new(1.0); 4];
    a.panel.body_h.snap(0.0);
    a.panel.fly.snap(0.0);
    a.panel.anchor_x = match mode {
        Mode::Net => a.bar.item_center_px(bar::Hit::Net),
        Mode::Bluetooth => a.bar.item_center_px(bar::Hit::Bluetooth),
        Mode::Notes => a.bar.item_center_px(bar::Hit::Bell),
        Mode::Sound => a.bar.item_center_px(bar::Hit::Volume),
        _ => None,
    }
    .unwrap_or(0);
    typed(a, text);
}

fn typed(a: &mut App, text: &str) {
    a.panel.input = text.into();
    if a.panel.mode == Mode::Launcher {
        a.requery();
    }
}

fn frame(a: &mut App, dt: f32) {
    a.files_ready();
    a.step_bar(dt);
    a.step_panel(dt);
    a.draw_bar();
    if a.panel.visible() {
        a.draw_panel();
    }
}

/// Lets everything come to rest.
fn rest(a: &mut App) {
    std::thread::sleep(Duration::from_millis(500));
    for _ in 0..240 {
        frame(a, 0.016);
    }
    std::thread::sleep(Duration::from_millis(500));
    frame(a, 0.016);
}

pub fn run(a: &mut App, out: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out)?;
    fill(a);
    let r = crate::sys::primary_screen();
    let (w, h) = (r.right as usize, r.bottom as usize);
    let wall = wallpaper(w, h);
    if std::env::var("DRIFTBAR_SCREEN").unwrap_or_default().ends_with("@1") {
        return film(a, out, w, h, &wall);
    }
    let shots: [(&str, Mode, bool, &str); 10] = [
        ("start", Mode::Launcher, true, ""),
        ("search", Mode::Launcher, false, "wavelength"),
        ("calculator", Mode::Launcher, false, "12*(3+4)"),
        ("find-settings", Mode::Launcher, false, "dark mode"),
        ("home", Mode::Home, false, ""),
        ("sound", Mode::Sound, false, ""),
        ("network", Mode::Net, false, ""),
        ("bluetooth", Mode::Bluetooth, false, ""),
        ("notifications", Mode::Notes, false, ""),
        ("settings", Mode::Settings, false, ""),
    ];
    rest(a);
    for (name, mode, start, text) in shots {
        show(a, mode, start, text);
        rest(a);
        if name == "search" {
            a.panel.sel = a.panel.results.iter().position(|r| r.kind == crate::search::Kind::Text).unwrap_or(0);
            rest(a);
        }
        let mut px = wall.clone();
        lay(&mut px, w, h, &a.bar.surf);
        lay(&mut px, w, h, &a.panel.surf);
        // Only the part around the panel and the bar.
        let (x, y, pw) = (a.panel.surf.at.0 as usize, a.panel.surf.at.1.max(0) as usize, a.panel.surf.pw as usize);
        let bottom = if mode == Mode::Launcher && !start { y + a.panel.surf.ph as usize } else { h }.min(h);
        let cut: Vec<u8> = (y..bottom).flat_map(|j| px[(j * w + x) * 3..(j * w + x + pw) * 3].to_vec()).collect();
        std::fs::write(out.join(format!("{name}.png")), png(pw, bottom - y, &cut))?;
    }
    a.panel.mode = Mode::Hidden;
    rest(a);
    let mut px = wall.clone();
    lay(&mut px, w, h, &a.bar.surf);
    let y = a.bar.surf.at.1 as usize;
    std::fs::write(out.join("bar.png"), png(w, h - y, &px[y * w * 3..]))
}

// ---------------------------------------------------------------- the film

fn film(a: &mut App, out: &Path, w: usize, h: usize, wall: &[u8]) -> std::io::Result<()> {
    for _ in 0..200 {
        a.step_bar(0.016); // find the widths before the islands rise
    }
    a.draw_bar();
    let place = |a: &App, x: f32, y: f32| (a.bar.surf.at.0 as f32 + x, a.bar.surf.at.1 as f32 + y);
    let apps = a.bar_app_centers();
    let first = place(a, apps[0].0, apps[0].1);
    let last = place(a, apps[apps.len() - 1].0, apps[0].1);
    let start = (a.bar.item_center_px(bar::Hit::Search).unwrap_or(0) as f32, first.1);
    let bell = (a.bar.item_center_px(bar::Hit::Bluetooth).unwrap_or(0) as f32, first.1);
    let away = (w as f32 * 0.5, h as f32 * 0.55);
    // Where the pointer is, and when.
    let path: [(f32, (f32, f32)); 11] =
        [(0.0, away), (1.3, away), (1.9, first), (3.3, last), (3.9, start), (4.3, start), (4.9, away), (9.5, away), (10.2, bell), (12.6, bell), (13.4, away)];
    let pointer = |t: f32| {
        let i = path.iter().rposition(|p| p.0 <= t).unwrap_or(0);
        let Some(b) = path.get(i + 1) else { return path[i].1 };
        let k = ((t - path[i].0) / (b.0 - path[i].0)).clamp(0.0, 1.0);
        let k = k * k * (3.0 - 2.0 * k);
        (path[i].1 .0 + (b.1 .0 - path[i].1 .0) * k, path[i].1 .1 + (b.1 .1 - path[i].1 .1) * k)
    };
    let mut todo: Vec<(f32, Box<dyn Fn(&mut App)>)> = vec![
        (4.1, Box::new(|a| show(a, Mode::Launcher, true, ""))),
        (5.7, Box::new(|a| a.panel.closing = Some(Instant::now()))),
        (6.2, Box::new(|a| show(a, Mode::Launcher, false, ""))),
        (9.6, Box::new(|a| a.panel.closing = Some(Instant::now()))),
        (10.4, Box::new(|a| show(a, Mode::Bluetooth, false, ""))),
        (12.6, Box::new(|a| a.panel.closing = Some(Instant::now()))),
    ];
    for (i, _) in "wavelength".char_indices() {
        todo.push((6.7 + i as f32 * 0.09, Box::new(move |a| typed(a, &"wavelength"[..=i]))));
    }
    todo.sort_by(|a, b| a.0.total_cmp(&b.0));

    a.bar.demo_intro();
    let began = Instant::now();
    let mut film = Apng::new(w, h);
    let mut last_t = 0.0;
    let mut frames: Vec<(Vec<u8>, f32)> = Vec::new();
    while last_t < 13.8 {
        let t = began.elapsed().as_secs_f32();
        while todo.first().map(|x| x.0 <= t).unwrap_or(false) {
            (todo.remove(0).1)(a);
        }
        let p = pointer(t);
        let (bx, by) = (p.0 - a.bar.surf.at.0 as f32, p.1 - a.bar.surf.at.1 as f32);
        a.bar.mouse = if by > 40.0 { Some((bx, by)) } else { None };
        frame(a, (t - last_t).clamp(0.001, 0.05));
        let mut px = wall.to_vec();
        lay(&mut px, w, h, &a.bar.surf);
        if a.panel.visible() {
            lay(&mut px, w, h, &a.panel.surf);
        }
        arrow(&mut px, w, h, p);
        frames.push((px, t));
        last_t = t;
        std::thread::sleep(Duration::from_secs_f32((0.040 - (began.elapsed().as_secs_f32() - t)).max(0.0)));
    }
    let still = &frames[frames.iter().position(|f| f.1 > 8.6).unwrap_or(0)].0;
    std::fs::write(out.join("still.png"), png(w, h, still))?;
    for i in 0..frames.len() {
        let next = frames.get(i + 1).map(|f| f.1).unwrap_or(frames[i].1 + 0.8);
        film.add(&frames[i].0, ((next - frames[i].1) * 1000.0) as u16);
    }
    std::fs::write(out.join("demo.png"), film.finish())
}

/// Puts a window's picture where the window would be.
fn lay(px: &mut [u8], w: usize, h: usize, s: &gfx::Surface) {
    let (x0, y0, alpha) = s.at;
    let (sw, sh, b) = s.pixels();
    let k = alpha as f32 / 255.0;
    for y in 0..sh {
        for x in 0..sw {
            let (tx, ty) = (x as i32 + x0, y as i32 + y0);
            let i = (y * sw + x) * 4;
            if b[i + 3] == 0 || tx < 0 || ty < 0 || tx >= w as i32 || ty >= h as i32 {
                continue;
            }
            let o = (ty as usize * w + tx as usize) * 3;
            let a = b[i + 3] as f32 / 255.0 * k;
            for c in 0..3 {
                px[o + c] = (b[i + 2 - c] as f32 * k + px[o + c] as f32 * (1.0 - a)).round().min(255.0) as u8;
            }
        }
    }
}

fn wallpaper(w: usize, h: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * 3);
    let spots = [(0.15, 0.2, 0.75, [86.0, 104.0, 190.0]), (0.9, 0.1, 0.7, [150.0, 88.0, 150.0]), (0.65, 1.0, 0.8, [40.0, 120.0, 140.0])];
    for y in 0..h {
        for x in 0..w {
            let (u, t) = (x as f32 / w as f32, y as f32 / h as f32);
            let mut c = [34.0f32, 40.0, 72.0];
            for (sx, sy, r, col) in spots {
                let d = (((u - sx) * 1.4).powi(2) + (t - sy).powi(2)).sqrt() / r;
                let k = (1.0 - d).clamp(0.0, 1.0);
                let k = k * k * (3.0 - 2.0 * k) * 0.8;
                for i in 0..3 {
                    c[i] += (col[i] - c[i]) * k;
                }
            }
            v.extend(c.map(|c| c as u8));
        }
    }
    v
}

fn arrow(px: &mut [u8], w: usize, h: usize, (x0, y0): (f32, f32)) {
    const P: [(f32, f32); 7] = [(0.0, 0.0), (0.0, 17.0), (4.0, 13.2), (6.8, 19.6), (9.4, 18.5), (6.7, 12.3), (12.0, 12.0)];
    let inside = |x: f32, y: f32| {
        let mut on = false;
        for i in 0..P.len() {
            let (a, b) = (P[i], P[(i + 1) % P.len()]);
            if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
                on = !on;
            }
        }
        on
    };
    for y in -2..23i32 {
        for x in -2..16i32 {
            let (tx, ty) = (x0 as i32 + x, y0 as i32 + y);
            if tx < 0 || ty < 0 || tx >= w as i32 || ty >= h as i32 {
                continue;
            }
            let (mut fill, mut edge) = (0.0f32, 0.0f32);
            for s in 0..16 {
                let (sx, sy) = (x as f32 + (s % 4) as f32 / 4.0, y as f32 + (s / 4) as f32 / 4.0);
                fill += inside(sx, sy) as u8 as f32 / 16.0;
                edge += [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)].iter().any(|d| inside(sx + d.0, sy + d.1)) as u8 as f32 / 16.0;
            }
            let o = (ty as usize * w + tx as usize) * 3;
            for c in &mut px[o..o + 3] {
                let v = *c as f32 * (1.0 - edge) + 20.0 * edge;
                *c = (v * (1.0 - fill) + 255.0 * fill) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------- PNG

fn crc(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let at = out.len();
    out.extend(name);
    out.extend(data);
    let c = crc(&out[at..]);
    out.extend(c.to_be_bytes());
}

fn head(w: usize, h: usize, kind: u8) -> Vec<u8> {
    let mut o = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut d = (w as u32).to_be_bytes().to_vec();
    d.extend((h as u32).to_be_bytes());
    d.extend([8, kind, 0, 0, 0]);
    chunk(&mut o, b"IHDR", &d);
    o
}

/// Each row with the filter that leaves the smallest numbers, compressed.
fn pack(w: usize, bytes: usize, px: &[u8]) -> Vec<u8> {
    let n = w * bytes;
    let mut raw = Vec::with_capacity(px.len() + px.len() / n);
    let none = vec![0u8; n];
    for (y, row) in px.chunks_exact(n).enumerate() {
        let up = if y == 0 { &none[..] } else { &px[(y - 1) * n..y * n] };
        let sub: Vec<u8> = (0..n).map(|i| row[i].wrapping_sub(if i >= bytes { row[i - bytes] } else { 0 })).collect();
        let ups: Vec<u8> = (0..n).map(|i| row[i].wrapping_sub(up[i])).collect();
        let cost = |v: &[u8]| v.iter().map(|&b| (b as i8).unsigned_abs() as u32).sum::<u32>();
        let best = [(0u8, row), (1, &sub[..]), (2, &ups[..])].into_iter().min_by_key(|(_, v)| cost(v)).unwrap();
        raw.push(best.0);
        raw.extend(best.1);
    }
    miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9)
}

fn png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut o = head(w, h, 2);
    chunk(&mut o, b"IDAT", &pack(w, 3, rgb));
    chunk(&mut o, b"IEND", &[]);
    o
}

/// An animated PNG: after the first picture, only what changed.
struct Apng {
    w: usize,
    h: usize,
    last: Vec<u8>,
    frames: Vec<((usize, usize, usize, usize), u16, Vec<u8>)>,
}

impl Apng {
    fn new(w: usize, h: usize) -> Apng {
        Apng { w, h, last: Vec::new(), frames: Vec::new() }
    }

    fn add(&mut self, px: &[u8], ms: u16) {
        let w = self.w;
        let first = self.last.is_empty();
        let differs = |x: usize, y: usize| first || px[(y * w + x) * 3..][..3] != self.last[(y * w + x) * 3..][..3];
        let (mut x0, mut y0, mut x1, mut y1) = (w, self.h, 0, 0);
        for y in 0..self.h {
            for x in 0..w {
                if differs(x, y) {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x1 == 0 {
            self.frames.last_mut().unwrap().1 += ms; // nothing moved
            return;
        }
        let mut v = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            for x in x0..x1 {
                if differs(x, y) {
                    v.extend(&px[(y * w + x) * 3..][..3]);
                    v.push(255);
                } else {
                    v.extend([0; 4]);
                }
            }
        }
        self.frames.push(((x0, y0, x1 - x0, y1 - y0), ms, pack(x1 - x0, 4, &v)));
        self.last = px.to_vec();
    }

    fn finish(self) -> Vec<u8> {
        let mut o = head(self.w, self.h, 6);
        let mut d = (self.frames.len() as u32).to_be_bytes().to_vec();
        d.extend([0; 4]); // for ever
        chunk(&mut o, b"acTL", &d);
        let mut n = 0u32;
        for (i, ((x, y, w, h), ms, data)) in self.frames.into_iter().enumerate() {
            let mut f = n.to_be_bytes().to_vec();
            n += 1;
            for v in [w, h, x, y] {
                f.extend((v as u32).to_be_bytes());
            }
            f.extend(ms.to_be_bytes());
            f.extend(1000u16.to_be_bytes());
            f.extend([0, (i > 0) as u8]);
            chunk(&mut o, b"fcTL", &f);
            if i == 0 {
                chunk(&mut o, b"IDAT", &data);
            } else {
                let mut b = n.to_be_bytes().to_vec();
                n += 1;
                b.extend(data);
                chunk(&mut o, b"fdAT", &b);
            }
        }
        chunk(&mut o, b"IEND", &[]);
        o
    }
}
