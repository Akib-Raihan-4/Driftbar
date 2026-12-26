//! What is playing, from the media session Windows keeps for every player
//! (Spotify, browsers, the Media Player app ...). Read on a thread of its own,
//! since the calls go to other processes.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::sys;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Media {
    pub present: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub app: String,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_toggle: bool,
}

pub enum Cmd {
    Toggle,
    Next,
    Prev,
}

pub struct Link {
    pub state: Arc<Mutex<Media>>,
    tx: Sender<Cmd>,
}

impl Link {
    pub fn send(&self, c: Cmd) -> bool {
        self.tx.send(c).is_ok()
    }
}

pub fn start(notify: isize, msg: u32) -> Link {
    let state = Arc::new(Mutex::new(Media::default()));
    let (tx, rx) = channel::<Cmd>();
    let shared = state.clone();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut mgr = Manager::RequestAsync().and_then(|op| op.get()).ok();
        let mut last = Media::default();
        let mut tries = 0u32;
        loop {
            let mut acted = false;
            match rx.recv_timeout(Duration::from_millis(700)) {
                Ok(cmd) => {
                    if let Some(s) = mgr.as_ref().and_then(|m| m.GetCurrentSession().ok()) {
                        let _ = match cmd {
                            Cmd::Toggle => s.TryTogglePlayPauseAsync().and_then(|o| o.get()),
                            Cmd::Next => s.TrySkipNextAsync().and_then(|o| o.get()),
                            Cmd::Prev => s.TrySkipPreviousAsync().and_then(|o| o.get()),
                        };
                        acted = true;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if mgr.is_none() {
                tries += 1;
                if tries % 20 == 0 {
                    mgr = Manager::RequestAsync().and_then(|op| op.get()).ok();
                }
            }
            if acted {
                std::thread::sleep(Duration::from_millis(120));
            }
            let now = mgr.as_ref().map(read).unwrap_or_default();
            if now != last {
                *shared.lock().unwrap() = now.clone();
                last = now;
                unsafe {
                    let _ = PostMessageW(sys::hwnd(notify), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
    Link { state, tx }
}

fn read(mgr: &Manager) -> Media {
    let Ok(s) = mgr.GetCurrentSession() else { return Media::default() };
    read_session(&s).unwrap_or_default()
}

fn read_session(s: &Session) -> windows::core::Result<Media> {
    let info = s.GetPlaybackInfo()?;
    let playing = info.PlaybackStatus()? == Status::Playing;
    let controls = info.Controls()?;
    let (title, artist) = match s.TryGetMediaPropertiesAsync().and_then(|o| o.get()) {
        Ok(p) => (p.Title().map(|t| t.to_string_lossy()).unwrap_or_default(), p.Artist().map(|t| t.to_string_lossy()).unwrap_or_default()),
        Err(_) => (String::new(), String::new()),
    };
    let app = s.SourceAppUserModelId().map(|a| pretty_app(&a.to_string_lossy())).unwrap_or_default();
    Ok(Media {
        present: true,
        playing,
        title,
        artist,
        app,
        can_prev: controls.IsPreviousEnabled().unwrap_or(false),
        can_next: controls.IsNextEnabled().unwrap_or(false),
        can_toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(true),
    })
}

/// "Spotify.exe" → "Spotify", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic" → "ZuneMusic".
pub fn pretty_app(id: &str) -> String {
    let mut s = id.rsplit('!').next().unwrap_or(id).to_string();
    if s.to_ascii_lowercase().ends_with(".exe") {
        s.truncate(s.len() - 4);
    }
    if let Some(last) = s.rsplit(['.', '\\']).next() {
        s = last.to_string();
    }
    if let Some(i) = s.find('_') {
        s.truncate(i);
    }
    if s.is_empty() || s.chars().all(|c| c.is_ascii_hexdigit()) {
        return "Browser".into();
    }
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::pretty_app;

    #[test]
    fn app_names() {
        assert_eq!(pretty_app("Spotify.exe"), "Spotify");
        assert_eq!(pretty_app("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "ZuneMusic");
        assert_eq!(pretty_app("308046B0AF4A39CB"), "Browser");
        assert_eq!(pretty_app("brave"), "Brave");
    }
}
