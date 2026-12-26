//! Searching inside files.
//!
//! A helper (`driftbar.exe --read-files`) reads the text out of documents and
//! saves it in one file, `text-<time>.bin`. It is a separate, low-priority
//! process because PDF and old Office files are read by Windows' own text
//! filters, and a damaged document can crash or hang one of those: then only
//! the helper goes, and the file that did it is skipped from then on.
//!
//! Driftbar maps that file into memory and looks through it for each search, so
//! the text takes disk space but hardly any memory. Only new and changed files
//! are read again. Files that OneDrive keeps online only are left alone, since
//! reading one would download it.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::IndexServer::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

use crate::index::Shared;

const MAGIC: &[u8; 5] = b"DRTX2";
const MAX_TEXT: usize = 2 * 1024 * 1024; // kept per file
const MAX_TOTAL: usize = 400 * 1024 * 1024;
const MAX_PLAIN: u64 = 8 * 1024 * 1024; // a bigger "text" file is a log or data dump
const MAX_DOC: u64 = 200 * 1024 * 1024;
const PDF_FILTER: GUID = GUID::from_u128(0x6C337B26_3E38_4F98_813B_FBA18BAB64F5);
const STUCK_MS: u64 = 40_000;

#[derive(Clone, Copy, PartialEq)]
enum Reader {
    Plain,
    Html,
    Zip,
    Filter,
}

fn reader(lower_name: &str) -> Option<Reader> {
    let (_, ext) = lower_name.rsplit_once('.')?;
    Some(match ext {
        "txt" | "md" | "csv" | "tsv" | "json" | "ipynb" | "xml" | "yaml" | "yml" | "toml" | "ini" | "srt" | "tex" | "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "cs"
        | "java" | "kt" | "go" | "php" | "rb" | "lua" | "sql" | "css" | "sh" | "ps1" | "bat" | "ino" => Reader::Plain,
        "html" | "htm" => Reader::Html,
        "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp" | "epub" => Reader::Zip,
        "pdf" | "rtf" | "doc" | "xls" | "ppt" => Reader::Filter,
        _ => return None,
    })
}

fn source_code(path: &str) -> bool {
    let low = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    reader(&format!("x.{low}")) == Some(Reader::Plain) && !matches!(low.as_str(), "txt" | "md" | "csv" | "tsv" | "srt" | "tex")
}

/// Is this a kind of file whose text can be searched?
pub fn readable(lower_name: &str) -> bool {
    reader(lower_name).is_some() && !lower_name.starts_with("~$")
}

/// Files and folders whose names start with a dot hold programs' settings, and often
/// passwords and sign-in keys. Their text is never read or kept.
fn private(path: &str) -> bool {
    path.split('\\').any(|p| p.starts_with('.'))
}

// ---------------------------------------------------------------- getting text

/// One space between words, no control characters, no endless tokens (embedded pictures and keys).
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_TEXT));
    for w in s.split(|c: char| c.is_whitespace() || c.is_control()) {
        if w.is_empty() || w.len() > 240 {
            continue;
        }
        if out.len() + w.len() + 1 > MAX_TEXT {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(w.chars().filter(|c| !matches!(c, '\u{AD}' | '\u{FEFF}' | '\u{FFFD}')));
    }
    out
}

fn decode(b: &[u8]) -> Option<String> {
    let wide = |b: &[u8], f: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b.chunks_exact(2).map(|p| f([p[0], p[1]])).collect::<Vec<u16>>());
    if b.starts_with(&[0xFF, 0xFE]) {
        return Some(wide(&b[2..], u16::from_le_bytes));
    }
    if b.starts_with(&[0xFE, 0xFF]) {
        return Some(wide(&b[2..], u16::from_be_bytes));
    }
    if b.iter().take(8192).any(|&c| c == 0) {
        return None; // not text after all
    }
    Some(match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => old_text(b),
    })
}

/// Text from before Unicode is in the code page of the language Windows is set to.
fn old_text(b: &[u8]) -> String {
    use windows::Win32::Globalization::*;
    unsafe {
        let page = match GetACP() {
            65001 => 1252, // set to UTF-8, which this text is not
            p => p,
        };
        let n = MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
        let mut w = vec![0u16; n.max(0) as usize];
        let n = MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut w));
        String::from_utf16_lossy(&w[..n.max(0) as usize])
    }
}

