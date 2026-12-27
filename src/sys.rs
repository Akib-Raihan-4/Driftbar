//! Small wrappers around what Windows offers: windows, icons, load, sound,
//! time, the clipboard and starting things.

use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::IconHandle;

pub fn hwnd(v: isize) -> HWND {
    HWND(v as *mut _)
}

pub fn key(h: HWND) -> isize {
    h.0 as isize
}

/// A pretend screen, "1366x768@1.25", for pictures and for trying small screens.
#[cfg(feature = "demo")]
fn pretend() -> Option<(i32, i32, f32)> {
    let s = std::env::var("DRIFTBAR_SCREEN").ok()?;
    let (size, k) = s.split_once('@')?;
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?, k.parse().ok()?))
}

/// "C:" on most computers.
pub fn system_drive() -> String {
    std::env::var("SystemDrive").ok().filter(|d| d.len() == 2).unwrap_or_else(|| "C:".into())
}

/// Windows 11 kept the version number 10; its builds start at 22000.
pub fn windows_11() -> bool {
    let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    unsafe { windows::Wdk::System::SystemServices::RtlGetVersion(&mut v).is_ok() && v.dwBuildNumber >= 22000 }
}

/// How large the main screen is in the units everything is laid out in.
pub fn room() -> (f32, f32) {
    let (r, s) = (primary_screen(), scale());
    ((r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s)
}

pub fn scale() -> f32 {
    #[cfg(feature = "demo")]
    if let Some(p) = pretend() {
        return p.2;
    }
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

pub fn work_area() -> RECT {
    #[cfg(feature = "demo")]
    if pretend().is_some() {
        let r = primary_screen();
        return RECT { bottom: r.bottom - (64.0 * scale()) as i32, ..r };
    }
    let mut r = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut RECT as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    r
}

pub fn title(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

pub fn class(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn exe(h: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        if ok {
            Some(String::from_utf16_lossy(&buf[..n as usize]))
        } else {
            None
        }
    }
}

/// Is this a window a person would switch to: visible, unowned, titled, not a tool window, not cloaked?
pub fn is_app_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        if let Ok(owner) = GetWindow(h, GW_OWNER) {
            if !owner.is_invalid() {
                return false;
            }
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        if ex & WS_EX_NOACTIVATE.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
            return false;
        }
        if GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4).is_ok() && cloaked != 0 {
            return false;
        }
        let c = class(h);
        !matches!(c.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow")
    }
}

unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
    let v = &mut *(l.0 as *mut Vec<isize>);
    if is_app_window(h) {
        v.push(key(h));
    }
    TRUE
}

pub fn app_windows() -> Vec<isize> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut v as *mut Vec<isize> as isize));
    }
    v
}

pub fn foreground() -> isize {
    unsafe { key(GetForegroundWindow()) }
}

pub fn is_minimized(h: isize) -> bool {
    unsafe { IsIconic(hwnd(h)).as_bool() }
}

/// Brings a window forward, or minimises it if it is in front already.
pub fn toggle_window(h: isize) {
    unsafe {
        let w = hwnd(h);
        if GetForegroundWindow() == w && !IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_MINIMIZE);
            return;
        }
        focus_window(h);
    }
}

pub fn focus_window(h: isize) {
    unsafe {
        let w = hwnd(h);
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        SwitchToThisWindow(w, true);
        let _ = SetForegroundWindow(w);
    }
}

pub fn close_window(h: isize) {
    unsafe {
        let _ = PostMessageW(hwnd(h), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Where the picture of a file, or of a `shell:` item such as a Store app, is in the system image list.
unsafe fn icon_index(path: &str, flags: SHGFI_FLAGS) -> Option<(usize, i32)> {
    let mut info = SHFILEINFOW::default();
    let size = std::mem::size_of::<SHFILEINFOW>() as u32;
    let list = if path.starts_with("shell:") {
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut pidl, 0, None).ok()?;
        let r = SHGetFileInfoW(PCWSTR(pidl as *const u16), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info), size, SHGFI_PIDL | SHGFI_SYSICONINDEX | flags);
        ILFree(Some(pidl));
        r
    } else {
        SHGetFileInfoW(&HSTRING::from(path), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info), size, SHGFI_SYSICONINDEX | flags)
    };
    if list == 0 {
        None
    } else {
        Some((list, info.iIcon))
    }
}

