//! Bluetooth: the radio, the devices paired with this computer, connecting and
//! disconnecting them, and pairing new ones.
//!
//! Windows has no single "connect" call. Headphones and speakers are asked to
//! connect through their sound endpoint, as Windows' own sound panel does. Mice,
//! keyboards and game controllers start the connection themselves, so for those
//! the panel says what to do. Everything runs on one thread of its own, since a
//! device that is switched off can take many seconds to give up on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::*;
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Devices::Bluetooth::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::sys;

pub const WM_BT: u32 = WM_APP + 7;

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    /// The Bluetooth address.
    pub key: u64,
    pub name: String,
    pub glyph: char,
    pub connected: bool,
    pub busy: bool,
    low_energy: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Found {
    pub key: u64,
    pub name: String,
    pub busy: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    /// On or off; None if this computer has no Bluetooth.
    pub radio: Option<bool>,
    pub devices: Vec<Device>,
    pub found: Vec<Found>,
    pub searching: bool,
    pub say: Option<String>,
    /// A code to check while pairing, and whether it needs a yes.
    pub code: Option<(String, bool)>,
}

#[cfg(feature = "demo")]
pub fn demo() -> State {
    let d = |key, name: &str, glyph, connected| Device { key, name: name.into(), glyph, connected, busy: false, low_energy: false };
    State {
        radio: Some(true),
        devices: vec![d(1, "Alex's headphones", '\u{E7F6}', true), d(2, "Travel mouse", '\u{E962}', true), d(3, "Game controller", '\u{E7FC}', false), d(4, "Kitchen speaker", '\u{E7F5}', false)],
        ..Default::default()
    }
}

pub enum Cmd {
    Look,
    Radio(bool),
    Toggle(u64),
    Search,
    StopSearch,
    Pair(u64),
}

pub struct Link {
    pub now: Arc<Mutex<State>>,
    pub open: Arc<AtomicBool>,
    tx: mpsc::Sender<Cmd>,
    answer: Arc<Mutex<Option<mpsc::Sender<bool>>>>,
}

impl Link {
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    /// "Yes, both show the same code", or no.
    pub fn answer(&self, yes: bool) {
        if let Some(t) = self.answer.lock().unwrap().take() {
            let _ = t.send(yes);
        }
    }
}

impl State {
    pub fn connected(&self) -> Vec<&str> {
        self.devices.iter().filter(|d| d.connected).map(|d| d.name.as_str()).collect()
    }

    pub fn text(&self) -> String {
        match (self.radio, self.connected()) {
            (Some(true), v) if !v.is_empty() => v.join(", "),
            (Some(true), _) => "Bluetooth, nothing connected".into(),
            _ => "Bluetooth is off".into(),
        }
    }
}

/// A picture for the kind of device its class number says it is.
fn glyph_for(class: u32) -> char {
    let (major, minor) = ((class >> 8) & 0x1F, (class >> 2) & 0x3F);
    match major {
        1 => '\u{E7F8}',
        2 => '\u{E8EA}',
        4 => match minor {
            5 => '\u{E7F5}', // loudspeaker
            _ => '\u{E7F6}',
        },
        5 => match (minor >> 4, minor & 15) {
            (_, 1 | 2) => '\u{E7FC}', // joystick, gamepad
            (1 | 3, _) => '\u{E765}',
            (2, _) => '\u{E962}',
            _ => '\u{E702}',
        },
        _ => '\u{E702}',
    }
}

fn radio() -> Option<Radio> {
    let all = Radio::GetRadiosAsync().ok()?.get().ok()?;
    all.into_iter().find(|r| r.Kind() == Ok(RadioKind::Bluetooth))
}

