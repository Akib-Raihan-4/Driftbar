//! The file index: every file and folder on your drives (minus Windows itself,
//! installed programs, app data and build folders), kept in memory in a compact
//! form, saved to disk so it is ready at start, and kept current by watching
//! the drives for changes.
//!
//! - Names live in one long string; an entry is a few numbers pointing into it,
//!   so half a million files take tens of megabytes, not hundreds.
//! - A search walks the lower-case names once. One letter matches only the start
//!   of names, two letters the start of words, three or more anywhere, so short
//!   queries stay quick and long ones find everything.
//! - Results are ranked by how well the name matches, how recently the file
//!   changed, how deep it is, and how often you opened it from here.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;

const MAX_ENTRIES: usize = 3_000_000;
const EPOCH_2000: u64 = 946_684_800;

#[derive(Clone, Copy)]
struct Entry {
    dir: u32,
    off: u32,
    loff: u32,
    len: u16,
    llen: u16,
    is_dir: bool,
    days: u16,
}

#[derive(Default)]
pub struct Index {
    dirs: Vec<String>,
    depth: Vec<u8>,
    names: String,
    lower: String,
    entries: Vec<Entry>,
}

pub struct FileHit {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub days: u16,
    pub score: i32,
}

#[derive(Default)]
struct Delta {
    added: Vec<(String, String, bool, u16)>, // path, lower name, is folder, days
    removed: HashSet<String>,                // lower-case paths
}

pub struct Shared {
    index: RwLock<Index>,
    delta: Mutex<Delta>,
    pub count: AtomicUsize,
    pub built: Mutex<Option<SystemTime>>,
    pub scanning: AtomicBool,
    rebuild: AtomicBool,
    pub text: crate::content::State,
}

pub fn today() -> u16 {
    days_of(SystemTime::now())
}

fn days_of(t: SystemTime) -> u16 {
    let s = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    (s.saturating_sub(EPOCH_2000) / 86_400).min(u16::MAX as u64) as u16
}

/// How names are compared: small letters, without accents, so "resume" finds "Résumé.pdf"
/// and "uber" finds "Über uns". Letters of other alphabets only lose their capitals.
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(|c| c.to_lowercase()) {
        match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' => out.push('a'),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' => out.push('d'),
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ĥ' | 'ħ' => out.push('h'),
            'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
            'ĵ' => out.push('j'),
            'ķ' => out.push('k'),
            'ĺ' | 'ļ' | 'ľ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
            'ŕ' | 'ŗ' | 'ř' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
            'ţ' | 'ť' | 'ț' => out.push('t'),
            'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'ŵ' => out.push('w'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            '\u{300}'..='\u{36F}' => {} // accents stored apart from their letter, as on a Mac
            c => out.push(c),
        }
    }
    out
}

/// Folders not worth searching wherever they are: program internals, caches,
/// build output, version control.
fn skip_dir(lower: &str) -> bool {
    lower.starts_with('.')
        || lower.starts_with('$')
        || matches!(lower, "appdata" | "node_modules" | "__pycache__" | "site-packages" | "target" | "obj" | "venv" | "bower_components" | "steamapps")
}

/// Folders at the top of a drive that belong to Windows and installed programs.
fn skip_top(lower: &str) -> bool {
    matches!(
        lower,
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "recovery"
            | "perflogs"
            | "system volume information"
            | "msocache"
            | "intel"
            | "amd"
            | "nvidia"
            | "drivers"
            | "config.msi"
            | "windows.old"
            | "inetpub"
            | "xboxgames"
            | "onedrivetemp"
    )
}

/// `lower_path` is the part after the drive, like `users\me\notes.txt`.
fn excluded_path(lower_path: &str) -> bool {
    let mut parts = lower_path.split('\\').filter(|c| !c.is_empty());
    if parts.clone().next().map(skip_top).unwrap_or(false) {
        return true;
    }
    parts.any(skip_dir)
}

/// Every fixed drive, whole, minus what `skip_top` and `skip_dir` leave out.
pub fn roots() -> Vec<PathBuf> {
    #[cfg(feature = "demo")]
    if let Some(r) = std::env::var_os("DRIFTBAR_ROOT") {
        return vec![PathBuf::from(r)];
    }
    let mut v = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{}:\\", letter);
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) };
        if kind == 3 {
            // DRIVE_FIXED
            v.push(PathBuf::from(root));
        }
    }
    v
}

/// The folder with your own files.
pub fn home() -> Option<PathBuf> {
    if cfg!(feature = "demo") {
        return None;
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|p| p.is_dir())
}