/// What starts the app a window belongs to, and the name its windows are known by:
/// the program's path, or for a Store app its id.
pub fn app_id(h: isize, exe: Option<&str>) -> (String, String) {
    let exe = exe.unwrap_or("");
    let frame = exe.to_ascii_lowercase().ends_with("applicationframehost.exe");
    let store = unsafe { if frame { window_app(hwnd(h)) } else { process_app(hwnd(h)) } };
    match store {
        Some(id) if id.contains('!') => (id.to_lowercase(), format!("shell:AppsFolder\\{}", id)),
        _ if frame => (String::new(), String::new()),
        _ => (exe.to_lowercase(), exe.to_string()),
    }
}

unsafe fn process_app(h: HWND) -> Option<String> {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    let r = windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId(p, &mut n, PWSTR(buf.as_mut_ptr()));
    let _ = CloseHandle(p);
    if r.0 != 0 || n < 2 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize - 1]))
}

unsafe fn window_app(h: HWND) -> Option<String> {
    use windows::Win32::UI::Shell::PropertiesSystem::*;
    let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };
    let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
    let v = store.GetValue(&key).ok()?;
    BSTR::try_from(&v).ok().map(|s| s.to_string()).filter(|s| !s.is_empty())
}

/// The name Windows shows for a `shell:` item.
pub fn display_name(path: &str) -> String {
    unsafe {
        let item: Result<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(path), None);
        if let Ok(s) = item.and_then(|i| i.GetDisplayName(SIGDN_NORMALDISPLAY)) {
            let out = s.to_string().unwrap_or_default();
            CoTaskMemFree(Some(s.0 as *const _));
            return out;
        }
    }
    path.rsplit('\\').next().unwrap_or("").to_string()
}

/// The apps that came with Windows or from its Store, which have no shortcut: name and id.
pub fn store_apps() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None) else { return out };
        let Ok(all) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        let text = |i: &IShellItem, kind: SIGDN| {
            let s = i.GetDisplayName(kind).ok()?;
            let t = s.to_string().ok();
            CoTaskMemFree(Some(s.0 as *const _));
            t
        };
        loop {
            let mut one = [None];
            if all.Next(&mut one, None).is_err() {
                break;
            }
            let Some(i) = one[0].take() else { break };
            let (Some(name), Some(id)) = (text(&i, SIGDN_NORMALDISPLAY), text(&i, SIGDN_PARENTRELATIVEPARSING)) else { continue };
            // Everything else in there is a shortcut, found on its own; Settings has its pages.
            if id.contains('!') && !name.is_empty() && !name.starts_with("ms-resource:") && !id.to_lowercase().starts_with("windows.immersivecontrolpanel") {
                out.push((name, id));
            }
        }
    }
    out
}

/// The program a shortcut starts, and with what arguments.
pub fn link_target(path: &str) -> Option<(String, String)> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        let (mut exe, mut args) = ([0u16; 1024], [0u16; 1024]);
        link.GetPath(&mut exe, std::ptr::null_mut(), 0).ok()?;
        let _ = link.GetArguments(&mut args);
        Some((text(&exe), text(&args).trim().to_string()))
    }
}

/// The icon Explorer shows for a file, taken from the system image list so a
/// shortcut does not get the little arrow drawn over it.
pub fn file_icon(path: &str) -> Option<IconHandle> {
    unsafe {
        let (list, index) = icon_index(path, SHGFI_LARGEICON)?;
        let icon = windows::Win32::UI::Controls::ImageList_GetIcon(windows::Win32::UI::Controls::HIMAGELIST(list as _), index, windows::Win32::UI::Controls::ILD_TRANSPARENT);
        if icon.is_invalid() {
            None
        } else {
            Some(IconHandle { icon, owned: true })
        }
    }
}

pub fn window_icon(h: isize, exe: Option<&str>) -> Option<IconHandle> {
    let frame_host = exe.map(|e| e.to_ascii_lowercase().ends_with("applicationframehost.exe")).unwrap_or(false);
    if let (Some(e), false) = (exe, frame_host) {
        if let Some(i) = file_icon(e) {
            return Some(i);
        }
    }
    unsafe {
        let w = hwnd(h);
        let mut r = 0usize;
        for kind in [1usize, 2, 0] {
            let mut out = 0usize;
            SendMessageTimeoutW(w, WM_GETICON, WPARAM(kind), LPARAM(0), SMTO_ABORTIFHUNG, 100, Some(&mut out));
            if out != 0 {
                r = out;
                break;
            }
        }
        if r == 0 {
            r = GetClassLongPtrW(w, GCLP_HICON);
        }
        if r != 0 {
            return Some(IconHandle { icon: HICON(r as *mut _), owned: false });
        }
    }
    exe.and_then(file_icon)
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

pub fn cpu_times() -> Option<(u64, u64, u64)> {
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).ok()? };
    Some((ft(i), ft(k), ft(u)))
}