/// Devices paired the classic way: headphones, controllers, phones.
fn classic() -> Vec<Device> {
    let mut out = Vec::new();
    unsafe {
        let p = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: TRUE,
            fReturnRemembered: TRUE,
            fReturnConnected: TRUE,
            ..Default::default()
        };
        let mut i = BLUETOOTH_DEVICE_INFO { dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
        let Ok(h) = BluetoothFindFirstDevice(&p, &mut i) else { return out };
        loop {
            if i.fAuthenticated.as_bool() || i.fRemembered.as_bool() {
                let n = i.szName.iter().position(|&c| c == 0).unwrap_or(i.szName.len());
                out.push(Device {
                    key: i.Address.Anonymous.ullLong,
                    name: String::from_utf16_lossy(&i.szName[..n]),
                    glyph: glyph_for(i.ulClassofDevice),
                    connected: i.fConnected.as_bool(),
                    busy: false,
                    low_energy: false,
                });
            }
            if BluetoothFindNextDevice(h, &mut i).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(h);
    }
    out
}

/// Devices paired over Bluetooth Low Energy: many mice, keyboards and pens.
fn low_energy() -> Result<Vec<Device>> {
    let list = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?)?.get()?;
    let mut out = Vec::new();
    for d in list {
        let Ok(dev) = BluetoothLEDevice::FromIdAsync(&d.Id()?).and_then(|o| o.get()) else { continue };
        out.push(Device {
            key: dev.BluetoothAddress()?,
            name: d.Name()?.to_string(),
            glyph: '\u{E702}',
            connected: dev.ConnectionStatus()? == windows::Devices::Bluetooth::BluetoothConnectionStatus::Connected,
            busy: false,
            low_energy: true,
        });
    }
    Ok(out)
}

fn devices() -> Vec<Device> {
    let mut v = classic();
    for d in low_energy().unwrap_or_default() {
        if !v.iter().any(|o| o.key == d.key) {
            v.push(d);
        }
    }
    v.retain(|d| !d.name.is_empty());
    v.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

/// Asks a device's sound endpoints to connect or let go. Returns how many were asked.
fn ask_sound(d: &Device, connect: bool) -> usize {
    let address = format!("{:012x}", d.key);
    let mut asked = 0;
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return 0 };
        // Active, not present and unplugged: a headset that is away counts as one of the last two.
        let Ok(all) = en.EnumAudioEndpoints(eAll, DEVICE_STATE(1 | 4 | 8)) else { return 0 };
        for i in 0..all.GetCount().unwrap_or(0) {
            let one = || -> Result<bool> {
                let e = all.Item(i)?;
                let t: IDeviceTopology = e.Activate(CLSCTX_ALL, None)?;
                let id = t.GetConnector(0)?.GetDeviceIdConnectedTo()?;
                let path = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0 as *const _));
                let low = path.to_lowercase();
                if !low.contains("bth") {
                    return Ok(false);
                }
                let key = PROPERTYKEY { fmtid: GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0), pid: 14 };
                let name = e.OpenPropertyStore(STGM_READ)?.GetValue(&key).ok().and_then(|v| BSTR::try_from(&v).ok()).map(|s| s.to_string()).unwrap_or_default();
                if !low.contains(&address) && !name.contains(&d.name) {
                    return Ok(false);
                }
                let k: IKsControl = en.GetDevice(&HSTRING::from(path))?.Activate(CLSCTX_ALL, None)?;
                let what = if connect { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
                let p = KSIDENTIFIER { Anonymous: KSIDENTIFIER_0 { Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: what.0 as u32, Flags: 1 } } };
                let mut n = 0;
                k.KsProperty(&p, std::mem::size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut n)?;
                Ok(true)
            };
            if one().unwrap_or(false) {
                asked += 1;
            }
        }
    }
    asked
}

/// Drops the connection to a device that is not a sound device.
fn hang_up(key: u64) -> bool {
    unsafe {
        let p = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
        let mut radio = HANDLE::default();
        let Ok(f) = BluetoothFindFirstRadio(&p, &mut radio) else { return false };
        let mut n = 0u32;
        // IOCTL_BTH_DISCONNECT_DEVICE
        let ok = DeviceIoControl(radio, 0x41000C, Some(&key as *const u64 as *const _), 8, None, 0, Some(&mut n), None).is_ok();
        let _ = CloseHandle(radio);
        let _ = BluetoothFindRadioClose(f);
        ok
    }
}

/// Looks for devices that are ready to pair, until it is dropped.
struct Search {
    watchers: Vec<DeviceWatcher>,
    found: Arc<Mutex<HashMap<u64, DeviceInformation>>>,
    since: Instant,
}