/// Is it a drive you can pull out? USB disks count as fixed drives, but a watched one
/// could not be ejected safely, so those are only looked through now and then.
fn pluggable(root: &Path) -> bool {
    let s = root.to_string_lossy();
    if s.len() != 3 || s.eq_ignore_ascii_case(&format!("{}\\", crate::sys::system_drive())) {
        return false;
    }
    unsafe {
        let Ok(h) = CreateFileW(&HSTRING::from(format!(r"\\.\{}", &s[..2])), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else {
            return false;
        };
        let ask = [0u32; 3]; // StorageDeviceProperty, PropertyStandardQuery
        let mut got = [0u32; 256];
        let mut n = 0u32;
        // IOCTL_STORAGE_QUERY_PROPERTY; the bus is the eighth number of the answer.
        let ok = windows::Win32::System::IO::DeviceIoControl(h, 0x2D1400, Some(ask.as_ptr() as *const _), 12, Some(got.as_mut_ptr() as *mut _), 1024, Some(&mut n), None).is_ok();
        let _ = CloseHandle(h);
        ok && n >= 32 && matches!(got[7], 4 | 7 | 12) // FireWire, USB, SD card
    }
}

impl Index {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn name(&self, e: &Entry) -> &str {
        &self.names[e.off as usize..e.off as usize + e.len as usize]
    }

    fn lname(&self, e: &Entry) -> &str {
        &self.lower[e.loff as usize..e.loff as usize + e.llen as usize]
    }

    fn path(&self, e: &Entry) -> String {
        let d = &self.dirs[e.dir as usize];
        let n = self.name(e);
        if d.ends_with('\\') {
            format!("{}{}", d, n)
        } else {
            format!("{}\\{}", d, n)
        }
    }

    fn add_dir(&mut self, path: &str, depth: u8) -> u32 {
        self.dirs.push(path.to_string());
        self.depth.push(depth);
        (self.dirs.len() - 1) as u32
    }

    fn add(&mut self, dir: u32, name: &str, is_dir: bool, days: u16) {
        let lower = fold(name);
        if name.len() > u16::MAX as usize || lower.len() > u16::MAX as usize {
            return;
        }
        let e = Entry { dir, off: self.names.len() as u32, loff: self.lower.len() as u32, len: name.len() as u16, llen: lower.len() as u16, is_dir, days };
        self.names.push_str(name);
        self.lower.push_str(&lower);
        self.entries.push(e);
    }

    /// Full paths of the files whose lower-case names pass `want`.
    pub fn files(&self, want: impl Fn(&str) -> bool) -> Vec<String> {
        self.entries.iter().filter(|e| !e.is_dir && want(self.lname(e))).map(|e| self.path(e)).collect()
    }

    /// Walks the roots.
    pub fn build(roots: &[PathBuf]) -> Index {
        let mut ix = Index::default();
        for root in roots {
            let top = root.components().count().saturating_sub(2).min(200) as u8; // 0 for a whole drive
            let mut stack: Vec<(PathBuf, u8)> = vec![(root.clone(), top)];
            while let Some((dir, depth)) = stack.pop() {
                if ix.entries.len() >= MAX_ENTRIES {
                    break;
                }
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                let didx = ix.add_dir(&dir.to_string_lossy(), depth);
                for e in rd.flatten() {
                    let Ok(meta) = e.metadata() else { continue };
                    let attrs = meta.file_attributes();
                    if attrs & (0x2 | 0x4) != 0 {
                        continue; // hidden or system
                    }
                    let name = e.file_name().to_string_lossy().to_string();
                    // Junctions and links lead back into other folders. OneDrive folders are a
                    // kind of reparse point too, but hold real files, so they are walked.
                    let link = meta.file_type().is_symlink();
                    let is_dir = meta.is_dir() || (link && attrs & 0x10 != 0);
                    if is_dir {
                        let low = name.to_lowercase();
                        if link || skip_dir(&low) || (depth == 0 && skip_top(&low)) {
                            continue;
                        }
                        stack.push((e.path(), depth.saturating_add(1)));
                    }
                    let days = meta.modified().map(days_of).unwrap_or(0);
                    ix.add(didx, &name, is_dir, days);
                }
            }
        }
        ix.names.shrink_to_fit();
        ix.lower.shrink_to_fit();
        ix.entries.shrink_to_fit();
        ix
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            f.write_all(b"DRIX1")?;
            f.write_all(&(self.dirs.len() as u32).to_le_bytes())?;
            for (d, depth) in self.dirs.iter().zip(&self.depth) {
                f.write_all(&(d.len() as u32).to_le_bytes())?;
                f.write_all(d.as_bytes())?;
                f.write_all(&[*depth])?;
            }
            f.write_all(&(self.entries.len() as u32).to_le_bytes())?;
            for e in &self.entries {
                let n = self.name(e);
                f.write_all(&e.dir.to_le_bytes())?;
                f.write_all(&e.days.to_le_bytes())?;
                f.write_all(&[e.is_dir as u8])?;
                f.write_all(&(n.len() as u16).to_le_bytes())?;
                f.write_all(n.as_bytes())?;
            }
            f.flush()?;
        }
        std::fs::rename(tmp, path)
    }

    fn load(path: &Path) -> Option<Index> {
        let mut buf = Vec::new();
        std::fs::File::open(path).ok()?.read_to_end(&mut buf).ok()?;
        let mut p = 0usize;
        let mut take = |n: usize| -> Option<&[u8]> {
            let s = buf.get(p..p + n)?;
            p += n;
            Some(s)
        };
        if take(5)? != b"DRIX1" {
            return None;
        }
        let u32le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let u16le = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
        let mut ix = Index::default();
        let nd = u32le(take(4)?) as usize;
        for _ in 0..nd {
            let l = u32le(take(4)?) as usize;
            let d = std::str::from_utf8(take(l)?).ok()?.to_string();
            let depth = take(1)?[0];
            ix.dirs.push(d);
            ix.depth.push(depth);
        }
        let ne = u32le(take(4)?) as usize;
        ix.entries.reserve(ne);
        for _ in 0..ne {
            let dir = u32le(take(4)?);
            let days = u16le(take(2)?);
            let is_dir = take(1)?[0] != 0;
            let l = u16le(take(2)?) as usize;
            let name = std::str::from_utf8(take(l)?).ok()?.to_string();
            if dir as usize >= ix.dirs.len() {
                return None;
            }
            ix.add(dir, &name, is_dir, days);
        }
        Some(ix)
    }

    /// The best matches for `q`, at most `limit`.
    pub fn search(&self, q: &str, usage: &Usage, limit: usize) -> Vec<FileHit> {
        let words: Vec<String> = fold(q).split_whitespace().map(|s| s.to_string()).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let today = today();
        let mut cand: Vec<(i32, u32)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let n = self.lname(e);
            if let Some(s) = match_name(n, e.is_dir, &words) {
                let s = s + recency(today, e.days) - (self.depth[e.dir as usize] as i32).min(12) + if e.is_dir { 2 } else { 0 };
                cand.push((s, i as u32));
            }
        }
        let keep = (limit * 20).max(60);
        if cand.len() > keep {
            cand.select_nth_unstable_by(keep, |a, b| b.0.cmp(&a.0));
            cand.truncate(keep);
        }
        let mut out: Vec<FileHit> = cand
            .into_iter()
            .map(|(s, i)| {
                let e = &self.entries[i as usize];
                let path = self.path(e);
                let boost = usage.boost(&path);
                FileHit { name: self.name(e).to_string(), path, is_dir: e.is_dir, days: e.days, score: s + boost }
            })
            .collect();
        out.sort_by(|a, b| b.score.cmp(&a.score).then(a.name.len().cmp(&b.name.len())));
        out.truncate(limit);
        out
    }
}

