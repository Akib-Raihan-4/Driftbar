//! What the notification area shows: the network, the battery, tray icons and
//! how many notifications wait.
//!
//! Windows' own taskbar goes on keeping its tray while it is hidden, so the
//! icons are read from it: its toolbars are asked for their buttons, and each
//! button leads to a small record with the icon, the window that owns it and
//! the message that window expects when the icon is clicked. All of this runs
//! on its own thread, so a busy Explorer cannot hold the bar up.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Networking::NetworkListManager::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::IconHandle;
use crate::{sys, App};

pub const WM_STATUS: u32 = WM_APP + 6;

pub static HAS_WIFI: AtomicBool = AtomicBool::new(false);
pub static HAS_BATTERY: AtomicBool = AtomicBool::new(false);
/// The network panel is on screen, so traffic is measured every second.
pub static NET_OPEN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Net {
    #[default]
    None,
    Wired { online: bool },
    Wifi { name: String, signal: u32, online: bool },
}

#[derive(Clone, PartialEq, Debug)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    pub minutes: Option<u32>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct TrayIcon {
    pub hwnd: isize,
    uid: u32,
    msg: u32,
    version: u32,
    icon: isize,
    pub tip: String,
    /// What it is remembered by: the program, not the window, which changes every time it starts.
    pub key: String,
    /// Windows shows it on the taskbar itself instead of behind the arrow.
    pub shown: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Status {
    pub net: Net,
    pub battery: Option<Battery>,
    pub tray: Vec<TrayIcon>,
    pub notes: u32,
    pub info: Option<Info>,
}

/// More about the connection in use, for its panel.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Info {
    pub name: String,
    pub adapter: String,
    /// Bits per second.
    pub speed: u64,
    pub ip: String,
    /// Bytes per second.
    pub down: f32,
    pub up: f32,
    pub turn: u32,
}

impl Net {
    pub fn glyph(&self) -> char {
        match self {
            Net::None => '\u{F384}',
            Net::Wired { online: true } => '\u{E839}',
            Net::Wired { online: false } => '\u{F384}',
            Net::Wifi { signal, .. } => match signal {
                0..=25 => '\u{E872}',
                26..=50 => '\u{E873}',
                51..=75 => '\u{E874}',
                _ => '\u{E701}',
            },
        }
    }

    pub fn online(&self) -> bool {
        matches!(self, Net::Wired { online: true } | Net::Wifi { online: true, .. })
    }

    pub fn text(&self) -> String {
        let state = |on: &bool| if *on { "connected" } else { "no internet" };
        match self {
            Net::None => "Not connected".into(),
            Net::Wired { online } => format!("Ethernet, {}", state(online)),
            Net::Wifi { name, signal, online } => format!("{}, {} · signal {}%", name, state(online), signal),
        }
    }
}

impl Battery {
    pub fn glyph(&self) -> char {
        let n = ((self.percent as u32 + 5) / 10).min(10);
        let g = match (self.charging, n) {
            (false, 10) => 0xE83F,
            (false, n) => 0xE850 + n,
            (true, 10) => 0xEA93,
            (true, 9) => 0xE83E,
            (true, n) => 0xE85A + n,
        };
        char::from_u32(g).unwrap_or(' ')
    }

    pub fn text(&self) -> String {
        match (self.charging, self.minutes) {
            (true, _) => format!("{}%, plugged in", self.percent),
            (false, Some(m)) => format!("{}%, about {} h {:02} min left", self.percent, m / 60, m % 60),
            _ => format!("{}% battery", self.percent),
        }
    }
}

impl TrayIcon {
    pub fn id(&self) -> u64 {
        (self.hwnd as u64) << 32 ^ self.uid as u64
    }

    /// Changes whenever the app swaps its icon.
    pub fn picture(&self) -> String {
        format!("n{:x}:{:x}", self.id(), self.icon)
    }

    pub fn load(&self) -> Option<IconHandle> {
        match unsafe { CopyIcon(HICON(self.icon as *mut _)) } {
            Ok(icon) => Some(IconHandle { icon, owned: true }),
            // Some apps throw their icon away once the taskbar has drawn it; use the program's own.
            Err(_) => sys::file_icon(&sys::exe(sys::hwnd(self.hwnd))?),
        }
    }