/// Memory in use: fraction, used GB, total GB.
pub fn memory() -> (f32, f64, f64) {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut m);
    }
    let gb = 1024.0 * 1024.0 * 1024.0;
    (m.dwMemoryLoad as f32 / 100.0, (m.ullTotalPhys - m.ullAvailPhys) as f64 / gb, m.ullTotalPhys as f64 / gb)
}

/// The system drive: free GB and fraction used.
pub fn disk() -> Option<(f64, f32)> {
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let drive = HSTRING::from(format!("{}\\", system_drive()));
    unsafe { GetDiskFreeSpaceExW(&drive, Some(&mut avail), Some(&mut total), Some(&mut free)).ok()? };
    if total == 0 {
        return None;
    }
    Some((avail as f64 / (1024.0 * 1024.0 * 1024.0), 1.0 - avail as f32 / total as f32))
}

pub fn tap(vk: u16) {
    unsafe {
        keybd_event(vk as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

thread_local! {
    static ENDPOINT: std::cell::RefCell<Option<(IAudioEndpointVolume, std::time::Instant)>> = const { std::cell::RefCell::new(None) };
}

/// The default speakers' volume control, kept for a few seconds so a drag on the slider stays cheap,
/// then asked for again in case the default device changed.
fn endpoint() -> Option<IAudioEndpointVolume> {
    ENDPOINT.with(|e| {
        let mut e = e.borrow_mut();
        if let Some((v, at)) = e.as_ref() {
            if at.elapsed().as_secs() < 5 {
                return Some(v.clone());
            }
        }
        let v = unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?
        };
        *e = Some((v.clone(), std::time::Instant::now()));
        Some(v)
    })
}

pub fn set_volume(level: f32) -> Option<(f32, bool)> {
    let v = endpoint()?;
    unsafe {
        let level = level.clamp(0.0, 1.0);
        let _ = v.SetMasterVolumeLevelScalar(level, std::ptr::null());
        if level > 0.0 && v.GetMute().ok()?.as_bool() {
            let _ = v.SetMute(false, std::ptr::null());
        }
        Some((level, v.GetMute().ok()?.as_bool()))
    }
}

/// The main screen's full rectangle, in pixels.
pub fn primary_screen() -> RECT {
    #[cfg(feature = "demo")]
    if let Some((w, h, _)) = pretend() {
        return RECT { left: 0, top: 0, right: w, bottom: h };
    }
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
        }
    }
}

/// Current volume (0–1) and whether it is muted.
pub fn volume() -> Option<(f32, bool)> {
    let v = endpoint()?;
    unsafe { Some((v.GetMasterVolumeLevelScalar().ok()?, v.GetMute().ok()?.as_bool())) }
}

pub fn change_volume(delta: f32) -> Option<(f32, bool)> {
    let v = endpoint()?;
    unsafe {
        let now = v.GetMasterVolumeLevelScalar().ok()?;
        let next = (now + delta).clamp(0.0, 1.0);
        let _ = v.SetMasterVolumeLevelScalar(next, std::ptr::null());
        if delta > 0.0 {
            let _ = v.SetMute(false, std::ptr::null());
        }
        Some((next, v.GetMute().ok()?.as_bool()))
    }
}

pub fn toggle_mute() -> Option<(f32, bool)> {
    let v = endpoint()?;
    unsafe {
        let m = v.GetMute().ok()?.as_bool();
        let _ = v.SetMute(!m, std::ptr::null());
        Some((v.GetMasterVolumeLevelScalar().ok()?, !m))
    }
}

pub fn now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

/// The time as Windows is set to show it, without seconds.
pub fn time_text(st: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(st), PCWSTR::null(), Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

pub fn date_text(st: &SYSTEMTIME, pattern: &str) -> String {
    let mut buf = [0u16; 128];
    let p = HSTRING::from(pattern);
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), Some(st), &p, Some(&mut buf), PCWSTR::null()) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