/// How well a lower-case name answers the query words; None if it does not.
pub fn match_name(n: &str, is_dir: bool, words: &[String]) -> Option<i32> {
    let stem = if is_dir { n } else { n.rsplit_once('.').map(|(a, _)| a).filter(|a| !a.is_empty()).unwrap_or(n) };
    let mut total = i32::MAX;
    for w in words {
        let s = if stem == w.as_str() {
            100
        } else if n.starts_with(w.as_str()) {
            85
        } else if w.len() >= 2 && word_start(n, w) {
            70
        } else if w.len() >= 3 && n.contains(w.as_str()) {
            45
        } else if words.len() == 1 && w.len() >= 4 && n.as_bytes().first() == w.as_bytes().first() && subsequence(n, w) {
            15
        } else {
            return None;
        };
        total = total.min(s);
    }
    Some(if words.len() > 1 { total - 3 } else { total })
}

fn word_start(n: &str, w: &str) -> bool {
    let mut from = 0;
    while let Some(i) = n[from..].find(w) {
        let at = from + i;
        let before = n[..at].chars().next_back();
        if before.map(|c| !c.is_alphanumeric()).unwrap_or(true) {
            return true;
        }
        // camelCase and digits count as word starts too, but names are lower-case here, so look at digits only
        if before.map(|c| c.is_ascii_digit()).unwrap_or(false) {
            return true;
        }
        from = at + w.len().max(1);
        if from >= n.len() {
            break;
        }
    }
    false
}

