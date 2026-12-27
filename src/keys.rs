//! Keys: the search shortcut, and the Windows key.
//!
//! A tap of the Windows key on its own opens Driftbar's Start. Windows opens its
//! own Start menu when the key goes up with nothing pressed in between, so on
//! such a tap Driftbar holds back the key-up, sends an unused key and then the
//! key-up: to Windows it looks like a shortcut was pressed, and its menu stays
//! shut. Win+E, Win+D, Win+Shift+S and every other Win shortcut pass straight
//! through, untouched.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_WINKEY: u32 = WM_APP + 4;

static NOTIFY: AtomicIsize = AtomicIsize::new(0);
pub static ENABLED: AtomicBool = AtomicBool::new(false);
pub static RECORDING: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static COMBO: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(0);

const OURS: usize = 0x4452_4946; // marks the keys sent from here
const MASK: u16 = 0xE8; // a key code Windows leaves unassigned

pub const MOD_ALT_: u32 = 1;
pub const MOD_CTRL_: u32 = 2;
pub const MOD_SHIFT_: u32 = 4;
pub const MOD_WIN_: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Default for Hotkey {
    fn default() -> Hotkey {
        Hotkey { mods: MOD_ALT_, vk: 0x20 }
    }
}

impl Hotkey {
    pub fn parse(s: &str) -> Option<Hotkey> {
        let (m, v) = s.trim().split_once(',')?;
        let hk = Hotkey { mods: m.trim().parse().ok()?, vk: v.trim().parse().ok()? };
        (hk.vk != 0).then_some(hk)
    }

    pub fn store(&self) -> String {
        format!("{},{}", self.mods, self.vk)
    }

    pub fn name(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (bit, n) in [(MOD_CTRL_, "Ctrl"), (MOD_ALT_, "Alt"), (MOD_SHIFT_, "Shift"), (MOD_WIN_, "Win")] {
            if self.mods & bit != 0 {
                parts.push(n.into());
            }
        }
        parts.push(key_name(self.vk));
        parts.join("+")
    }

    /// The modifier keys held down right now, as RegisterHotKey wants them.
    pub fn held_mods() -> u32 {
        let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
        let mut m = 0;
        if down(VK_CONTROL) {
            m |= MOD_CTRL_;
        }
        if down(VK_MENU) {
            m |= MOD_ALT_;
        }
        if down(VK_SHIFT) {
            m |= MOD_SHIFT_;
        }
        if down(VK_LWIN) || down(VK_RWIN) {
            m |= MOD_WIN_;
        }
        m
    }

    pub fn register(&self, h: HWND) -> bool {
        unsafe { RegisterHotKey(h, 1, HOT_KEY_MODIFIERS(self.mods | MOD_NOREPEAT.0), self.vk).is_ok() }
    }
}

pub fn unregister(h: HWND) {
    unsafe {
        let _ = UnregisterHotKey(h, 1);
    }
}

pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

pub fn key_name(vk: u32) -> String {
    let fixed = match vk {
        0x20 => "Space",
        0x0D => "Enter",
        0x09 => "Tab",
        0x08 => "Backspace",
        0x1B => "Esc",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2D => "Insert",
        0x2E => "Delete",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0xC0 => "`",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(|c| c.to_string()).unwrap_or_default(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        _ => unsafe {
            let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            let mut buf = [0u16; 64];
            let n = GetKeyNameTextW((sc << 16) as i32, &mut buf);
            if n > 0 {
                String::from_utf16_lossy(&buf[..n as usize])
            } else {
                format!("Key {}", vk)
            }
        },
    }
}

fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: OURS },
        },
    }
}

/// Presses a key that does nothing anywhere.
pub fn tap_unused() {
    unsafe {
        SendInput(&[key_input(MASK, false), key_input(MASK, true)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Is this press of the Windows key a new one, or the key repeating while it is held? The key-up
/// can get lost (Win+L locks the screen before it comes), so an old press must not count forever.
fn new_press(was_down: bool, held: bool, since_last: u32) -> bool {
    !was_down || !held || since_last > 1500
}

fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && ENABLED.load(Ordering::Relaxed) {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        // The tests press keys through SendInput; only the build for them listens to those.
        let injected = if cfg!(feature = "demo") { k.dwExtraInfo == OURS } else { k.flags.0 & LLKHF_INJECTED.0 != 0 };
        let msg = w.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_win = k.vkCode == VK_LWIN.0 as u32 || k.vkCode == VK_RWIN.0 as u32;
        if !injected {
            if is_win {
                if down {
                    let since = k.time.wrapping_sub(LAST.swap(k.time, Ordering::Relaxed));
                    if new_press(WIN_DOWN.swap(true, Ordering::Relaxed), held(VIRTUAL_KEY(k.vkCode as u16)), since) {
                        COMBO.store(false, Ordering::Relaxed);
                    }
                } else if WIN_DOWN.swap(false, Ordering::Relaxed) && !COMBO.load(Ordering::Relaxed) && !RECORDING.load(Ordering::Relaxed) {
                    // A tap on its own: hide it from Windows, then tell the bar.
                    let inputs = [key_input(MASK, false), key_input(MASK, true), key_input(k.vkCode as u16, true)];
                    SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                    let _ = PostMessageW(HWND(NOTIFY.load(Ordering::Relaxed) as *mut _), WM_WINKEY, WPARAM(0), LPARAM(0));
                    return LRESULT(1);
                }
            } else if down && WIN_DOWN.load(Ordering::Relaxed) {
                COMBO.store(true, Ordering::Relaxed);
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}

/// Starts listening for the Windows key; `ENABLED` decides whether a tap is taken.
///
/// Every key pressed anywhere waits for the hook, and Windows quietly drops a hook that is slow.
/// So it has a thread of its own that does nothing else, and is put in place afresh now and then.
pub fn install(notify: HWND) {
    NOTIFY.store(notify.0 as isize, Ordering::Relaxed);
    std::thread::spawn(|| unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let inst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let mut now = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), inst, 0);
        SetTimer(None, 0, 60_000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_TIMER && !held(VK_LWIN) && !held(VK_RWIN) {
                let next = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), inst, 0);
                if next.is_ok() {
                    if let Ok(old) = std::mem::replace(&mut now, next) {
                        let _ = UnhookWindowsHookEx(old);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses() {
        assert!(new_press(false, false, 99_999));
        assert!(!new_press(true, true, 33)); // held down, repeating
        assert!(!new_press(true, true, 1000)); // the longest wait before the first repeat
        assert!(new_press(true, false, 200)); // its key-up was lost
        assert!(new_press(true, true, 8000)); // the same, after Win+L
    }

    #[test]
    fn names_and_storage() {
        assert_eq!(Hotkey::default().name(), "Alt+Space");
        let hk = Hotkey { mods: MOD_CTRL_ | MOD_SHIFT_, vk: 0x4B };
        assert_eq!(hk.name(), "Ctrl+Shift+K");
        assert_eq!(Hotkey::parse(&hk.store()), Some(hk));
        assert_eq!(Hotkey::parse("garbage"), None);
        assert_eq!(Hotkey { mods: MOD_WIN_, vk: 0x71 }.name(), "Win+F2");
    }
}