    /// Tells the app its icon was clicked, the way the taskbar would.
    pub fn press(&self, right: bool, double: bool) -> bool {
        unsafe {
            let h = sys::hwnd(self.hwnd);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid); // so it may bring its window or menu forward
            let p = sys::cursor();
            let send = |m: u32| {
                let (w, l) = if self.version >= 4 {
                    (((p.y as u16 as usize) << 16) | p.x as u16 as usize, (((self.uid & 0xFFFF) << 16) | m) as isize)
                } else {
                    (self.uid as usize, m as isize)
                };
                PostMessageW(h, self.msg, WPARAM(w), LPARAM(l)).is_ok()
            };
            let modern = self.version >= 3;
            send(WM_MOUSEMOVE); // the taskbar passes this on too, and some apps go by it
            if right {
                send(WM_RBUTTONDOWN) && send(WM_RBUTTONUP) && (!modern || send(WM_CONTEXTMENU))
            } else {
                send(if double { WM_LBUTTONDBLCLK } else { WM_LBUTTONDOWN }) && send(WM_LBUTTONUP) && (!modern || double || send(WM_USER))
            }
        }
    }
}

// ---------------------------------------------------------------- reading it

fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    let left = s.BatteryLifeTime;
    Some(Battery { percent: s.BatteryLifePercent, charging: s.ACLineStatus == 1, minutes: if left == u32::MAX { None } else { Some(left / 60) } })
}

/// Windows' Wi-Fi functions, looked up when they are needed: some editions of Windows come
/// without them, and Driftbar should start there all the same.
#[allow(non_snake_case)]
struct Wlan {
    WlanOpenHandle: unsafe extern "system" fn(u32, *const std::ffi::c_void, *mut u32, *mut HANDLE) -> u32,
    WlanEnumInterfaces: unsafe extern "system" fn(HANDLE, *const std::ffi::c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32,
    WlanQueryInterface: unsafe extern "system" fn(HANDLE, *const GUID, WLAN_INTF_OPCODE, *const std::ffi::c_void, *mut u32, *mut *mut std::ffi::c_void, *mut i32) -> u32,
    WlanFreeMemory: unsafe extern "system" fn(*const std::ffi::c_void),
    WlanCloseHandle: unsafe extern "system" fn(HANDLE, *const std::ffi::c_void) -> u32,
}

fn wlan() -> Option<&'static Wlan> {
    use windows::Win32::System::LibraryLoader::*;
    static LIB: std::sync::OnceLock<Option<Wlan>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let m = LoadLibraryExW(w!("wlanapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        macro_rules! get {
            ($n:literal) => {
                std::mem::transmute(GetProcAddress(m, s!($n))?)
            };
        }
        Some(Wlan {
            WlanOpenHandle: get!("WlanOpenHandle"),
            WlanEnumInterfaces: get!("WlanEnumInterfaces"),
            WlanQueryInterface: get!("WlanQueryInterface"),
            WlanFreeMemory: get!("WlanFreeMemory"),
            WlanCloseHandle: get!("WlanCloseHandle"),
        })
    })
    .as_ref()
}