impl Search {
    fn start(tx: &mpsc::Sender<Cmd>) -> Search {
        let found: Arc<Mutex<HashMap<u64, DeviceInformation>>> = Default::default();
        let mut watchers = Vec::new();
        let kinds = [BluetoothDevice::GetDeviceSelectorFromPairingState(false), BluetoothLEDevice::GetDeviceSelectorFromPairingState(false)];
        for selector in kinds.into_iter().flatten() {
            let Ok(w) = DeviceInformation::CreateWatcherAqsFilter(&selector) else { continue };
            let (f, t) = (found.clone(), tx.clone());
            let _ = w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, d| {
                if let Some(d) = d {
                    if !d.Name()?.is_empty() {
                        f.lock().unwrap().insert(hash(&d.Id()?.to_string()), d.clone());
                        let _ = t.send(Cmd::Look);
                    }
                }
                Ok(())
            }));
            let (f, t) = (found.clone(), tx.clone());
            let _ = w.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, d| {
                if let Some(d) = d {
                    f.lock().unwrap().remove(&hash(&d.Id()?.to_string()));
                    let _ = t.send(Cmd::Look);
                }
                Ok(())
            }));
            // Windows only reports changes as they happen if this is listened to as well.
            let _ = w.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(|_, _| Ok(())));
            if w.Start().is_ok() {
                watchers.push(w);
            }
        }
        Search { watchers, found, since: Instant::now() }
    }

    fn list(&self, busy: Option<u64>) -> Vec<Found> {
        let mut v: Vec<Found> = self.found.lock().unwrap().iter().map(|(k, d)| Found { key: *k, name: d.Name().map(|n| n.to_string()).unwrap_or_default(), busy: busy == Some(*k) }).collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.key.cmp(&b.key)));
        v.dedup_by(|a, b| a.name == b.name); // the same device, seen both ways
        v
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        for w in &self.watchers {
            let _ = w.Stop();
        }
    }
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

struct Worker {
    s: State,
    now: Arc<Mutex<State>>,
    notify: isize,
    answer: Arc<Mutex<Option<mpsc::Sender<bool>>>>,
    said: Option<Instant>,
}

impl Worker {
    fn show(&self) {
        let mut now = self.now.lock().unwrap();
        if *now != self.s {
            *now = self.s.clone();
            drop(now);
            tell(self.notify);
        }
    }

    fn say(&mut self, t: String) {
        self.s.say = Some(t);
        self.said = Some(Instant::now());
    }

    fn look(&mut self) {
        let r = radio();
        self.s.radio = r.as_ref().map(|r| r.State() == Ok(RadioState::On));
        self.s.devices = if self.s.radio.is_some() { devices() } else { Vec::new() };
    }

    fn toggle(&mut self, key: u64) {
        let Some(d) = self.s.devices.iter_mut().find(|d| d.key == key) else { return };
        d.busy = true;
        let d = d.clone();
        self.s.say = None;
        self.show();
        let want = !d.connected;
        let asked = if d.low_energy { 0 } else { ask_sound(&d, want) };
        let possible = asked > 0 || (!want && !d.low_energy && hang_up(key));
        if !possible {
            self.say(if want { format!("Switch {} on and it connects by itself", d.name) } else { format!("Switch {} off to disconnect it", d.name) });
        } else {
            let start = Instant::now();
            let mut done = false;
            while !done && start.elapsed() < Duration::from_secs(12) {
                std::thread::sleep(Duration::from_millis(400));
                done = classic().iter().any(|o| o.key == key && o.connected == want);
            }
            if !done {
                self.say(if want { format!("Couldn't reach {}. Is it on and nearby?", d.name) } else { format!("{} is still connected", d.name) });
            }
        }
        self.look();
    }

    fn pair(&mut self, info: &DeviceInformation) {
        let name = info.Name().map(|n| n.to_string()).unwrap_or_default();
        let (now, notify, answer) = (self.now.clone(), self.notify, self.answer.clone());
        let attempt = || -> Result<DevicePairingResultStatus> {
            let custom = info.Pairing()?.Custom()?;
            let token = custom.PairingRequested(&TypedEventHandler::<DeviceInformationCustomPairing, DevicePairingRequestedEventArgs>::new(move |_, a| {
                let Some(a) = a else { return Ok(()) };
                let kind = a.PairingKind()?;
                if kind == DevicePairingKinds::ConfirmOnly {
                    return a.Accept(); // choosing the device was the yes
                }
                let check = kind == DevicePairingKinds::ConfirmPinMatch;
                let (tx, rx) = mpsc::channel();
                *answer.lock().unwrap() = Some(tx);
                now.lock().unwrap().code = Some((a.Pin()?.to_string(), check));
                tell(notify);
                if !check || rx.recv_timeout(Duration::from_secs(30)).unwrap_or(false) {
                    a.Accept()?;
                }
                Ok(())
            }))?;
            let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ConfirmPinMatch;
            let r = custom.PairAsync(kinds)?.get()?;
            custom.RemovePairingRequested(token)?;
            r.Status()
        };
        let r = attempt();
        *self.answer.lock().unwrap() = None;
        self.now.lock().unwrap().code = None;
        self.say(match r {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => format!("{} is ready to use", name),
            _ => format!("Couldn't pair {}. Put it in pairing mode and try again", name),
        });
        tell(self.notify);
    }
}

