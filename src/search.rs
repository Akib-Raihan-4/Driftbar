//! What the search finds: apps from the Start menu, open windows, settings,
//! sums, a focus timer and the web.

use std::collections::HashSet;
use std::path::Path;

#[derive(Clone)]
pub struct Link {
    /// As Windows shows it, in its own language.
    pub name: String,
    pub path: String,
    /// The shortcut's file name when that is another one ("Notepad" where Windows says "Editor").
    alias: String,
    /// The program behind it, without folder and `.exe`: "winword", "cmd".
    program: String,
}

#[derive(Clone)]
pub enum Icon {
    Glyph(char),
    File(String),
    Window(isize, Option<String>),
}

#[derive(Clone)]
pub enum Act {
    Open(String),
    Copy(String),
    Timer(f64),
    Window(isize),
}

/// What a result is; results are shown grouped by this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Calc,
    Timer,
    App,
    Window,
    File,
    Folder,
    /// A file with the words inside it.
    Text,
    Setting,
    Web,
}

impl Kind {
    fn order(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Calc => "Calculator",
            Kind::Timer => "Actions",
            Kind::App => "Applications",
            Kind::Window => "Open Windows",
            Kind::File => "Documents",
            Kind::Folder => "Folders",
            Kind::Text => "Inside Files",
            Kind::Setting => "System Settings",
            Kind::Web => "Web",
        }
    }

    fn cap(self) -> usize {
        match self {
            Kind::App => 6,
            Kind::Window => 3,
            Kind::File => 8,
            Kind::Folder => 4,
            Kind::Text => 6,
            Kind::Setting => 5,
            _ => 1,
        }
    }
}

#[derive(Clone)]
pub struct Res {
    pub title: String,
    pub sub: String,
    pub icon: Icon,
    pub act: Act,
    pub score: i32,
    pub kind: Kind,
    pub path: Option<String>,
}

impl Res {
    pub fn key(&self) -> String {
        format!("{:?}|{}|{}", self.kind, self.title, self.path.as_deref().unwrap_or(""))
    }
}

/// Puts results in the order they are shown: the best one first as the top hit
/// (when it is a good match), then each group in turn, a few of each.
pub fn arrange(mut v: Vec<Res>) -> (Vec<Res>, bool) {
    v.sort_by(|a, b| b.score.cmp(&a.score));
    let mut count = [0usize; 9];
    v.retain(|r| {
        let k = r.kind as usize;
        count[k] += 1;
        count[k] <= r.kind.cap()
    });
    // The top hit: an app, window, setting or answer that matches well; a file only when its name is the query.
    let pick = v
        .iter()
        .position(|r| !matches!(r.kind, Kind::File | Kind::Folder | Kind::Text | Kind::Web) && r.score >= 60)
        .or_else(|| v.iter().position(|r| matches!(r.kind, Kind::File | Kind::Folder) && r.score >= 95));
    let top = pick.is_some() && v.len() > 2;
    if let (true, Some(i)) = (top, pick) {
        let r = v.remove(i);
        v.insert(0, r);
    }
    let start = if top { 1 } else { 0 };
    v[start..].sort_by(|a, b| a.kind.order().cmp(&b.kind.order()).then(b.score.cmp(&a.score)));
    (v, top)
}

/// Is this shortcut there to remove a program?
fn uninstaller(name: &str, program: &str) -> bool {
    const WORDS: [&str; 12] = ["uninstall", "deinstall", "desinstal", "disinstall", "avinstall", "afinstall", "odinstal", "удалить", "удаление", "kaldir", "卸载", "アンインストール"];
    let n = crate::index::fold(name);
    WORDS.iter().any(|w| n.contains(w)) || program.starts_with("unins") || program == "uninstall"
}