/// The Wi-Fi network in use: name and signal. Err if this computer has no Wi-Fi.
fn wifi() -> std::result::Result<Option<(String, u32)>, ()> {
    let w = wlan().ok_or(())?;
    let none = std::ptr::null();
    unsafe {
        let (mut ver, mut h) = (0u32, HANDLE::default());
        if (w.WlanOpenHandle)(2, none, &mut ver, &mut h) != 0 {
            return Err(());
        }
        let mut list = std::ptr::null_mut();
        let mut out = Err(());
        if (w.WlanEnumInterfaces)(h, none, &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            if n > 0 {
                out = Ok(None);
            }
            for i in items.iter().filter(|i| i.isState == wlan_interface_state_connected) {
                let (mut size, mut data) = (0u32, std::ptr::null_mut());
                if (w.WlanQueryInterface)(h, &i.InterfaceGuid, wlan_intf_opcode_current_connection, none, &mut size, &mut data, std::ptr::null_mut()) == 0 && !data.is_null() {
                    let c = &(*(data as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes;
                    let len = (c.dot11Ssid.uSSIDLength as usize).min(32);
                    out = Ok(Some((String::from_utf8_lossy(&c.dot11Ssid.ucSSID[..len]).to_string(), c.wlanSignalQuality)));
                    (w.WlanFreeMemory)(data);
                }
            }
            (w.WlanFreeMemory)(list as *const _);
        }
        (w.WlanCloseHandle)(h, none);
        out
    }
}

/// Does traffic to the internet leave over Wi-Fi? Only looks at the routing table; sends nothing.
fn route_is_wifi() -> Option<bool> {
    unsafe {
        let mut row = MIB_IF_ROW2::default();
        if GetBestInterface(u32::from_ne_bytes([8, 8, 8, 8]), &mut row.InterfaceIndex) != 0 || GetIfEntry2(&mut row).0 != 0 {
            return None;
        }
        Some(row.Type == 71)
    }
}

fn network(manager: &Option<INetworkListManager>) -> Net {
    let c = manager.as_ref().and_then(|m| unsafe { m.GetConnectivity() }.ok()).map(|c| c.0).unwrap_or(0);
    let online = c & (NLM_CONNECTIVITY_IPV4_INTERNET.0 | NLM_CONNECTIVITY_IPV6_INTERNET.0) != 0;
    let w = wifi();
    HAS_WIFI.store(w.is_ok(), Ordering::Relaxed);
    match w.ok().flatten() {
        Some((name, signal)) if route_is_wifi() != Some(false) => Net::Wifi { name, signal, online },
        _ if c != 0 => Net::Wired { online },
        _ => Net::None,
    }
}

/// Looks up the connection's details and how much went through it since the last look.
/// Nothing is sent: connecting a UDP socket only makes Windows choose the way out.
fn info(manager: &Option<INetworkListManager>, last: &mut Option<(u32, u64, u64, Instant)>, turn: u32) -> Option<Info> {
    unsafe {
        let mut row = MIB_IF_ROW2::default();
        if GetBestInterface(u32::from_ne_bytes([8, 8, 8, 8]), &mut row.InterfaceIndex) != 0 || GetIfEntry2(&mut row).0 != 0 {
            return None;
        }
        let n = row.Description.iter().position(|&c| c == 0).unwrap_or(row.Description.len());
        let ip = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("8.8.8.8:53").and_then(|_| s.local_addr())).map(|a| a.ip().to_string()).unwrap_or_default();
        let name = || -> Option<String> {
            let all = manager.as_ref()?.GetNetworks(NLM_ENUM_NETWORK_CONNECTED).ok()?;
            let mut one = [None];
            let mut got = 0u32;
            all.Next(&mut one, Some(&mut got)).ok()?;
            one[0].take()?.GetName().ok().map(|s| s.to_string())
        };
        let now = (row.InterfaceIndex, row.InOctets, row.OutOctets, Instant::now());
        let (mut down, mut up) = (0.0, 0.0);
        if let Some(l) = last.filter(|l| l.0 == now.0 && l.3.elapsed() < Duration::from_secs(5)) {
            let s = (now.3 - l.3).as_secs_f32().max(0.2);
            down = now.1.saturating_sub(l.1) as f32 / s;
            up = now.2.saturating_sub(l.2) as f32 / s;
        }
        *last = Some(now);
        Some(Info { name: name().unwrap_or_default(), adapter: String::from_utf16_lossy(&row.Description[..n]), speed: row.TransmitLinkSpeed, ip, down, up, turn })
    }
}

/// A look into Explorer's memory, with one page of it to receive answers in. The page is
/// never given back: an answer to a request we stopped waiting for may still arrive there.
struct Explorer {
    pid: u32,
    process: HANDLE,
    page: usize,
}

impl Drop for Explorer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}

impl Explorer {
    fn open(pid: u32) -> Option<Explorer> {
        unsafe {
            let process = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid).ok()?;
            let page = VirtualAllocEx(process, None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
            let e = Explorer { pid, process, page };
            if page == 0 {
                return None;
            }
            Some(e)
        }
    }

    fn read<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        let mut b = [0u8; N];
        unsafe { ReadProcessMemory(self.process, at as *const _, b.as_mut_ptr() as *mut _, N, None).ok()? };
        Some(b)
    }

    fn text(&self, at: usize) -> String {
        if at < 0x10000 {
            return String::new();
        }
        let mut out: Vec<u16> = Vec::new();
        // In small bites, since the text may end just before memory that cannot be read.
        for k in 0..16 {
            let Some(b) = self.read::<32>(at + k * 32) else { break };
            for c in b.chunks_exact(2) {
                match u16::from_le_bytes([c[0], c[1]]) {
                    0 => return String::from_utf16_lossy(&out),
                    c => out.push(c),
                }
            }
        }
        String::from_utf16_lossy(&out)
    }
}

