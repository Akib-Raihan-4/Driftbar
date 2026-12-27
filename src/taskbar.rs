//! Hiding the Windows taskbar, and making sure it always comes back.
//!
//! - Before hiding, the taskbar's auto-hide setting is written to taskbar.txt.
//!   While that file exists there is something to put back.
//! - A guard process, started through a short-lived middle process so that
//!   "End process tree" does not reach it, waits for Driftbar to end and puts
//!   the taskbar back if Driftbar did not.
//! - `driftbar --restore` does it by hand.
//! - When you sign out with Driftbar set to start with Windows, the taskbar stays on auto-hide.
//!   So at the next sign-in it does not show before Driftbar does, and if Driftbar is gone by
//!   then, it still comes up when the pointer touches the edge of the screen.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::sys;

/// Whether the taskbar is meant to be hidden right now.
pub static AWAY: AtomicBool = AtomicBool::new(false);

/// One at a time: whoever hides the taskbar second must not note down what the first has set.
static TURN: Mutex<()> = Mutex::new(());

pub fn state_file() -> PathBuf {
    sys::data_dir().join("taskbar.txt")
}

unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
    let v = &mut *(l.0 as *mut Vec<isize>);
    if sys::class(h) == "Shell_SecondaryTrayWnd" {
        v.push(sys::key(h));
    }
    TRUE
}

/// The main taskbar first, then those on other screens.
pub fn trays() -> Vec<HWND> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        if let Ok(h) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            v.push(sys::key(h));
        }
        let _ = EnumWindows(Some(collect), LPARAM(&mut v as *mut Vec<isize> as isize));
    }
    v.into_iter().map(sys::hwnd).collect()
}

fn appbar_data(h: HWND) -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: h, ..Default::default() }
}

fn autohide(tray: HWND) -> bool {
    let mut d = appbar_data(tray);
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut d) & ABS_AUTOHIDE as usize != 0 }
}

fn set_autohide(tray: HWND, on: bool) {
    let mut d = appbar_data(tray);
    d.lParam = LPARAM(if on { ABS_AUTOHIDE } else { ABS_ALWAYSONTOP } as isize);
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut d);
    }
}

pub fn hide() {
    AWAY.store(true, Ordering::Relaxed);
    let _turn = TURN.lock();
    let t = trays();
    let Some(&main) = t.first() else { return };
    if !state_file().exists() {
        let was = autohide(main);
        let _ = std::fs::write(state_file(), format!("autohide={}\n", was as u8));
    }
    // Auto-hide gives the strip the taskbar kept back to the desktop; Driftbar then keeps back its own.
    set_autohide(main, true);
    for h in t {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

/// Explorer shows its taskbar again now and then (Start, a restart); hide it again.
pub fn ensure_hidden() {
    for h in trays() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// Windows shows its taskbar in the middle of signing in, whenever it gets to it. For the first
/// while, this takes it away again within a frame or so, however busy the rest of Driftbar is.
pub fn hide_from_the_start() {
    AWAY.store(true, Ordering::Relaxed);
    std::thread::spawn(|| {
        let since = std::time::Instant::now();
        while since.elapsed().as_secs() < 40 {
            {
                let _turn = TURN.lock(); // not while it is being put back
                if AWAY.load(Ordering::Relaxed) {
                    trays().into_iter().for_each(hide_if_shown);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    });
}

/// Does not wait for Explorer, which may still be starting.
pub fn hide_if_shown(h: HWND) {
    unsafe {
        if IsWindowVisible(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
}

/// Windows is signing out or shutting down.
pub fn session_ends() {
    if !(AWAY.load(Ordering::Relaxed) && sys::AUTOSTART.load(Ordering::Relaxed)) {
        restore(false);
    }
}

/// Puts the taskbar back as it was. Does nothing unless taskbar.txt exists, or `force`.
pub fn restore(force: bool) {
    AWAY.store(false, Ordering::Relaxed);
    let _turn = TURN.lock();
    let saved = std::fs::read_to_string(state_file()).ok();
    if saved.is_none() && !force {
        return;
    }
    let was_autohide = saved.map(|s| s.contains("autohide=1")).unwrap_or(false);
    let t = trays();
    for h in &t {
        unsafe {
            let _ = ShowWindow(*h, SW_SHOWNA);
        }
    }
    if let Some(&main) = t.first() {
        set_autohide(main, was_autohide);
    }
    // Explorer may only now get round to hiding it, as it was asked a moment before.
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(40));
        for h in &t {
            unsafe {
                if !IsWindowVisible(*h).as_bool() {
                    let _ = ShowWindow(*h, SW_SHOWNA);
                }
            }
        }
    }
    if !t.is_empty() {
        let _ = std::fs::remove_file(state_file());
    }
}

pub fn appbar_add(h: HWND, callback: u32) {
    let mut d = appbar_data(h);
    d.uCallbackMessage = callback;
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut d);
    }
}

/// Keeps back `height` pixels at the bottom of `screen`, so maximised windows end above the bar.
pub fn appbar_reserve(h: HWND, screen: RECT, height: i32) {
    let mut d = appbar_data(h);
    d.uEdge = ABE_BOTTOM;
    d.rc = RECT { left: screen.left, right: screen.right, top: screen.bottom - height, bottom: screen.bottom };
    unsafe {
        SHAppBarMessage(ABM_QUERYPOS, &mut d);
        d.rc.top = d.rc.bottom - height;
        SHAppBarMessage(ABM_SETPOS, &mut d);
    }
}

pub fn appbar_remove(h: HWND) {
    let mut d = appbar_data(h);
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut d);
    }
}

const DETACHED: u32 = 0x0000_0008 | 0x0000_0200; // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
const BREAKAWAY: u32 = 0x0100_0000; // CREATE_BREAKAWAY_FROM_JOB

pub fn spawn(args: &[String]) {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(&exe);
    c.args(args);
    if c.creation_flags(DETACHED | BREAKAWAY).spawn().is_err() {
        let mut c = std::process::Command::new(&exe);
        c.args(args);
        let _ = c.creation_flags(DETACHED).spawn();
    }
}

pub fn spawn_guard() {
    spawn(&["--guard-launch".into(), std::process::id().to_string()]);
}

pub fn guard_launch(pid: &str) {
    spawn(&["--guard".into(), pid.to_string()]);
}

/// Waits for Driftbar to end. If it left the taskbar hidden, puts it back, and
/// starts Driftbar again if it crashed after running for a while.
pub fn guard(pid: u32) {
    let started = std::time::Instant::now();
    let mut code = 0u32;
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_ACCESS_RIGHTS(0x0010_0000) | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        WaitForSingleObject(p, INFINITE);
        let _ = GetExitCodeProcess(p, &mut code);
        let _ = CloseHandle(p);
        if GetSystemMetrics(SM_SHUTTINGDOWN) != 0 {
            return; // left as it is on purpose, see session_ends
        }
    }
    if !state_file().exists() {
        return; // ended properly
    }
    // Explorer may be restarting; keep trying for a while.
    for _ in 0..600 {
        if !trays().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    restore(false);
    let crashed = code == 101 || code >= 0xC000_0000;
    if crashed && started.elapsed().as_secs() > 60 {
        spawn(&[]);
    }
}