fn tell(notify: isize) {
    unsafe {
        let _ = PostMessageW(sys::hwnd(notify), WM_BT, WPARAM(0), LPARAM(0));
    }
}

pub fn start(notify: isize, live: bool) -> Link {
    let (tx, rx) = mpsc::channel::<Cmd>();
    let now = Arc::new(Mutex::new(State::default()));
    let open = Arc::new(AtomicBool::new(false));
    let answer = Arc::new(Mutex::new(None));
    let mut w = Worker { s: State::default(), now: now.clone(), notify, answer: answer.clone(), said: None };
    let (again, is_open) = (tx.clone(), open.clone());
    let t = std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut search: Option<Search> = None;
        w.look();
        w.show();
        while live {
            let wait = if is_open.load(Ordering::Relaxed) { 2 } else { 10 };
            let cmd = match rx.recv_timeout(Duration::from_secs(wait)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => Cmd::Look,
                Err(_) => break,
            };
            match cmd {
                Cmd::Look => w.look(),
                Cmd::Radio(on) => {
                    if let Some(r) = radio() {
                        let _ = r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|o| o.get());
                    }
                    w.look();
                }
                Cmd::Toggle(k) => w.toggle(k),
                Cmd::Search => {
                    w.s.say = None;
                    search = Some(Search::start(&again));
                }
                Cmd::StopSearch => search = None,
                Cmd::Pair(k) => {
                    let info = search.as_ref().and_then(|s| s.found.lock().unwrap().get(&k).cloned());
                    if let Some(info) = info {
                        w.s.say = None;
                        w.s.found = search.as_ref().map(|s| s.list(Some(k))).unwrap_or_default();
                        w.show();
                        w.pair(&info);
                        search = None;
                        w.look();
                    }
                }
            }
            if search.as_ref().map(|s| s.since.elapsed() > Duration::from_secs(60)).unwrap_or(false) {
                search = None;
            }
            w.s.searching = search.is_some();
            w.s.found = search.as_ref().map(|s| s.list(None)).unwrap_or_default();
            if w.said.map(|t| t.elapsed() > Duration::from_secs(8)).unwrap_or(false) {
                w.said = None;
                w.s.say = None;
            }
            w.show();
        }
    });
    if !live {
        let _ = t.join();
    }
    Link { now, open, tx, answer }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_of_device() {
        assert_eq!(glyph_for(0x240418), '\u{E7F6}'); // headphones
        assert_eq!(glyph_for(0x240404), '\u{E7F6}'); // headset
        assert_eq!(glyph_for(0x240414), '\u{E7F5}'); // loudspeaker
        assert_eq!(glyph_for(0x002508), '\u{E7FC}'); // DualShock 4
        assert_eq!(glyph_for(0x002540), '\u{E765}'); // keyboard
        assert_eq!(glyph_for(0x002580), '\u{E962}'); // mouse
        assert_eq!(glyph_for(0x5A020C), '\u{E8EA}'); // phone
    }

    #[test]
    fn words() {
        let d = |name: &str, connected| Device { key: 1, name: name.into(), glyph: ' ', connected, busy: false, low_energy: false };
        let mut s = State { radio: Some(true), devices: vec![d("Buds", true), d("Pad", false)], ..Default::default() };
        assert_eq!(s.text(), "Buds");
        s.devices[0].connected = false;
        assert_eq!(s.text(), "Bluetooth, nothing connected");
        s.radio = Some(false);
        assert_eq!(s.text(), "Bluetooth is off");
    }
}