/// Every app: the shortcuts in the Start menus and on the desktops, and the apps from the Store.
pub fn scan() -> Vec<Link> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let mut roots = Vec::new();
    if let Ok(p) = std::env::var("ProgramData") {
        roots.push(Path::new(&p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(p) = std::env::var("APPDATA") {
        roots.push(Path::new(&p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(p) = crate::sys::desktop() {
        roots.push(p); // may be inside OneDrive
    }
    if let Ok(p) = std::env::var("PUBLIC") {
        roots.push(Path::new(&p).join("Desktop"));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for r in roots {
        walk(&r, 0, &mut out, &mut seen);
    }
    for (name, id) in crate::sys::store_apps() {
        if seen.insert(name.to_lowercase()) {
            out.push(Link { name, path: format!("shell:AppsFolder\\{}", id), alias: String::new(), program: String::new() });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<Link>, seen: &mut HashSet<String>) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, depth + 1, out, seen);
            continue;
        }
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "lnk" | "url" | "appref-ms") {
            continue;
        }
        let stem = p.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
        let path = p.display().to_string();
        let program = match crate::sys::link_target(&path) {
            Some((exe, args)) if args.is_empty() => Path::new(&exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default(),
            _ => String::new(), // with arguments it is one page of a bigger program
        };
        if stem.is_empty() || stem.eq_ignore_ascii_case("desktop") || uninstaller(&stem, &program) {
            continue;
        }
        let name = Some(crate::sys::display_name(&path)).filter(|n| !n.is_empty() && !n.to_lowercase().ends_with(&format!(".{ext}"))).unwrap_or_else(|| stem.clone());
        if seen.insert(name.to_lowercase()) {
            let alias = if stem == name { String::new() } else { stem };
            out.push(Link { name, path, alias, program });
        }
    }
}

impl Link {
    fn score(&self, q: &str) -> Option<i32> {
        let by_name = score(&self.name, q);
        let by_alias = if self.alias.is_empty() { None } else { score(&self.alias, q).filter(|&s| s >= 60) };
        let by_program = if q.len() >= 3 && self.program == q { Some(80) } else { None };
        by_name.max(by_alias).max(by_program)
    }
}

/// How well `name` answers `q` (which has been through `fold`); None if not at all.
pub fn score(name: &str, q: &str) -> Option<i32> {
    let n = crate::index::fold(name);
    if n == q {
        return Some(100);
    }
    if n.starts_with(q) {
        return Some(85);
    }
    let words: Vec<&str> = n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| w.starts_with(q)) {
        return Some(70);
    }
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if q.len() >= 2 && initials.starts_with(q) {
        return Some(60);
    }
    if n.contains(q) {
        return Some(45);
    }
    // Letters in order, with gaps.
    let mut it = n.chars();
    if q.chars().all(|c| it.any(|x| x == c)) && q.len() >= 3 {
        return Some(15);
    }
    None
}

/// Pages of Windows' Settings and a few older tools: name, everyday words for it
/// (phrases between commas), what opens it, and its picture.
const SETTINGS: &[(&str, &str, &str, char)] = &[
    ("Settings", "windows settings,preferences,options", "ms-settings:", '\u{E713}'),
    // System
    ("Display", "screen,resolution,scale,text size,monitor,orientation,refresh rate,hdr,second screen", "ms-settings:display", '\u{E7F4}'),
    ("Night light", "blue light,warm colours,warm colors,eye strain", "ms-settings:nightlight", '\u{E708}'),
    ("Graphics settings", "gpu,graphics card,hardware acceleration,performance per app", "ms-settings:display-advancedgraphics", '\u{E7F4}'),
    ("Sound", "audio,speakers,headphones,volume,output,microphone,no sound", "ms-settings:sound", '\u{E767}'),
    ("App volume and device preferences", "volume mixer,app sound,per app volume", "ms-settings:apps-volume", '\u{E767}'),
    ("Notifications", "notifications and actions,alerts,banners,turn off notifications,popups", "ms-settings:notifications", '\u{EA8F}'),
    ("Focus assist", "do not disturb,quiet hours,silence notifications", "ms-settings:quiethours", '\u{E708}'),
    ("Power & sleep", "sleep,screen off,power,hibernate,turn off screen", "ms-settings:powersleep", '\u{E7E8}'),
    ("Battery", "battery saver,battery usage,charge", "ms-settings:batterysaver", '\u{E83F}'),
    ("Storage", "disk space,free up space,storage sense,temporary files,hard drive,ssd", "ms-settings:storagesense", '\u{EDA2}'),
    ("Multitasking", "snap windows,virtual desktops,alt tab,split screen", "ms-settings:multitasking", '\u{E7C4}'),
    ("Projecting to this PC", "wireless display,miracast,cast,screen mirroring", "ms-settings:project", '\u{EBC6}'),
    ("Clipboard", "clipboard history,copy paste,win v", "ms-settings:clipboard", '\u{E77F}'),
    ("Remote Desktop", "rdp,remote access,connect from another pc", "ms-settings:remotedesktop", '\u{E8AF}'),
    ("About", "pc name,rename this pc,system info,specs,specifications,ram,processor,windows version,device name", "ms-settings:about", '\u{E946}'),
    // Devices
    ("Bluetooth & other devices", "bluetooth,pair,headset,add device,connected devices", "ms-settings:bluetooth", '\u{E702}'),
    ("Printers & scanners", "printer,scanner,print,add printer", "ms-settings:printers", '\u{E749}'),
    ("Mouse", "mouse speed,pointer speed,cursor speed,scroll,sensitivity,primary button", "ms-settings:mousetouchpad", '\u{E962}'),
    ("Typing", "keyboard,autocorrect,spelling,suggestions,typing insights", "ms-settings:typing", '\u{E765}'),
    ("Pen & Windows Ink", "stylus,pen,drawing tablet", "ms-settings:pen", '\u{EDC6}'),
    ("AutoPlay", "usb drive,memory card,autorun", "ms-settings:autoplay", '\u{E88E}'),
    ("USB", "usb problems,usb devices", "ms-settings:usb", '\u{E88E}'),
    // Network
    ("Network status", "network,internet,connection,no internet,network and internet", "ms-settings:network-status", '\u{E774}'),
    ("Wi-Fi", "wifi,wlan,wireless,known networks,wifi password", "ms-settings:network-wifi", '\u{E701}'),
    ("Ethernet", "wired,lan,cable,ip address,dns", "ms-settings:network-ethernet", '\u{E839}'),
    ("VPN", "virtual private network", "ms-settings:network-vpn", '\u{E705}'),
    ("Mobile hotspot", "hotspot,share internet,tethering", "ms-settings:network-mobilehotspot", '\u{E88A}'),
    ("Airplane mode", "flight mode,aeroplane mode", "ms-settings:network-airplanemode", '\u{E709}'),
    ("Proxy", "proxy server", "ms-settings:network-proxy", '\u{E774}'),
    ("Data usage", "data limit,metered", "ms-settings:datausage", '\u{E774}'),
    // Personalisation
    ("Background", "wallpaper,desktop picture,slideshow,change background", "ms-settings:personalization-background", '\u{E91B}'),
    ("Colours", "colors,accent,dark mode,light mode,dark theme,transparency", "ms-settings:colors", '\u{E790}'),
    ("Lock screen", "lock screen picture,screen saver,screensaver,screen timeout", "ms-settings:lockscreen", '\u{EE3F}'),
    ("Themes", "theme,desktop icons,mouse cursor,sounds", "ms-settings:themes", '\u{E771}'),
    ("Fonts", "font,install font,typeface", "ms-settings:fonts", '\u{E8D2}'),
    ("Start menu settings", "start menu,start layout,full screen start", "ms-settings:personalization-start", '\u{E771}'),
    ("Taskbar settings", "taskbar,notification area,system icons,hide taskbar", "ms-settings:taskbar", '\u{E90E}'),
    // Apps
    ("Apps & features", "uninstall,remove program,remove app,installed apps,programs", "ms-settings:appsfeatures", '\u{E71D}'),
    ("Default apps", "default browser,default player,open with,file types,web browser", "ms-settings:defaultapps", '\u{E71D}'),
    ("Startup apps", "startup,start with windows,launch at login,slow startup,boot", "ms-settings:startupapps", '\u{E71D}'),
    ("Optional features", "add a feature,language features,openssh", "ms-settings:optionalfeatures", '\u{E71D}'),
    ("Offline maps", "maps,download maps", "ms-settings:maps", '\u{E707}'),
    ("Video playback", "video quality,hdr video", "ms-settings:videoplayback", '\u{E714}'),
    // Accounts
    ("Your info", "account,profile picture,account picture,microsoft account", "ms-settings:yourinfo", '\u{E77B}'),
    ("Sign-in options", "password,pin,windows hello,fingerprint,face,change password,login", "ms-settings:signinoptions", '\u{E8D7}'),
    ("Email & accounts", "mail account,email,add account", "ms-settings:emailandaccounts", '\u{E715}'),
    ("Family & other users", "add user,new user,child account,guest,other people", "ms-settings:otherusers", '\u{E716}'),
    ("Sync your settings", "sync,backup settings", "ms-settings:sync", '\u{E895}'),
    // Time and language
    ("Date & time", "clock,time zone,timezone,change time,set clock", "ms-settings:dateandtime", '\u{E823}'),
    ("Region", "country,date format,currency,number format", "ms-settings:regionformatting", '\u{E774}'),
    ("Language", "keyboard layout,input language,bangla,add language,display language", "ms-settings:regionlanguage", '\u{E774}'),
    ("Speech", "voice,text to speech,speech language", "ms-settings:speech", '\u{E720}'),
    // Gaming
    ("Game Bar", "xbox game bar,game overlay", "ms-settings:gaming-gamebar", '\u{E7FC}'),
    ("Captures", "screen recording,record screen,game clips,screenshots folder", "ms-settings:gaming-gamedvr", '\u{E714}'),
    ("Game Mode", "gaming,fps,game performance", "ms-settings:gaming-gamemode", '\u{E7FC}'),
    // Ease of access
    ("Make text bigger", "text size,larger text,ease of access,accessibility", "ms-settings:easeofaccess-display", '\u{E776}'),
    ("Mouse pointer", "cursor size,pointer colour,pointer color,bigger cursor", "ms-settings:easeofaccess-mousepointer", '\u{E776}'),
    ("Text cursor", "cursor indicator,cursor thickness", "ms-settings:easeofaccess-cursor", '\u{E776}'),
    ("Magnifier", "zoom,enlarge screen", "ms-settings:easeofaccess-magnifier", '\u{E71E}'),
    ("Colour filters", "color filters,colour blind,color blind,greyscale,grayscale", "ms-settings:easeofaccess-colorfilter", '\u{E790}'),
    ("High contrast", "contrast theme", "ms-settings:easeofaccess-highcontrast", '\u{E776}'),
    ("Narrator", "screen reader,read aloud", "ms-settings:easeofaccess-narrator", '\u{E776}'),
    ("Closed captions", "subtitles,caption style", "ms-settings:easeofaccess-closedcaptioning", '\u{E776}'),
    ("Keyboard accessibility", "sticky keys,filter keys,toggle keys,on-screen keyboard,print screen key", "ms-settings:easeofaccess-keyboard", '\u{E765}'),
    // Privacy
    ("Privacy", "advertising id,tracking,permissions", "ms-settings:privacy", '\u{E72E}'),
    ("Camera privacy", "camera access,webcam,allow camera", "ms-settings:privacy-webcam", '\u{E722}'),
    ("Microphone privacy", "microphone access,mic,allow microphone", "ms-settings:privacy-microphone", '\u{E720}'),
    ("Location privacy", "location,gps,allow location", "ms-settings:privacy-location", '\u{E81D}'),
    ("Diagnostics & feedback", "telemetry,diagnostic data", "ms-settings:privacy-feedback", '\u{E9D9}'),
    ("Background apps", "apps running in background", "ms-settings:privacy-backgroundapps", '\u{E71D}'),
    ("Searching Windows", "windows search,indexing,search index", "ms-settings:cortana-windowssearch", '\u{E721}'),
    // Update and security
    ("Windows Update", "update,check for updates,updates,upgrade", "ms-settings:windowsupdate", '\u{E895}'),
    ("Update history", "installed updates,uninstall update", "ms-settings:windowsupdate-history", '\u{E895}'),
    ("Active hours", "restart time,update restart", "ms-settings:windowsupdate-activehours", '\u{E823}'),
    ("Windows Security", "antivirus,virus,defender,firewall,malware,threat protection", "ms-settings:windowsdefender", '\u{EA18}'),
    ("Backup", "file history,back up files", "ms-settings:backup", '\u{E777}'),
    ("Troubleshoot", "fix problems,troubleshooter,not working", "ms-settings:troubleshoot", '\u{E90F}'),
    ("Recovery", "reset this pc,factory reset,go back,advanced startup,safe mode", "ms-settings:recovery", '\u{E777}'),
    ("Activation", "product key,licence,license,activate windows", "ms-settings:activation", '\u{EB95}'),
    ("Find my device", "lost laptop,lost pc", "ms-settings:findmydevice", '\u{E81D}'),
    ("For developers", "developer mode,developer settings", "ms-settings:developers", '\u{E943}'),
    // Older tools
    ("Task Manager", "processes,end task,kill app,cpu usage,memory usage", "taskmgr", '\u{E9D9}'),
    ("Control Panel", "classic settings,old settings", "control", '\u{E713}'),
    ("Device Manager", "drivers,driver,hardware", "devmgmt.msc", '\u{E772}'),
    ("Disk Management", "partition,format drive,drive letter,volumes", "diskmgmt.msc", '\u{EDA2}'),
    ("Network Connections", "network adapter,adapter settings,change dns", "ncpa.cpl", '\u{E839}'),
    ("Sound devices (classic)", "recording devices,playback devices,sound control panel,stereo mix", "mmsys.cpl", '\u{E767}'),
    ("Power Options", "power plan,high performance,lid,power button", "powercfg.cpl", '\u{E7E8}'),
    ("Programs and Features", "turn windows features on or off,classic uninstall", "appwiz.cpl", '\u{E71D}'),
    ("Mouse Properties", "pointer precision,mouse acceleration,double click speed", "main.cpl", '\u{E962}'),
    ("System Information", "msinfo,bios,motherboard", "msinfo32", '\u{E946}'),
    ("Resource Monitor", "disk activity,network activity", "resmon", '\u{E9D9}'),
    ("Services", "windows services,start service,stop service", "services.msc", '\u{E713}'),
    ("Event Viewer", "crash log,error log,system log", "eventvwr.msc", '\u{E9D9}'),
];

/// How well a settings page answers `q`: by its name, by one of its phrases, or by
/// having all the words somewhere. No guessing from scattered letters: with this
/// many pages, something would always match.
fn setting_score(name: &str, phrases: &str, q: &str) -> Option<i32> {
    let one = |s: &str| score(s, q).filter(|&n| n >= 60 || (n >= 45 && q.chars().count() >= 3));
    let by_name = one(name);
    let by_phrase = phrases.split(',').filter_map(one).max().map(|n| n - 6);
    let all = format!("{} {}", name, phrases).to_lowercase();
    let words: Vec<&str> = all.split(|c: char| !c.is_alphanumeric()).collect();
    let by_words = if q.contains(' ') && q.split_whitespace().all(|w| words.iter().any(|x| x.starts_with(w))) { Some(62) } else { None };
    by_name.max(by_phrase).max(by_words)
}
pub fn query(q: &str, links: &[Link], windows: &[(isize, String, Option<String>)], usage: &crate::index::Usage) -> Vec<Res> {
    let q = q.trim();
    let mut out = Vec::new();
    if q.is_empty() {
        return out;
    }
    let low = crate::index::fold(q);

    if let Some(v) = calc(q) {
        let s = fmt_num(v);
        out.push(Res { title: format!("= {}", s), sub: "Enter copies the answer".into(), icon: Icon::Glyph('\u{E8EF}'), act: Act::Copy(s), score: 1000, kind: Kind::Calc, path: None });
    }

    if let Some(rest) = low.strip_prefix("timer") {
        let m: f64 = rest.trim().trim_end_matches(|c: char| c.is_alphabetic()).trim().parse().unwrap_or(25.0);
        if m > 0.0 && m <= 600.0 {
            out.push(Res { title: format!("Focus timer, {} min", fmt_num(m)), sub: "Starts it in the pill".into(), icon: Icon::Glyph('\u{E916}'), act: Act::Timer(m), score: 900, kind: Kind::Timer, path: None });
        }
    }

    for (h, title, exe) in windows {
        if let Some(s) = score(title, &low) {
            out.push(Res { title: title.clone(), sub: "Open window".into(), icon: Icon::Window(*h, exe.clone()), act: Act::Window(*h), score: s - 8, kind: Kind::Window, path: None });
        }
    }

    for l in links {
        if let Some(s) = l.score(&low) {
            let s = s + 6 + usage.boost(&l.path);
            out.push(Res { title: l.name.clone(), sub: "Application".into(), icon: Icon::File(l.path.clone()), act: Act::Open(l.path.clone()), score: s, kind: Kind::App, path: Some(l.path.clone()) });
        }
    }

    use std::sync::atomic::Ordering::Relaxed;
    let (wifi, battery) = (crate::status::HAS_WIFI.load(Relaxed), crate::status::HAS_BATTERY.load(Relaxed));
    for (name, phrases, uri, glyph) in SETTINGS {
        if (uri.ends_with("network-wifi") && !wifi) || (uri.ends_with("batterysaver") && !battery) {
            continue; // this computer has none, so Windows has no such page
        }
        if let Some(s) = setting_score(name, phrases, &low) {
            out.push(Res { title: name.to_string(), sub: if uri.starts_with("ms-") { "Settings" } else { "Windows tool" }.into(), icon: Icon::Glyph(*glyph), act: Act::Open(uri.to_string()), score: s - 5, kind: Kind::Setting, path: None });
        }
    }



    let url = if q.contains('.') && !q.contains(' ') && !q.chars().all(|c| c.is_ascii_digit() || c == '.') {
        if q.starts_with("http") { q.to_string() } else { format!("https://{}", q) }
    } else {
        format!("https://www.google.com/search?q={}", encode(q))
    };
    let title = if url.contains("google.com/search") { format!("Search the web for \u{201C}{}\u{201D}", q) } else { format!("Open {}", q) };
    out.push(Res { title, sub: "Default browser".into(), icon: Icon::Glyph('\u{E774}'), act: Act::Open(url), score: -1000, kind: Kind::Web, path: None });
    out
}

fn encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{:02X}", b)),
        }
    }
    o
}