fn entity(e: &str) -> Option<char> {
    Some(match e {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let n = e.strip_prefix('#')?;
            let v = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(v)?
        }
    })
}

/// The words of an XML or HTML page. A tag that starts a new block becomes a space;
/// one inside a word (Word splits words at every change of style) does not.
fn markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len() / 3);
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        push_text(&mut out, &rest[..i]);
        rest = &rest[i..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map(|e| &r[e + 3..]).unwrap_or("");
            continue;
        }
        let Some(end) = rest.find('>') else { return out };
        let tag = &rest[1..end];
        let closed = tag.ends_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
        rest = &rest[end + 1..];
        if !closed && !tag.starts_with('/') && matches!(name.as_str(), "script" | "style" | "w:instrtext" | "w:deltext") {
            let close = format!("</{}", name);
            let at = find_ci(rest.as_bytes(), close.as_bytes(), 0);
            rest = at.map(|a| &rest[a..]).unwrap_or("");
            continue;
        }
        let inline = matches!(
            name.as_str(),
            "b" | "i" | "u" | "a" | "em" | "strong" | "span" | "font" | "sub" | "sup" | "small" | "mark" | "code" | "r" | "t" | "rpr" | "rfont" | "sz" | "color" | "family" | "scheme" | "text:span"
        ) || (name.starts_with("w:") && !matches!(name.as_str(), "w:p" | "w:tab" | "w:br" | "w:tc" | "w:cr"))
            || (name.starts_with("a:") && !matches!(name.as_str(), "a:p" | "a:br"));
        if !inline {
            out.push(' ');
        }
    }
    push_text(&mut out, rest);
    out
}

fn push_text(out: &mut String, mut s: &str) {
    while let Some(i) = s.find('&') {
        out.push_str(&s[..i]);
        s = &s[i..];
        match s[1..].find(';').filter(|&e| e <= 8).and_then(|e| entity(&s[1..1 + e]).map(|c| (c, e))) {
            Some((c, e)) => {
                out.push(c);
                s = &s[e + 2..];
            }
            None => {
                out.push('&');
                s = &s[1..];
            }
        }
    }
    out.push_str(s);
}

/// The parts of a zip whose names pass `want`, unpacked, in name order.
fn unzip(b: &[u8], want: impl Fn(&str) -> bool) -> Option<Vec<(String, Vec<u8>)>> {
    let u16at = |p: usize| Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?) as usize);
    let u32at = |p: usize| Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?) as usize);
    let tail = b.len().saturating_sub(66_000);
    let end = tail + b[tail..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let count = u16at(end + 10)?;
    let mut p = u32at(end + 16)?;
    let mut out = Vec::new();
    let mut total = 0;
    for _ in 0..count {
        if b.get(p..p + 4)? != b"PK\x01\x02" {
            break;
        }
        let (method, packed) = (u16at(p + 10)?, u32at(p + 20)?);
        let (nl, xl, cl) = (u16at(p + 28)?, u16at(p + 30)?, u16at(p + 32)?);
        let local = u32at(p + 42)?;
        let name = String::from_utf8_lossy(b.get(p + 46..p + 46 + nl)?).to_string();
        p += 46 + nl + xl + cl;
        if !want(&name) || total > 64 * 1024 * 1024 {
            continue;
        }
        let at = local + 30 + u16at(local + 26)? + u16at(local + 28)?;
        let data = b.get(at..at.checked_add(packed)?)?;
        let raw = match method {
            0 => data.to_vec(),
            8 => match miniz_oxide::inflate::decompress_to_vec_with_limit(data, 32 * 1024 * 1024) {
                Ok(v) => v,
                Err(_) => continue,
            },
            _ => continue,
        };
        total += raw.len();
        out.push((name, raw));
    }
    // slide2 before slide10
    out.sort_by(|a, b| (a.0.len(), &a.0).cmp(&(b.0.len(), &b.0)));
    Some(out)
}

fn office(b: &[u8]) -> Option<String> {
    let parts = unzip(b, |n| {
        let l = n.to_ascii_lowercase();
        matches!(l.as_str(), "word/document.xml" | "word/footnotes.xml" | "word/comments.xml" | "xl/sharedstrings.xml" | "content.xml")
            || (l.ends_with(".xml") && ["ppt/slides/slide", "ppt/notesslides/", "word/header", "word/footer"].iter().any(|s| l.starts_with(s)))
            || l.ends_with(".xhtml")
            || l.ends_with(".html")
    })?;
    let mut out = String::new();
    for (_, raw) in parts {
        out.push_str(&markup(&String::from_utf8_lossy(&raw)));
        out.push(' ');
        if out.len() > MAX_TEXT * 2 {
            break;
        }
    }
    Some(out)
}