fn subsequence(n: &str, w: &str) -> bool {
    let mut it = n.chars();
    w.chars().all(|c| it.any(|x| x == c))
}

fn recency(today: u16, days: u16) -> i32 {
    match today.saturating_sub(days) {
        0..=1 => 14,
        2..=7 => 10,
        8..=30 => 5,
        _ => 0,
    }
}

/// What you open from Driftbar, so it comes first next time.
#[derive(Default)]
pub struct Usage {
    map: HashMap<String, (u32, u64)>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Usage {
    fn file() -> PathBuf {
        crate::sys::data_dir().join("usage.txt")
    }

    pub fn load() -> Usage {
        let mut u = Usage::default();
        if let Ok(s) = std::fs::read_to_string(Self::file()) {
            for l in s.lines() {
                let mut p = l.splitn(3, '\t');
                if let (Some(c), Some(t), Some(k)) = (p.next(), p.next(), p.next()) {
                    if let (Ok(c), Ok(t)) = (c.parse(), t.parse()) {
                        u.map.insert(k.to_lowercase(), (c, t));
                    }
                }
            }
        }
        u
    }

    pub fn record(&mut self, key: &str) {
        let e = self.map.entry(key.to_lowercase()).or_insert((0, 0));
        e.0 += 1;
        e.1 = now_secs();
        let mut s = String::new();
        for (k, (c, t)) in &self.map {
            s.push_str(&format!("{}\t{}\t{}\n", c, t, k));
        }
        let _ = std::fs::write(Self::file(), s);
    }

    pub fn boost(&self, key: &str) -> i32 {
        let Some((c, t)) = self.map.get(&key.to_lowercase()) else { return 0 };
        let age = now_secs().saturating_sub(*t);
        let freq = (8.0 * (1.0 + *c as f32).ln()).min(28.0) as i32;
        freq + if age < 86_400 { 8 } else if age < 7 * 86_400 { 4 } else { 0 }
    }

    /// The keys used most, most recent first among equals.
    pub fn top(&self) -> Vec<String> {
        let mut v: Vec<(&String, &(u32, u64))> = self.map.iter().collect();
        v.sort_by(|a, b| (b.1 .0, b.1 .1).cmp(&(a.1 .0, a.1 .1)));
        v.into_iter().map(|(k, _)| k.clone()).collect()
    }
}

impl Shared {
    pub fn new() -> Arc<Shared> {
        Arc::new(Shared {
            index: RwLock::new(Index::default()),
            delta: Mutex::new(Delta::default()),
            count: AtomicUsize::new(0),
            built: Mutex::new(None),
            scanning: AtomicBool::new(false),
            rebuild: AtomicBool::new(false),
            text: crate::content::State::default(),
        })
    }

    pub fn request_rebuild(&self) {
        self.rebuild.store(true, Ordering::Relaxed);
    }