pub fn fmt_num(v: f64) -> String {
    if v.fract().abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.8}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// A sum like "12*(3+4)/2" or "2^10"; None unless it has an operator and works out.
pub fn calc(s: &str) -> Option<f64> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).map(|c| match c {
        ',' => '.',
        '×' | 'x' => '*',
        '÷' => '/',
        c => c,
    }).collect();
    if !s.chars().all(|c| c.is_ascii_digit() || "+-*/%^().".contains(c)) {
        return None;
    }
    if !s.chars().any(|c| "+-*/%^".contains(c)) || !s.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut p = Parser { s: s.as_bytes(), i: 0 };
    let v = p.expr()?;
    if p.i != p.s.len() || !v.is_finite() {
        return None;
    }
    Some(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(c) = self.peek() {
            match c {
                b'+' => { self.i += 1; v += self.term()?; }
                b'-' => { self.i += 1; v -= self.term()?; }
                _ => break,
            }
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        while let Some(c) = self.peek() {
            match c {
                b'*' => { self.i += 1; v *= self.power()?; }
                b'/' => { self.i += 1; v /= self.power()?; }
                b'%' => { self.i += 1; v %= self.power()?; }
                _ => break,
            }
        }
        Some(v)
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.unary()?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            let e = self.power()?;
            return Some(b.powf(e));
        }
        Some(b)
    }
    fn unary(&mut self) -> Option<f64> {
        if self.peek() == Some(b'-') {
            self.i += 1;
            return Some(-self.unary()?);
        }
        if self.peek() == Some(b'+') {
            self.i += 1;
        }
        self.atom()
    }
    fn atom(&mut self) -> Option<f64> {
        if self.peek() == Some(b'(') {
            self.i += 1;
            let v = self.expr()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.i += 1;
            return Some(v);
        }
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == b'.' {
                self.i += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        assert_eq!(calc("2+3*4"), Some(14.0));
        assert_eq!(calc("(2+3)*4"), Some(20.0));
        assert_eq!(calc("2^10"), Some(1024.0));
        assert_eq!(calc("-3+5"), Some(2.0));
        assert_eq!(calc("1,5*2"), Some(3.0));
        assert_eq!(calc("42"), None);
        assert_eq!(calc("notepad"), None);
        assert_eq!(calc("2+"), None);
    }

    #[test]
    fn scores() {
        assert!(score("Google Chrome", "chr").unwrap() > score("Google Chrome", "gc").unwrap_or(0) - 100);
        assert_eq!(score("Visual Studio Code", "vsc"), Some(60));
        assert_eq!(score("Notepad", "notepad"), Some(100));
        assert_eq!(score("Notepad", "xyz"), None);
    }

    #[test]
    fn apps_by_any_of_their_names() {
        let l = Link { name: "Éditeur".into(), path: "x.lnk".into(), alias: "Notepad".into(), program: "notepad".into() };
        assert_eq!(l.score("editeur"), Some(100));
        assert_eq!(l.score("notep"), Some(85));
        assert_eq!(l.score("ntpd"), None);
        let l = Link { name: "Command Prompt".into(), path: "x.lnk".into(), alias: String::new(), program: "cmd".into() };
        assert_eq!(l.score("cmd"), Some(80));
        assert!(uninstaller("Désinstaller Foo", "") && uninstaller("Foo entfernen", "unins000") && !uninstaller("Installer", "setup"));
    }

    #[test]
    fn this_computer_has_apps() {
        let v = scan();
        assert!(v.iter().any(|l| l.program == "notepad" || l.program == "cmd" || l.path.starts_with("shell:")), "{} found", v.len());
        assert!(v.iter().all(|l| !l.name.is_empty() && !l.name.ends_with(".lnk")));
    }

    #[test]
    fn settings_by_everyday_words() {
        let best = |q: &str| {
            SETTINGS.iter().rev().filter_map(|s| setting_score(s.0, s.1, q).map(|n| (n, s.0))).max_by_key(|x| x.0).map(|x| x.1)
        };
        for (q, page) in [
            ("dark mode", "Colours"),
            ("uninstall", "Apps & features"),
            ("mouse speed", "Mouse"),
            ("default browser", "Default apps"),
            ("startup", "Startup apps"),
            ("do not disturb", "Focus assist"),
            ("printer", "Printers & scanners"),
            ("time zone", "Date & time"),
            ("factory reset", "Recovery"),
            ("night light", "Night light"),
            ("drivers", "Device Manager"),
            ("speed mouse", "Mouse"),
            ("wallpaper", "Background"),
        ] {
            assert_eq!(best(q), Some(page), "{q}");
        }
        assert_eq!(best("xqzv"), None);
        assert_eq!(best("mscr"), None, "scattered letters are not a match");
        let mut names: Vec<_> = SETTINGS.iter().map(|s| s.0).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), SETTINGS.len());
    }

    fn res(title: &str, kind: Kind, score: i32) -> Res {
        Res { title: title.into(), sub: String::new(), icon: Icon::Glyph(' '), act: Act::Copy(String::new()), score, kind, path: None }
    }

    #[test]
    fn arranging() {
        let v = vec![res("no", Kind::Folder, 100), res("Notepad", Kind::App, 91), res("web", Kind::Web, -1000), res("no.toc", Kind::File, 85)];
        let (out, top) = arrange(v);
        assert!(top);
        assert_eq!(out[0].title, "Notepad", "an app is the top hit over a folder");
        assert_eq!(out.last().unwrap().kind, Kind::Web, "the web comes last");
        let kinds: Vec<Kind> = out.iter().skip(1).map(|r| r.kind).collect();
        assert_eq!(kinds, vec![Kind::File, Kind::Folder, Kind::Web]);
    }

    #[test]
    fn web() {
        assert_eq!(encode("a b&c"), "a+b%26c");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(3.0), "3");
    }
}