/// Text through the filter Windows has for this kind of file.
fn filtered(path: &Path) -> Option<String> {
    unsafe {
        let name = HSTRING::from(path.as_os_str());
        let f: IFilter = if path.extension().map(|e| e.eq_ignore_ascii_case("pdf")).unwrap_or(false) {
            // LoadIFilter cannot load the PDF filter that comes with Windows: it wants a stream, not a path.
            let f: IFilter = CoCreateInstance(&PDF_FILTER, None, CLSCTX_INPROC_SERVER).ok()?;
            let s = SHCreateStreamOnFileEx(&name, (STGM_READ | STGM_SHARE_DENY_NONE).0, 0, false, None).ok()?;
            f.cast::<IInitializeWithStream>().ok()?.Initialize(&s, STGM_READ.0).ok()?;
            f
        } else {
            let mut raw = std::ptr::null_mut();
            LoadIFilter(&name, None, &mut raw).ok()?;
            if raw.is_null() {
                return None;
            }
            IFilter::from_raw(raw)
        };
        let mut flags = 0u32;
        let init = IFILTER_INIT_CANON_PARAGRAPHS.0 | IFILTER_INIT_HARD_LINE_BREAKS.0 | IFILTER_INIT_CANON_SPACES.0 | IFILTER_INIT_APPLY_INDEX_ATTRIBUTES.0;
        if f.Init(init as u32, &[], &mut flags) < 0 {
            return None;
        }
        let mut out = String::new();
        let mut buf = vec![0u16; 8192];
        for _ in 0..200_000 {
            let mut chunk: STAT_CHUNK = std::mem::zeroed();
            let r = f.GetChunk(&mut chunk);
            if r == FILTER_E_EMBEDDING_UNAVAILABLE.0 || r == FILTER_E_LINK_UNAVAILABLE.0 {
                continue;
            }
            if r < 0 {
                break;
            }
            if chunk.flags.0 & CHUNK_TEXT.0 == 0 {
                continue;
            }
            if chunk.breakType != CHUNK_NO_BREAK {
                out.push(' ');
            }
            loop {
                let mut n = buf.len() as u32 - 1;
                let r = f.GetText(&mut n, PWSTR(buf.as_mut_ptr()));
                if r < 0 {
                    break;
                }
                out.push_str(&String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]));
                if r == FILTER_S_LAST_TEXT.0 || out.len() > MAX_TEXT * 2 {
                    break;
                }
            }
            if out.len() > MAX_TEXT * 2 {
                break;
            }
        }
        Some(out)
    }
}

fn extract(path: &Path, size: u64) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let kind = reader(&name)?;
    let limit = if matches!(kind, Reader::Plain | Reader::Html) { MAX_PLAIN } else { MAX_DOC };
    if size > limit {
        return None;
    }
    let text = match kind {
        Reader::Filter => filtered(path)?,
        _ => {
            let b = std::fs::read(path).ok()?;
            match kind {
                Reader::Plain => decode(&b)?,
                Reader::Html => markup(&decode(&b)?),
                _ => office(&b)?,
            }
        }
    };
    Some(tidy(&text))
}

// ---------------------------------------------------------------- the helper

fn millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn current_file() -> PathBuf {
    crate::sys::data_dir().join("text.cur")
}

/// Saved text files, oldest first.
fn saved() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(crate::sys::data_dir())
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("text-") && n.ends_with(".bin")).unwrap_or(false)).collect())
        .unwrap_or_default();
    v.sort();
    v
}

struct Rec {
    path: String,
    size: u64,
    time: u64,
    text: Vec<u8>,
}

fn write_all(recs: &[Rec]) -> std::io::Result<()> {
    let to = crate::sys::data_dir().join(format!("text-{:015}.bin", millis()));
    let tmp = to.with_extension("tmp");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        f.write_all(MAGIC)?;
        for r in recs {
            f.write_all(&(r.path.len() as u32).to_le_bytes())?;
            f.write_all(r.path.as_bytes())?;
            f.write_all(&r.size.to_le_bytes())?;
            f.write_all(&r.time.to_le_bytes())?;
            f.write_all(&(r.text.len() as u32).to_le_bytes())?;
            f.write_all(&r.text)?;
        }
        f.flush()?;
    }
    std::fs::rename(tmp, to)
}