/// First day of the week from the regional settings: 0 = Monday … 6 = Sunday.
pub fn first_weekday() -> u32 {
    let mut buf = [0u16; 4];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut buf)) };
    if n > 1 {
        (buf[0] as u32).saturating_sub('0' as u32).min(6)
    } else {
        0
    }
}

pub fn open(target: &str) {
    unsafe {
        let t = HSTRING::from(target);
        // Control Panel pages have a verb of their own; asking for none uses it.
        let verb = if target.ends_with(".cpl") { PCWSTR::null() } else { w!("open") };
        ShellExecuteW(None, verb, &t, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn set_clipboard(owner: HWND, text: &str) {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(owner).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(mem);
                let _ = SetClipboardData(13, HANDLE(mem.0));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn get_clipboard(owner: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(owner).ok()?;
        let mut out = None;
        if let Ok(h) = GetClipboardData(13) {
            let mem = HGLOBAL(h.0);
            let p = GlobalLock(mem) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(mem);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// Is the window in front covering the whole main screen without a title bar (a game or a video)?
pub fn fullscreen_in_front(own: &[isize]) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || own.contains(&key(fg)) {
            return false;
        }
        let c = class(fg);
        if c == "Progman" || c == "WorkerW" {
            return false;
        }
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        let mut r = RECT::default();
        if style & WS_CAPTION.0 == WS_CAPTION.0 {
            // Some games keep the title bar and push it off the screen. A maximised window is no game.
            let mut o = POINT::default();
            if IsZoomed(fg).as_bool() || GetClientRect(fg, &mut r).is_err() || !ClientToScreen(fg, &mut o).as_bool() {
                return false;
            }
            r = RECT { left: o.x, top: o.y, right: o.x + r.right, bottom: o.y + r.bottom };
        } else if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() || mi.dwFlags & 1 == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APPROVED_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const RUN_NAME: PCWSTR = w!("Driftbar");

/// Whether Driftbar starts with Windows, as far as is known.
pub static AUTOSTART: AtomicBool = AtomicBool::new(false);

/// In the list of programs Windows starts, and not switched off in Task Manager?
fn run_entry() -> bool {
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None).is_err() {
            return false;
        }
        let mut b = [0u8; 12];
        let mut n = b.len() as u32;
        let known = RegGetValueW(HKEY_CURRENT_USER, APPROVED_KEY, RUN_NAME, RRF_RT_REG_BINARY, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)).is_ok();
        !known || b[0] & 1 == 0
    }
}

fn set_run_entry(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let v: Vec<u16> = format!("\"{}\"", exe).encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(v.as_ptr() as *const _), v.len() as u32 * 2);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
        }
    }
}

/// One for each person who uses the computer.
fn task_name() -> BSTR {
    BSTR::from(format!("Driftbar {}", user_name()))
}

fn tasks() -> Result<ITaskFolder> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // no harm if this thread has done it already
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        s.Connect(&none, &none, &none, &none)?;
        s.GetFolder(&BSTR::from("\\"))
    }
}

/// The task as Windows keeps it: for this person only, at sign-in, without delay, also on battery.
fn task_xml(user: &str, exe: &str) -> String {
    let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let (user, exe) = (safe(user), safe(exe));
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Description>Starts Driftbar when you sign in. Switch it off in Driftbar's settings.</Description></RegistrationInfo>
<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority></Settings>
<Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--signin</Arguments></Exec></Actions>
</Task>"#
    )
}

fn add_task() -> Result<()> {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let user = match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{}\\{}", d, user_name()),
        _ => user_name(),
    };
    let none = VARIANT::default();
    unsafe {
        tasks()?.RegisterTask(&task_name(), &BSTR::from(task_xml(&user, &exe)), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)?;
    }
    Ok(())
}

pub fn autostart() -> bool {
    let task = unsafe { tasks().and_then(|f| f.GetTask(&task_name())).and_then(|t| t.Enabled()).map(|b| b.as_bool()).unwrap_or(false) };
    let on = task || run_entry();
    AUTOSTART.store(on, Ordering::Relaxed);
    on
}

/// Programs in the usual list wait until Windows has settled down, often ten seconds or more, with
/// the taskbar in view all that time. A task at sign-in starts at once. Where that is not allowed,
/// the list has to do.
pub fn set_autostart(on: bool) {
    AUTOSTART.store(on, Ordering::Relaxed);
    if on {
        let task = add_task().is_ok();
        set_run_entry(!task);
    } else {
        set_run_entry(false);
        if let Ok(f) = tasks() {
            let _ = unsafe { f.DeleteTask(&task_name(), 0) };
        }
    }
}