fn ask(h: HWND, m: u32, w: usize, l: usize) -> Option<usize> {
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, m, WPARAM(w), LPARAM(l as isize), SMTO_ABORTIFHUNG, 300, Some(&mut r)) };
    if ok.0 == 0 {
        None
    } else {
        Some(r)
    }
}

fn u64_at(b: &[u8], i: usize) -> usize {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap()) as usize
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

unsafe extern "system" fn child(h: HWND, l: LPARAM) -> BOOL {
    (*(l.0 as *mut Vec<isize>)).push(sys::key(h));
    TRUE
}

fn children(top: HWND) -> Vec<isize> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(top, Some(child), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// The number in "Action Center, 3 new notifications", in whatever language.
fn count_in(s: &str) -> u32 {
    s.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty()).and_then(|p| p.parse().ok()).unwrap_or(0)
}

fn tray(ex: &mut Option<Explorer>) -> Option<(Vec<TrayIcon>, u32)> {
    let mut out: Vec<TrayIcon> = Vec::new();
    let mut notes = 0;
    unsafe {
        let bar = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
        let mut pid = 0;
        GetWindowThreadProcessId(bar, Some(&mut pid));
        if ex.as_ref().map(|e| e.pid) != Some(pid) {
            *ex = Explorer::open(pid); // the first time, or Explorer started again
        }
        let e = ex.as_ref()?;
        let over = FindWindowW(w!("NotifyIconOverflowWindow"), PCWSTR::null()).ok();
        for (top, shown) in [(Some(bar), true), (over, false)] {
            let Some(top) = top else { continue };
            for h in children(top) {
                let h = sys::hwnd(h);
                let class = sys::class(h);
                if class == "TrayButton" {
                    notes = count_in(&sys::title(h));
                }
                let parent = GetParent(h).map(sys::class).unwrap_or_default();
                // The taskbar holds other toolbars too; the tray's sit in one of these.
                if class != "ToolbarWindow32" || !matches!(parent.as_str(), "TrayNotifyWnd" | "SysPager" | "NotifyIconOverflowWindow") {
                    continue;
                }
                let n = ask(h, 0x418, 0, 0)?.min(64); // TB_BUTTONCOUNT
                for i in 0..n {
                    if ask(h, 0x417, i, e.page)? == 0 {
                        continue; // TB_GETBUTTON
                    }
                    let Some(b) = e.read::<32>(e.page) else { continue };
                    let hidden = b[8] & 8 != 0;
                    let Some(d) = e.read::<32>(u64_at(&b, 16)) else { continue };
                    let hwnd = u64_at(&d, 0) as isize;
                    let owner = sys::hwnd(hwnd);
                    // Icons of programs that crashed or were killed stay until the pointer passes them.
                    if hidden || hwnd == 0 || !IsWindow(owner).as_bool() {
                        continue;
                    }
                    // Explorer's own (network, volume, Meet Now) have a place on the bar already.
                    let mut from = 0;
                    GetWindowThreadProcessId(owner, Some(&mut from));
                    if from == pid && sys::class(owner) != "SystemTray_Main" {
                        continue;
                    }
                    let t = TrayIcon { hwnd, uid: u32_at(&d, 8), msg: u32_at(&d, 12), version: u32_at(&d, 20), icon: u64_at(&d, 24) as isize, tip: e.text(u64_at(&b, 24)), key: String::new(), shown };
                    if t.msg != 0 && t.icon != 0 && !out.iter().any(|o| o.id() == t.id()) {
                        out.push(t);
                    }
                }
            }
        }
    }
    name_icons(&mut out);
    Some((out, notes))
}

fn name_icons(v: &mut [TrayIcon]) {
    let mut used: Vec<String> = Vec::new();
    for t in v.iter_mut() {
        let owner = sys::hwnd(t.hwnd);
        let from = sys::exe(owner).unwrap_or_else(|| sys::class(owner)).to_lowercase();
        let from = from.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe");
        // Explorer has several of its own, with fixed numbers.
        let base = if from == "explorer" { format!("tray:explorer#{}", t.uid) } else { format!("tray:{}", from) };
        let n = used.iter().filter(|u| **u == base).count();
        t.key = if n == 0 { base.clone() } else { format!("{}~{}", base, n + 1) };
        used.push(base);
    }
}

pub struct Watch {
    pub now: Arc<Mutex<Status>>,
}