/// `--read-files`: brings the saved text up to date, then leaves.
pub fn read_files() -> i32 {
    static SINCE: AtomicU64 = AtomicU64::new(0);
    unsafe {
        let _one = CreateMutexW(None, true, w!("Local\\Driftbar.ReadFiles"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return 0;
        }
        // See OneDrive's online-only files for what they are, whatever Windows would tell us by default.
        if let Ok(m) = windows::Win32::System::LibraryLoader::GetModuleHandleW(w!("ntdll.dll")) {
            if let Some(f) = windows::Win32::System::LibraryLoader::GetProcAddress(m, s!("RtlSetProcessPlaceholderCompatibilityMode")) {
                let f: unsafe extern "system" fn(i8) -> i8 = std::mem::transmute(f);
                f(2);
            }
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(2));
        let t = SINCE.load(Ordering::Relaxed);
        if t != 0 && millis().saturating_sub(t) > STUCK_MS {
            std::process::exit(3);
        }
    });

    let mut old: HashMap<String, Rec> = HashMap::new();
    if let Some(t) = saved().last().and_then(|p| TextIndex::open(p)) {
        for d in &t.docs {
            old.insert(d.path.clone(), Rec { path: d.path.clone(), size: d.size, time: d.time, text: t.text(d).to_vec() });
        }
    }
    // The file the last helper died on, if it did.
    let bad = std::fs::read_to_string(current_file()).ok();
    let had = old.len();

    let mut recs: Vec<Rec> = Vec::new();
    let mut fresh = 0usize;
    let mut total = 0usize;
    let mut last_save = Instant::now();
    // Whole drives can take many minutes. The first time, your own documents are read before
    // anything else, and a little faster than the rest.
    let mut done: HashSet<String> = HashSet::new();
    let mut paths: Vec<String> = Vec::new();
    let mut early = 0usize;
    if had == 0 {
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
        }
        if let Some(home) = crate::index::home() {
            paths = crate::index::Index::build(&[home]).files(readable);
            early = paths.len();
            done = paths.iter().map(|p| p.to_lowercase()).collect();
        }
    }
    let mut at = 0usize;
    loop {
        if at == early {
            if !recs.is_empty() {
                let _ = write_all(&recs);
                last_save = Instant::now();
            }
            unsafe {
                let _ = SetPriorityClass(GetCurrentProcess(), PROCESS_MODE_BACKGROUND_BEGIN);
            }
            let rest = crate::index::Index::build(&crate::index::roots()).files(readable);
            paths.extend(rest.into_iter().filter(|p| done.is_empty() || !done.contains(&p.to_lowercase())));
        }
        let Some(path) = paths.get(at).cloned() else { break };
        at += 1;
        if private(&path) {
            continue;
        }
        let p = Path::new(&path);
        let Ok(m) = std::fs::metadata(p) else { continue };
        // Offline, recall-on-open, recall-on-read: the contents are in the cloud.
        if m.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0 || m.len() == 0 {
            continue;
        }
        let (size, time) = (m.len(), m.last_write_time());
        if let Some(r) = old.remove(&path) {
            if r.size == size && r.time == time {
                total += r.text.len();
                recs.push(r);
                continue;
            }
        }
        let mut text = String::new();
        if bad.as_deref() != Some(path.as_str()) && total < MAX_TOTAL {
            let _ = std::fs::write(current_file(), &path);
            SINCE.store(millis(), Ordering::Relaxed);
            text = std::panic::catch_unwind(|| extract(p, size)).ok().flatten().unwrap_or_default();
            SINCE.store(0, Ordering::Relaxed);
        }
        total += text.len();
        fresh += 1;
        recs.push(Rec { path, size, time, text: text.into_bytes() });
        if last_save.elapsed() > Duration::from_secs(30) {
            // Keep what is done so far; the rest of the old records go along until they are checked.
            let n = recs.len();
            recs.extend(old.drain().map(|(_, r)| r));
            let _ = write_all(&recs);
            for r in recs.drain(n..) {
                old.insert(r.path.clone(), r);
            }
            last_save = Instant::now();
        }
    }
    let _ = std::fs::remove_file(current_file());
    if (fresh > 0 || recs.len() != had) && write_all(&recs).is_err() {
        return 4;
    }
    0
}

// ---------------------------------------------------------------- searching