/// If the program was moved, Windows must start it from where it is now.
pub fn refresh_autostart() {
    // A copy that is only being tried out does not take the place of the one you use.
    let trial = std::env::var_os("DRIFTBAR_TEST").is_some() || std::env::current_exe().map(|p| p.starts_with(std::env::temp_dir())).unwrap_or(false);
    if autostart() && !trial {
        set_autostart(true);
    }
}
pub fn data_dir() -> std::path::PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let d = std::path::Path::new(&base).join("Driftbar");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn beep() {
    unsafe {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

pub fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// Explorer's 48-pixel icon for a file, for the big pictures in Start and the preview.
pub fn big_icon(path: &str) -> Option<IconHandle> {
    unsafe {
        let Some((_, index)) = icon_index(path, SHGFI_FLAGS(0)) else { return file_icon(path) };
        let list: windows::Win32::UI::Controls::IImageList = match SHGetImageList(SHIL_EXTRALARGE as i32) {
            Ok(l) => l,
            Err(_) => return file_icon(path),
        };
        match list.GetIcon(index, windows::Win32::UI::Controls::ILD_TRANSPARENT.0) {
            Ok(icon) if !icon.is_invalid() => Some(IconHandle { icon, owned: true }),
            _ => file_icon(path),
        }
    }
}

/// A picture of what is in the file (photos, videos, PDFs), as Explorer shows it.
pub fn thumbnail(path: &str) -> Option<HBITMAP> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        f.GetImage(SIZE { cx: 256, cy: 256 }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()
    }
}

/// "PNG File", "Microsoft Word Document", "File folder"…
pub fn type_name(path: &str, is_dir: bool) -> String {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        let r = SHGetFileInfoW(&HSTRING::from(path), attrs, Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES);
        if r == 0 {
            return String::new();
        }
        let n = info.szTypeName.iter().position(|&c| c == 0).unwrap_or(info.szTypeName.len());
        String::from_utf16_lossy(&info.szTypeName[..n])
    }
}

/// A file time (100 ns steps since 1601) as local "27 Dec 2026, 9:41 PM".
pub fn file_time_text(t: u64) -> String {
    unsafe {
        let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        if windows::Win32::System::Time::FileTimeToSystemTime(&ft, &mut utc).is_err() {
            return String::new();
        }
        if windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
        format!("{}, {}", date_text(&local, "d MMM yyyy"), time_text(&local))
    }
}

/// Opens Explorer at the file's folder with the file selected.
pub fn reveal(path: &str) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path)).spawn();
}

pub fn lock() {
    unsafe {
        let _ = windows::Win32::System::Shutdown::LockWorkStation();
    }
}

pub fn sleep() {
    unsafe {
        let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
    }
}

/// "/s" shuts down, "/r" restarts, "/l" signs out.
pub fn shutdown(flag: &str) {
    let mut c = std::process::Command::new("shutdown.exe");
    c.arg(flag);
    if flag != "/l" {
        c.args(["/t", "0"]);
    }
    let _ = c.creation_flags(0x0800_0000).spawn();
}

/// Where the desktop really is; OneDrive often moves it.
pub fn desktop() -> Option<std::path::PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(Into::into)
    }
}

pub fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

/// Brings our own window forward even when another app has the keyboard, by
/// briefly sharing that app's input state, which Windows allows.
pub fn force_foreground(h: HWND) {
    unsafe {
        share_and_raise(h);
        if GetForegroundWindow() != h {
            // Console windows share nothing. But a program that has just sent some input may come
            // forward, so press a key that means nothing.
            crate::keys::tap_unused();
            share_and_raise(h);
        }
    }
}

unsafe fn share_and_raise(h: HWND) {
    {
        let fg = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(fg, None);
        let mine = GetCurrentThreadId();
        let attach = theirs != 0 && theirs != mine;
        if attach {
            let _ = AttachThreadInput(mine, theirs, true);
        }
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(h);
        if attach {
            let _ = AttachThreadInput(mine, theirs, false);
        }
    }
}

pub fn screen_to_client(h: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut p = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(h, &mut p);
    }
    (p.x, p.y)
}