/// Reads everything once, for `--render`, or keeps reading and reports changes.
pub fn start(notify: isize, live: bool) -> Watch {
    let now = Arc::new(Mutex::new(Status::default()));
    let slot = now.clone();
    let run = move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut manager: Option<INetworkListManager> = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok();
        let mut ex = None;
        let mut last = Status::default();
        let mut turn = 0u32;
        let mut traffic = None;
        loop {
            let mut s = last.clone();
            if manager.is_none() && turn % 6 == 5 {
                manager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok(); // not ready early in signing in
            }
            if turn % 3 == 0 {
                s.net = network(&manager);
                s.battery = battery();
                HAS_BATTERY.store(s.battery.is_some(), Ordering::Relaxed);
            }
            let open = NET_OPEN.load(Ordering::Relaxed);
            if open || s.info.is_none() {
                s.info = info(&manager, &mut traffic, turn);
            }
            // If Explorer does not answer, keep what was there.
            if let Some((t, n)) = tray(&mut ex) {
                s.tray = t;
                s.notes = n;
            }
            if s != last {
                *slot.lock().unwrap() = s.clone();
                last = s;
                if live {
                    let _ = PostMessageW(sys::hwnd(notify), WM_STATUS, WPARAM(0), LPARAM(0));
                }
            }
            if !live {
                break;
            }
            turn += 1;
            for k in 0..6 {
                std::thread::sleep(Duration::from_millis(250));
                if NET_OPEN.load(Ordering::Relaxed) && (!open || k == 3) {
                    break;
                }
            }
        }
    };
    let t = std::thread::spawn(run);
    if !live {
        let _ = t.join();
    }
    Watch { now }
}

// ---------------------------------------------------------------- the panel behind the arrow

impl App {
    /// Something in the notification area changed.
    pub fn status_changed(&mut self) {
        let new = self.watch.now.lock().unwrap().clone();
        for old in &self.bar.status.tray {
            if !new.tray.iter().any(|t| t.picture() == old.picture()) {
                self.bar.surf.forget(&old.picture());
                self.panel.surf.forget(&old.picture());
                self.ghost.forget(&old.picture());
            }
        }
        let more = new.info.as_ref().map(|i| i.turn) != self.bar.status.info.as_ref().map(|i| i.turn);
        self.bar.status = new;
        if more && NET_OPEN.load(Ordering::Relaxed) {
            self.note_traffic();
        }
        if !self.bar.own_order && self.drag.is_none() {
            self.bar.order = self.bar.first_order();
        }
        self.count_notes();
        self.dirty = true;
    }

    pub fn press_tray(&mut self, id: u64, right: bool) {
        let Some(t) = self.bar.status.tray.iter().find(|t| t.id() == id).cloned() else { return };
        if !right && self.put_away(id) {
            return;
        }
        let soon = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        if !right {
            self.follow_start(id, t.hwnd);
        }
        let double = !right && matches!(self.tray_last, Some((i, at)) if i == id && at.elapsed() < soon);
        self.tray_last = if right || double { None } else { Some((id, Instant::now())) };
        if !t.press(right, double) {
            self.note = Some(("Windows won't allow that one".into(), Instant::now())); // it runs as administrator
        }
    }
}

pub fn one_line(tip: &str) -> String {
    tip.split(['\r', '\n']).map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting() {
        assert_eq!(count_in("Action Center, 3 new notifications"), 3);
        assert_eq!(count_in("Action Center, no new notifications"), 0);
        assert_eq!(count_in("12 neue Benachrichtigungen"), 12);
    }

    #[test]
    fn battery_pictures() {
        let b = |percent, charging| Battery { percent, charging, minutes: Some(125) };
        assert_eq!(b(100, false).glyph(), '\u{E83F}');
        assert_eq!(b(50, false).glyph(), '\u{E855}');
        assert_eq!(b(3, false).glyph(), '\u{E850}');
        assert_eq!(b(88, true).glyph(), '\u{E83E}');
        assert_eq!(b(50, false).text(), "50%, about 2 h 05 min left");
    }

    #[test]
    fn tips() {
        assert_eq!(one_line("OneDrive - Personal\r\nBacked up and synced"), "OneDrive - Personal · Backed up and synced");
        assert_eq!(Net::Wired { online: true }.text(), "Ethernet, connected");
        assert!(!Net::Wired { online: false }.online());
    }
}