struct Doc {
    path: String,
    size: u64,
    time: u64,
    off: usize,
    len: usize,
}

pub struct TextIndex {
    docs: Vec<Doc>,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

unsafe impl Send for TextIndex {}
unsafe impl Sync for TextIndex {}

impl Drop for TextIndex {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
}

impl TextIndex {
    fn open(path: &Path) -> Option<TextIndex> {
        let f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len() as usize;
        if len < MAGIC.len() {
            return None;
        }
        let view = unsafe {
            let map = CreateFileMappingW(HANDLE(f.as_raw_handle() as _), None, PAGE_READONLY, 0, 0, None).ok()?;
            let v = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
            let _ = CloseHandle(map);
            v
        };
        if view.Value.is_null() {
            return None;
        }
        let mut t = TextIndex { docs: Vec::new(), view, len };
        t.docs = parse(t.bytes())?;
        Some(t)
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }

    fn text(&self, d: &Doc) -> &[u8] {
        &self.bytes()[d.off..d.off + d.len]
    }

    fn with_text(&self) -> usize {
        self.docs.iter().filter(|d| d.len > 0).count()
    }
}

fn parse(b: &[u8]) -> Option<Vec<Doc>> {
    if !b.starts_with(MAGIC) {
        return None;
    }
    let u32at = |p: usize| Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?) as usize);
    let u64at = |p: usize| Some(u64::from_le_bytes(b.get(p..p + 8)?.try_into().ok()?));
    let mut docs = Vec::new();
    let mut p = MAGIC.len();
    while p < b.len() {
        let n = u32at(p)?;
        let path = std::str::from_utf8(b.get(p + 4..p + 4 + n)?).ok()?.to_string();
        p += 4 + n;
        let (size, time, len) = (u64at(p)?, u64at(p + 8)?, u32at(p + 16)?);
        let off = p + 20;
        p = off + len;
        if p > b.len() {
            return None;
        }
        docs.push(Doc { path, size, time, off, len });
    }
    Some(docs)
}

/// Finds `n`, which is in lower case, in `h`, taking capitals and small letters as the same.
fn find_ci(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if n.is_ascii() {
        find_ascii(h, n, from)
    } else {
        find_letters(h, n, from)
    }
}

