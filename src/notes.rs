//! The notifications Windows keeps, read with Windows' notification listener.
//! They stay on this computer and are not written down anywhere; only the
//! numbers of those already seen are, so the bell knows which are new.

use std::collections::HashSet;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;

use crate::sys;

pub const WM_NOTES: u32 = WM_APP + 8;

#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    /// What starts the app that sent it.
    pub launch: String,
    pub title: String,
    pub body: String,
    /// In 100 ns steps since 1601.
    pub time: i64,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    /// Windows lets us read them.
    pub ok: bool,
    /// Newest first.
    pub list: Vec<Note>,
}

pub enum Cmd {
    Look,
    Remove(u32),
    Clear,
}

pub struct Link {
    pub now: Arc<Mutex<State>>,
    tx: mpsc::Sender<Cmd>,
}

impl Link {
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

fn read(l: &UserNotificationListener) -> Result<State> {
    if l.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Ok(State::default());
    }
    let mut list = Vec::new();
    for n in l.GetNotificationsAsync(NotificationKinds::Toast)?.get()? {
        let one = || -> Result<Note> {
            let mut text: Vec<String> = Vec::new();
            for t in n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()? {
                let t = crate::status::one_line(&t.Text()?.to_string());
                if !t.is_empty() {
                    text.push(t);
                }
            }
            let info = n.AppInfo();
            let app = info.as_ref().ok().and_then(|i| i.DisplayInfo().ok()?.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
            let id = info.ok().and_then(|i| i.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default();
            let title = if text.is_empty() { String::new() } else { text.remove(0) };
            Ok(Note {
                id: n.Id()?,
                app: if app.is_empty() { "Notification".into() } else { app },
                launch: if id.is_empty() { String::new() } else { format!("shell:AppsFolder\\{}", id) },
                title,
                body: text.join(" "),
                time: n.CreationTime()?.UniversalTime,
            })
        };
        if let Ok(n) = one() {
            list.push(n);
        }
    }
    list.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(State { ok: true, list })
}

pub fn start(notify: isize, live: bool) -> Link {
    let (tx, rx) = mpsc::channel::<Cmd>();
    let now = Arc::new(Mutex::new(State::default()));
    let slot = now.clone();
    let t = std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // Early in signing in, Windows may not be ready to answer yet.
        let mut tries = 0;
        let l = loop {
            match UserNotificationListener::Current() {
                Ok(l) => break l,
                Err(_) if live && tries < 60 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_secs(2));
                }
                Err(_) => return,
            }
        };
        loop {
            // If one look fails, what was there stays until the next.
            if let Ok(s) = read(&l) {
                let mut now = slot.lock().unwrap();
                if *now != s {
                    *now = s;
                    drop(now);
                    unsafe {
                        let _ = PostMessageW(sys::hwnd(notify), WM_NOTES, WPARAM(0), LPARAM(0));
                    }
                }
            }
            if !live {
                break;
            }
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Cmd::Remove(id)) => drop(l.RemoveNotification(id)),
                Ok(Cmd::Clear) => drop(l.ClearNotifications()),
                Ok(Cmd::Look) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
    });
    if !live {
        let _ = t.join();
    }
    Link { now, tx }
}

fn seen_file() -> std::path::PathBuf {
    sys::data_dir().join("seen.txt")
}

pub fn load_seen() -> HashSet<u32> {
    std::fs::read_to_string(seen_file()).map(|s| s.lines().filter_map(|l| l.parse().ok()).collect()).unwrap_or_default()
}

pub fn save_seen(s: &HashSet<u32>) {
    let _ = std::fs::write(seen_file(), s.iter().map(|i| format!("{}\n", i)).collect::<String>());
}

/// "now", "5 min ago", "3 h ago", "2 days ago".
pub fn ago(time: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64 + 11_644_473_600;
    ago_secs(now - time / 10_000_000)
}

fn ago_secs(s: i64) -> String {
    match s {
        i64::MIN..=59 => "now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(ago_secs(-5), "now");
        assert_eq!(ago_secs(60), "1 min ago");
        assert_eq!(ago_secs(7300), "2 h ago");
        assert_eq!(ago_secs(90_000), "yesterday");
        assert_eq!(ago_secs(400_000), "4 days ago");
    }
}