    /// Searches the index and what changed since it was built.
    pub fn search(&self, q: &str, usage: &Usage, limit: usize) -> Vec<FileHit> {
        let mut hits = match self.index.try_read() {
            Ok(ix) => ix.search(q, usage, limit + 8),
            Err(_) => Vec::new(),
        };
        let words: Vec<String> = fold(q).split_whitespace().map(|s| s.to_string()).collect();
        if let Ok(d) = self.delta.lock() {
            let today = today();
            for (path, lname, is_dir, days) in &d.added {
                if let Some(s) = match_name(lname, *is_dir, &words) {
                    if !hits.iter().any(|h| h.path.eq_ignore_ascii_case(path)) {
                        let name = Path::new(path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        hits.push(FileHit { name, path: path.clone(), is_dir: *is_dir, days: *days, score: s + recency(today, *days) + usage.boost(path) });
                    }
                }
            }
            if !d.removed.is_empty() {
                hits.retain(|h| {
                    let l = h.path.to_lowercase();
                    !d.removed.iter().any(|r| l == *r || l.starts_with(&format!("{}\\", r)))
                });
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.name.len().cmp(&b.name.len())));
        hits.truncate(limit);
        hits
    }

    fn swap(&self, ix: Index) {
        self.count.store(ix.len(), Ordering::Relaxed);
        if let Ok(mut w) = self.index.write() {
            *w = ix;
        }
    }
}

fn cache_file() -> PathBuf {
    crate::sys::data_dir().join("index.bin")
}

/// Loads the saved index, then keeps it fresh: a full walk soon after start and
/// every 45 minutes, folder watchers in between.
pub fn start(shared: Arc<Shared>, live: bool) {
    let s = shared.clone();
    std::thread::spawn(move || {
        if let Some(ix) = Index::load(&cache_file()) {
            s.swap(ix);
            if let Ok(m) = std::fs::metadata(cache_file()).and_then(|m| m.modified()) {
                *s.built.lock().unwrap() = Some(m);
            }
        }
        if !live {
            return;
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        // The drives that are being watched; a drive that goes away takes its watcher with it.
        let watched: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let fresh = s.count.load(Ordering::Relaxed) > 0;
        let mut next = Instant::now() + if fresh { Duration::from_secs(20) } else { Duration::from_secs(0) };
        // Walks run at background priority, so they never compete with what you are doing. Only
        // the very first one, with someone waiting to search, goes faster.
        let mut first = !fresh;
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), if first { THREAD_PRIORITY_BELOW_NORMAL } else { THREAD_MODE_BACKGROUND_BEGIN });
        }
        let mut turn = 0u32;
        loop {
            if turn % 10 == 0 {
                let here = self::roots();
                if here != roots {
                    if turn > 0 {
                        next = next.min(Instant::now() + Duration::from_secs(3)); // a drive came or went
                    }
                    for r in here.iter().filter(|r| !pluggable(r)) {
                        if watched.lock().unwrap().insert(r.clone()) {
                            let (r, s2, w) = (r.clone(), s.clone(), watched.clone());
                            std::thread::spawn(move || {
                                watch(&r, s2);
                                w.lock().unwrap().remove(&r);
                            });
                        }
                    }
                    roots = here;
                }
            }
            turn = turn.wrapping_add(1);
            if Instant::now() >= next || s.rebuild.swap(false, Ordering::Relaxed) {
                s.scanning.store(true, Ordering::Relaxed);
                // What changed before the walk is in the new index; what changes during it must be kept.
                let (added, removed): (HashSet<String>, HashSet<String>) = match s.delta.lock() {
                    Ok(d) => (d.added.iter().map(|a| a.0.clone()).collect(), d.removed.clone()),
                    Err(_) => Default::default(),
                };
                if first {
                    // Whole drives can take minutes. Your own files come first and can be found at once.
                    if let Some(home) = home() {
                        let ix = Index::build(&[home]);
                        let _ = ix.save(&cache_file());
                        s.swap(ix);
                        s.text.touch();
                    }
                }
                let ix = Index::build(&roots);
                let _ = ix.save(&cache_file());
                s.swap(ix);
                if first {
                    first = false;
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
                    }
                }
                if let Ok(mut d) = s.delta.lock() {
                    d.added.retain(|a| !added.contains(&a.0));
                    d.removed.retain(|r| !removed.contains(r));
                }
                s.text.touch();
                *s.built.lock().unwrap() = Some(SystemTime::now());
                s.scanning.store(false, Ordering::Relaxed);
                next = Instant::now() + Duration::from_secs(45 * 60);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Builds the index right away on this thread (for `--render`) and saves it.
pub fn build_now(s: &Shared) {
    let ix = Index::build(&roots());
    let _ = ix.save(&cache_file());
    s.swap(ix);
    *s.built.lock().unwrap() = Some(SystemTime::now());
}

/// Watches one root, and everything under it, for files that appear, go or are renamed.
fn watch(root: &Path, s: Arc<Shared>) {
    unsafe {
        let Ok(h) = CreateFileW(
            &HSTRING::from(root.as_os_str()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) else {
            return;
        };
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut got = 0u32;
            let ok = ReadDirectoryChangesW(
                h,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                Some(&mut got),
                None,
                None,
            );
            if ok.is_err() {
                break;
            }
            if got == 0 {
                // Too much changed at once to list; walk everything again soon.
                s.request_rebuild();
                continue;
            }
            let mut off = 0usize;
            loop {
                let info = &*(buf.as_ptr().add(off) as *const FILE_NOTIFY_INFORMATION);
                let len = info.FileNameLength as usize / 2;
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(info.FileName.as_ptr(), len));
                let full = root.join(&name);
                let path = full.to_string_lossy().to_string();
                let lower = path.to_lowercase();
                if !excluded_path(&lower[root.to_string_lossy().len().min(lower.len())..]) {
                    if let Ok(mut d) = s.delta.lock() {
                        match info.Action {
                            FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
                                let meta = std::fs::metadata(&full).ok();
                                let hidden = meta.as_ref().map(|m| m.file_attributes() & 0x6 != 0).unwrap_or(true);
                                if !hidden {
                                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                                    let days = meta.and_then(|m| m.modified().ok()).map(days_of).unwrap_or_else(today);
                                    let lname = full.file_name().map(|n| fold(&n.to_string_lossy())).unwrap_or_default();
                                    d.removed.remove(&lower);
                                    d.added.retain(|a| a.0.to_lowercase() != lower);
                                    if is_dir && info.Action == FILE_ACTION_RENAMED_NEW_NAME {
                                        s.request_rebuild(); // everything inside it has a new path
                                    }
                                    if crate::content::readable(&lname) {
                                        s.text.touch();
                                    }
                                    d.added.push((path, lname, is_dir, days));
                                }
                            }
                            FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => {
                                d.added.retain(|a| a.0.to_lowercase() != lower);
                                d.removed.insert(lower);
                            }
                            _ => {}
                        }
                        if d.added.len() + d.removed.len() > 20_000 {
                            s.request_rebuild();
                        }
                    }
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                off += info.NextEntryOffset as usize;
            }
        }
        let _ = CloseHandle(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(q: &str) -> Vec<String> {
        q.split_whitespace().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matching() {
        assert_eq!(match_name("report.pdf", false, &w("report")), Some(100));
        assert_eq!(match_name("report final.pdf", false, &w("rep")), Some(85));
        assert_eq!(match_name("tax report.pdf", false, &w("re")), Some(70));
        assert_eq!(match_name("myreport.pdf", false, &w("re")), None); // two letters: only word starts
        assert_eq!(match_name("myreport.pdf", false, &w("report")), Some(45));
        assert_eq!(match_name("tax report 2026.xlsx", false, &w("tax 2026")), Some(67));
        assert_eq!(match_name("holiday photos", true, &w("hlphotos")), Some(15));
        assert_eq!(match_name("notes.txt", false, &w("zzz")), None);
    }

    #[test]
    fn letters_of_any_language() {
        assert_eq!(fold("Résumé FINAL.pdf"), "resume final.pdf");
        assert_eq!(fold("Straße Übung Łódź"), "strasse ubung lodz");
        assert_eq!(fold("Cafe\u{301}"), "cafe");
        assert_eq!(fold("ОТЧЁТ.docx"), "отчёт.docx");
        assert_eq!(fold("আমার বাংলা"), "আমার বাংলা");
        let mut ix = Index::default();
        let d = ix.add_dir(r"C:\Users\A", 1);
        for n in ["Résumé.pdf", "ОТЧЁТ за год.docx", "会议记录 2026.txt", "আমার নোট.txt", "ΕΡΓΑΣΙΑ.odt"] {
            ix.add(d, n, false, 0);
        }
        let u = Usage::default();
        for (q, n) in [("resume", "Résumé.pdf"), ("RÉSUMÉ", "Résumé.pdf"), ("отчёт", "ОТЧЁТ за год.docx"), ("记录", "会议记录 2026.txt"), ("নোট", "আমার নোট.txt"), ("εργασ", "ΕΡΓΑΣΙΑ.odt")] {
            let hits = ix.search(q, &u, 5);
            assert_eq!(hits.len(), 1, "{q}");
            assert_eq!(hits[0].name, n);
        }
    }

    #[test]
    fn builds_and_finds() {
        let dir = std::env::temp_dir().join(format!("drix-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Projects").join("node_modules")).unwrap();
        std::fs::write(dir.join("Projects").join("Budget 2026.xlsx"), b"x").unwrap();
        std::fs::write(dir.join("Projects").join("node_modules").join("budget.js"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let ix = Index::build(&[dir.clone()]);
        let u = Usage::default();
        let hits = ix.search("budget", &u, 5);
        assert_eq!(hits.len(), 1, "node_modules is skipped");
        assert!(hits[0].path.ends_with("Budget 2026.xlsx"));
        let saved = dir.join("ix.bin");
        ix.save(&saved).unwrap();
        let back = Index::load(&saved).unwrap();
        assert_eq!(back.len(), ix.len());
        assert_eq!(back.search("notes", &u, 5).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