/// The same for words with letters beyond a to z. A capital that takes another number of
/// bytes than its small letter is not recognised; hardly any do.
fn find_letters(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    let word = std::str::from_utf8(n).ok()?;
    let both: Vec<(String, String)> = word
        .chars()
        .map(|c| {
            let (small, big) = (c.to_string(), c.to_uppercase().collect::<String>());
            if big.len() == small.len() { (small, big) } else { (small.clone(), small) }
        })
        .collect();
    let (a, b) = (both[0].0.as_bytes()[0], both[0].1.as_bytes()[0]);
    let last = h.len().checked_sub(n.len())?;
    let mut i = from;
    while i <= last {
        i += h[i..=last].iter().position(|&c| c == a || c == b)?;
        let mut at = i;
        if both.iter().all(|(s, l)| {
            let ok = h[at..].starts_with(s.as_bytes()) || h[at..].starts_with(l.as_bytes());
            at += s.len();
            ok
        }) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_ascii(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    let first = *n.first()?;
    let last = h.len().checked_sub(n.len())?;
    let mut i = from;
    while i <= last {
        i += h[i..=last].iter().position(|c| c.to_ascii_lowercase() == first)?;
        if h[i..i + n.len()].iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn starts_word(h: &[u8], at: usize) -> bool {
    at == 0 || !(h[at - 1].is_ascii_alphanumeric() || h[at - 1] >= 0x80)
}

/// Finds a word: at the start of a word if it can. Short ones only count there.
fn find_word(h: &[u8], w: &[u8]) -> Option<(usize, bool)> {
    let mut loose = None;
    let mut from = 0;
    while let Some(i) = find_ci(h, w, from) {
        if starts_word(h, i) {
            return Some((i, true));
        }
        loose = loose.or(Some(i));
        from = i + 1;
    }
    loose.filter(|_| w.len() >= 4).map(|i| (i, false))
}

/// A piece of text with the places in it that match, as byte ranges.
#[derive(Clone, Default)]
pub struct Excerpt {
    pub text: String,
    pub marks: Vec<(usize, usize)>,
}

fn excerpt(h: &[u8], at: usize, before: usize, after: usize, words: &[Vec<u8>]) -> Excerpt {
    let mut a = at.saturating_sub(before);
    // Start at a word, and never inside a letter.
    while a > 0 && a < at && h[a - 1] != b' ' {
        a += 1;
    }
    let mut b = (at + after).min(h.len());
    while b < h.len() && h[b] & 0xC0 == 0x80 {
        b += 1;
    }
    let mut text = String::new();
    if a > 0 {
        text.push('…');
    }
    text.push_str(&String::from_utf8_lossy(&h[a..b]));
    if b < h.len() {
        text.push('…');
    }
    let mut marks: Vec<(usize, usize)> = Vec::new();
    for w in words {
        let mut from = 0;
        while let Some(i) = find_ci(text.as_bytes(), w, from) {
            if (w.len() >= 4 || starts_word(text.as_bytes(), i)) && text.is_char_boundary(i) && text.is_char_boundary(i + w.len()) {
                marks.push((i, i + w.len()));
            }
            from = i + w.len();
        }
    }
    Excerpt { text, marks }
}

#[derive(Clone)]
pub struct TextHit {
    pub path: String,
    pub score: i32,
    pub count: usize,
    /// For the row, and for the preview.
    pub line: Excerpt,
    pub more: Excerpt,
}

impl TextHit {
    pub fn still_matches(&self, words: &[String]) -> bool {
        words.iter().all(|w| find_ci(self.more.text.as_bytes(), w.to_lowercase().as_bytes(), 0).is_some())
    }
}

/// Score and place of the best match, if every word is in there.
fn look(h: &[u8], phrase: &[u8], words: &[Vec<u8>]) -> Option<(i32, usize)> {
    // `words` is longest first: the rarest word usually rules a file out soonest.
    let mut score = 40;
    let mut at = None;
    for w in words {
        let (i, start) = find_word(h, w)?;
        if !start {
            score -= 8;
        }
        at = at.or(Some(i));
    }
    if words.len() > 1 {
        if let Some((i, _)) = find_word(h, phrase) {
            return Some((score + 15, i));
        }
    }
    at.map(|i| (score, i))
}

pub fn search(s: &Shared, q: &str, boost: impl Fn(&str) -> i32, stale: impl Fn() -> bool) -> Vec<TextHit> {
    let phrase = q.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().into_bytes();
    if phrase.len() < 3 {
        return Vec::new();
    }
    let mut words: Vec<Vec<u8>> = phrase.split(|c| *c == b' ').map(|w| w.to_vec()).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    words.dedup();
    let guard = s.text.index.read().unwrap();
    let Some(ix) = guard.as_ref() else { return Vec::new() };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) + 11_644_473_600;
    let mut found: Vec<(i32, usize, usize)> = Vec::new();
    for (k, d) in ix.docs.iter().enumerate() {
        if d.len == 0 {
            continue;
        }
        if stale() {
            return Vec::new(); // something newer was typed
        }
        if let Some((score, at)) = look(ix.text(d), &phrase, &words) {
            let days = now.saturating_sub(d.time / 10_000_000) / 86_400;
            let recent = match days {
                0..=1 => 14,
                2..=7 => 10,
                8..=30 => 5,
                _ => 0,
            };
            let code = if source_code(&d.path) { 25 } else { 0 }; // documents first
            found.push((score + recent - code + boost(&d.path), k, at));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<TextHit> = Vec::new();
    for (score, k, at) in found {
        let d = &ix.docs[k];
        if out.len() == 6 {
            break;
        }
        if !Path::new(&d.path).exists() {
            continue; // deleted or moved since it was read
        }
        let h = ix.text(d);
        // Copies of one document (the same text word for word) are worth one row.
        let line = excerpt(h, at, 14, 90, &words);
        let more = excerpt(h, at, 110, 330, &words);
        if out.iter().any(|o| o.more.text == more.text) {
            continue;
        }
        let needle: &[u8] = if h.len() >= at + phrase.len() && find_ci(&h[at..at + phrase.len()], &phrase, 0) == Some(0) { &phrase } else { &words[0] };
        let mut count = 0;
        let mut from = at;
        while let Some(i) = find_ci(h, needle, from) {
            count += 1;
            from = i + needle.len();
            if count == 1000 {
                break;
            }
        }
        out.push(TextHit { path: d.path.clone(), score, count, line, more });
    }
    out
}

// ---------------------------------------------------------------- keeping it current

#[derive(Default)]
pub struct State {
    index: RwLock<Option<TextIndex>>,
    pub on: AtomicBool,
    pub busy: AtomicBool,
    pub count: AtomicUsize,
    touched: AtomicBool,
}

impl State {
    /// Something may have changed; the helper runs again soon.
    pub fn touch(&self) {
        self.touched.store(true, Ordering::Relaxed);
    }
}

/// Uses the newest saved text and deletes the older ones.
pub fn load(s: &Shared) {
    let mut files = saved();
    let mut got = None;
    while let Some(p) = files.pop() {
        match TextIndex::open(&p) {
            Some(t) => {
                got = Some(t);
                break;
            }
            None => {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    s.text.count.store(got.as_ref().map(|t| t.with_text()).unwrap_or(0), Ordering::Relaxed);
    *s.text.index.write().unwrap() = got;
    for p in files {
        let _ = std::fs::remove_file(p);
    }
}

fn forget(s: &Shared) {
    *s.text.index.write().unwrap() = None;
    s.text.count.store(0, Ordering::Relaxed);
    for p in saved() {
        let _ = std::fs::remove_file(p);
    }
    let _ = std::fs::remove_file(current_file());
}

fn run_helper(s: &Shared) {
    let Ok(exe) = std::env::current_exe() else { return };
    // Each run that dies on a damaged file leaves its name behind, and the next one skips it.
    for _ in 0..10 {
        let child = std::process::Command::new(&exe).arg("--read-files").creation_flags(0x0800_0000).spawn();
        let Ok(mut child) = child else { return };
        let mut seen = saved().pop();
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) => {}
                Err(_) => return,
            }
            if !s.text.on.load(Ordering::Relaxed) {
                let _ = child.kill(); // switched off meanwhile
                let _ = child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
            let newest = saved().pop();
            if newest != seen {
                load(s); // part of a long first run
                seen = newest;
            }
        };
        if ok {
            break;
        }
    }
    load(s);
}

pub fn start(s: Arc<Shared>, on: bool) {
    s.text.on.store(on, Ordering::Relaxed);
    std::thread::spawn(move || {
        if on {
            load(&s);
        }
        let mut was_on = on;
        s.text.touch();
        let mut next = Instant::now() + Duration::from_secs(8);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let on = s.text.on.load(Ordering::Relaxed);
            if !on {
                if was_on || !saved().is_empty() {
                    forget(&s);
                }
                was_on = false;
                continue;
            }
            if !was_on {
                was_on = true;
                s.text.touch();
                next = Instant::now();
            }
            if Instant::now() >= next && s.text.touched.swap(false, Ordering::Relaxed) {
                s.text.busy.store(true, Ordering::Relaxed);
                let t = Instant::now();
                run_helper(&s);
                s.text.busy.store(false, Ordering::Relaxed);
                // Never more than a twentieth of the time, however large the drives are.
                next = Instant::now() + (t.elapsed() * 20).max(Duration::from_secs(60));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(q: &str) -> Vec<Vec<u8>> {
        q.split(' ').map(|w| w.as_bytes().to_vec()).collect()
    }

    #[test]
    fn markup_keeps_words_whole() {
        let doc = "<w:p><w:r><w:t>Pho</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>ton &amp; wave</w:t></w:r></w:p><w:p><w:r><w:instrText>PAGE 1</w:instrText><w:t>Next</w:t></w:r></w:p>";
        assert_eq!(tidy(&markup(doc)), "Photon & wave Next");
        assert_eq!(tidy(&markup("<style>p{}</style><h1>Hi</h1><p>a<b>b</b>c &#65;&bogus; <!-- x > y --> d</p>")), "Hi abc A&bogus; d");
    }

    #[test]
    fn finding() {
        let h = b"The Momentum of a photon. momentums; unphoton";
        assert_eq!(find_ci(h, b"momentum", 0), Some(4));
        assert_eq!(find_word(h, b"photon"), Some((18, true)));
        assert_eq!(find_word(h, b"ome"), None, "three letters only count at the start of a word");
        assert_eq!(find_word(h, b"oment"), Some((5, false)));
        assert!(look(h, b"photon momentum", &words("momentum photon")).is_some());
        assert!(look(h, b"photon energy", &words("photon energy")).is_none());
        let (phrase, _) = look(h, b"momentum of", &words("momentum of")).unwrap();
        let (apart, _) = look(h, b"of momentum", &words("momentum of")).unwrap();
        assert!(phrase > apart);
        assert_eq!(find_ci(b"ab", b"abc", 0), None);
    }

    #[test]
    fn capitals_of_any_alphabet() {
        let h = "Годовой ОТЧЁТ. Une ÉTUDE, eine ÜBUNG und 会议记录".as_bytes();
        for w in ["отчёт", "étude", "übung", "годовой", "会议", "记录"] {
            assert!(find_word(h, w.as_bytes()).is_some(), "{w}");
        }
        assert!(find_word(h, "отчёты".as_bytes()).is_none());
        let at = find_ci(h, "étude".as_bytes(), 0).unwrap();
        let e = excerpt(h, at, 10, 20, &words("étude"));
        assert_eq!(&e.text[e.marks[0].0..e.marks[0].1], "ÉTUDE");
    }

    #[test]
    fn excerpts() {
        let h = "আমার সোনার বাংলা, the Golden bengal — é golden end".as_bytes();
        let at = find_ci(h, b"golden", 0).unwrap();
        let e = excerpt(h, at, 10, 20, &words("golden"));
        assert!(e.text.starts_with('…') && e.text.ends_with('…'));
        assert_eq!(&e.text[e.marks[0].0..e.marks[0].1], "Golden");
        for before in 0..h.len() {
            excerpt(h, at, before, before, &words("golden")); // never cuts a letter in half
        }
    }

    #[test]
    fn unpacks_and_decodes() {
        // A zip with one stored and one deflated part.
        let parts = [("word/document.xml", "<w:p><w:t>Hello inside</w:t></w:p>", true), ("skip.bin", "no", false)];
        let (mut z, mut dir) = (Vec::new(), Vec::new());
        for (n, body, pack) in parts {
            let data = if pack { miniz_oxide::deflate::compress_to_vec(body.as_bytes(), 6) } else { body.as_bytes().to_vec() };
            let m = if pack { 8u16 } else { 0 };
            let off = z.len() as u32;
            let mut mid = vec![20, 0, 0, 0];
            mid.extend(m.to_le_bytes());
            mid.extend([0; 8]);
            mid.extend((data.len() as u32).to_le_bytes());
            mid.extend((body.len() as u32).to_le_bytes());
            mid.extend((n.len() as u16).to_le_bytes());
            mid.extend([0, 0]);
            z.extend(b"PK\x03\x04");
            z.extend(&mid);
            z.extend(n.as_bytes());
            z.extend(&data);
            dir.extend(b"PK\x01\x02\x14\x00");
            dir.extend(&mid);
            dir.extend([0; 10]);
            dir.extend(off.to_le_bytes());
            dir.extend(n.as_bytes());
        }
        let at = z.len() as u32;
        z.extend(&dir);
        z.extend(b"PK\x05\x06\0\0\0\0\x02\0\x02\0");
        z.extend((dir.len() as u32).to_le_bytes());
        z.extend(at.to_le_bytes());
        z.extend([0, 0]);
        assert_eq!(tidy(&office(&z).unwrap()), "Hello inside");
        for n in 0..z.len() {
            let _ = office(&z[..n]); // a cut-off file must not crash it
        }
        assert_eq!(decode(b"\xFF\xFEh\0i\0").unwrap(), "hi");
        assert!(decode(b"MZ\0\0").is_none());
        assert!(decode(b"caf\xE9").unwrap().starts_with("caf")); // the last letter depends on the language of Windows
    }

    /// Against this computer's own saved text: cargo test --release speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn speed() {
        let s = Shared::new();
        load(&s);
        for q in ["momentum", "the", "photosynthesis light", "zzqqxx", "electric current"] {
            let mut best = f64::MAX;
            let mut n = 0;
            for _ in 0..5 {
                let t = Instant::now();
                n = search(&s, q, |_| 0, || false).len();
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("SPEED {q}: {n} hits, {best:.1} ms");
        }
    }

    #[test]
    fn dot_files_stay_private() {
        assert!(private(r"C:\Users\A\.tokens.json") && private(r"C:\Users\A\.aws\config.ini"));
        assert!(!private(r"C:\Users\A\notes.v2.txt"));
    }

    #[test]
    fn kinds() {
        assert!(source_code("C:\\a\\B.RS") && !source_code("C:\\a\\b.pdf") && !source_code("C:\\a\\b.txt"));
        assert!(readable("notes.pdf") && readable("a.b.docx") && !readable("~$notes.docx") && !readable("photo.jpg") && !readable("readme"));
    }
}
