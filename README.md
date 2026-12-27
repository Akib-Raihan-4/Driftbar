<div align="center">

<img src="assets/icon.png" width="96" alt="">

# Driftbar

**A floating taskbar, Start menu and instant search for Windows 10.**<br>
One 1.4 MB file. No installer, no account, no telemetry, no Electron.

[![Tests](https://github.com/Akib-Raihan-4/Driftbar/actions/workflows/tests.yml/badge.svg)](https://github.com/Akib-Raihan-4/Driftbar/actions/workflows/tests.yml)
[![Release](https://img.shields.io/github/v/release/Akib-Raihan-4/Driftbar)](https://github.com/Akib-Raihan-4/Driftbar/releases/latest)
[![Licence: MIT](https://img.shields.io/badge/licence-MIT-7FA6FF)](LICENSE)

### [⬇ Download driftbar.exe](https://github.com/Akib-Raihan-4/Driftbar/releases/latest/download/driftbar.exe)

<img src="assets/demo.png" alt="Driftbar rising from the bottom of the screen, opening Start, searching inside files and showing Bluetooth devices">

</div>

## Why

Windows 11 got the attention, and most new taskbars and launchers are made for
it. Driftbar is for the PCs that stayed on Windows 10. It is written in Rust,
draws everything itself with Direct2D, moves on springs instead of timers, and
sits at about 70 MB of memory and next to no CPU when nothing moves.

## Start in ten seconds

1. [Download `driftbar.exe`](https://github.com/Akib-Raihan-4/Driftbar/releases/latest/download/driftbar.exe) and put it in a folder where it can stay.
2. Open it. It is not signed yet, so Windows may say "Windows protected your PC": choose **More info → Run anyway**.
3. Press **Alt+Space** and type.

To start it with Windows, right-click the bar → **Start with Windows**. It
starts as you sign in, without the wait Windows gives most startup apps. To stop it, right-click the bar → **Exit Driftbar**, and your old taskbar is back.

## What it does

### Search everything

<img src="assets/search.png" width="720" alt="Search results from inside documents, with a preview">

- Apps, Store apps, open windows, files and folders on every fixed drive, about
  90 Windows settings by everyday words ("dark mode", "uninstall"), sums and the web.
- **Finds words inside** PDF, Word, Excel, PowerPoint, OpenDocument, EPUB, RTF,
  HTML, text and code, and shows the passage.
- Works in any language: capitals and accents don't matter, so `resume` finds
  `Résumé.pdf` and `отчёт` finds `ОТЧЁТ.docx`.
- New, renamed and deleted files show up straight away.
- Learns what you open and puts it first.

### Start

<img src="assets/start.png" width="720" alt="Start with all apps and power buttons">

Tap the **Windows key**, in a full-screen game too. Win+E, Win+D, Win+Shift+S and the other shortcuts keep
working as usual.

### Panels instead of old flyouts

| Bluetooth | Network | Notifications |
|---|---|---|
| <img src="assets/bluetooth.png" alt="Bluetooth devices"> | <img src="assets/network.png" alt="Network with a traffic graph"> | <img src="assets/notifications.png" alt="Notifications"> |

Connect your headphones, watch traffic, read notifications. Drag any icon to
rearrange it, or onto the arrow to put it away. Tray apps still work, and their
small windows open above the bar.

### A pill that shows what matters now

<img src="assets/home.png" width="560" alt="Calendar, focus timer and to-do list">

The song that is playing, a focus countdown, or the volume as you change it.
Click it for a calendar, a focus timer and a to-do list.

## Good to know

**Your taskbar always comes back.** Driftbar hides the Windows taskbar and
changes nothing else about it. A small guard process puts it back if Driftbar
quits, crashes or is killed. By hand: `driftbar.exe --restore`. If Driftbar starts
with Windows, the taskbar stays on auto-hide while you are signed out, so it does
not flash up at the next sign-in; exiting Driftbar sets it back as it was.

**Everything stays on your PC.** Driftbar sends nothing anywhere. It opens your
browser when you choose a web result, and that is all. The text it reads from
your documents is kept, unencrypted, in `%LOCALAPPDATA%\Driftbar` so that search
is quick; turning off *Settings → Search inside files* deletes it. Files and
folders whose names start with a dot, which often hold passwords and keys, are
never read.

**What it needs from Windows.** No administrator rights. It listens for the
Windows key with a keyboard hook and reads the tray icons out of the hidden
taskbar's memory, because Windows 10 offers no other way. Some antivirus
programs dislike either in an unsigned program. The code is all here, and the
exe under Releases is built from it by GitHub.

<details>
<summary><b>What works where</b></summary>

| | |
|---|---|
| Windows 10, 64-bit | Supported. Built and tested on 22H2 |
| Windows 11 | Not yet. It starts, but keeps the Windows taskbar, since tray icons there have to be read another way. [Planned](#planned) |
| Several screens | The bar is on the main one |
| Small screens | The bar leaves out the meters first, then the music buttons |
| ARM, 32-bit | No |

Wi-Fi and battery show up when the PC has them. Bluetooth sound devices connect
from the panel; mice, keyboards and controllers connect themselves when you
switch them on.

</details>

<details>
<summary><b>Keys and mouse</b></summary>

| | |
|---|---|
| Alt+Space | Search (change it in Settings) |
| Windows key | Start |
| Enter / Ctrl+Enter | Open / show in its folder |
| Ctrl+C | Copy the path |
| Tab | Next group of results |
| Esc | Clear, then close |
| Click an app | Bring it forward, or minimise it |
| Middle-click an app | New window |
| Scroll over the music buttons | Volume |
| Right-click the bar | Settings and Exit |
| Right-click an app | Pin, move, close |

</details>

<details>
<summary><b>How the search index works</b></summary>

- It covers every fixed drive except Windows itself, Program Files, app data,
  hidden files, and build or cache folders such as `node_modules` and `target`.
- Names live in memory and in `index.bin`, so search is ready when Driftbar is.
  It watches the drives for changes and looks through them again every 45
  minutes. USB disks are indexed but not watched, so you can still eject them.
- A low-priority helper, `driftbar.exe --read-files`, reads the contents of new
  and changed documents. If a damaged file crashes it, only the helper stops,
  and it skips that file next time.
- Files that OneDrive keeps online only are found by name but not opened, since
  reading them would download them.

</details>

<details>
<summary><b>Removing it</b></summary>

Untick *Start with Windows*, choose *Exit Driftbar*, then delete `driftbar.exe`
and the folder `%LOCALAPPDATA%\Driftbar`. Nothing else is left behind.

</details>

## Build it yourself

You need [Rust](https://rustup.rs) and nothing else; Visual Studio is not required.

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
cargo +stable-x86_64-pc-windows-gnu test
.\tests\clean-pc.ps1 -Exe .\target\release\driftbar.exe   # a new user's first run
.\tests\desktop.ps1 -Exe .\target\release\driftbar.exe    # full-screen games
```

[CONTRIBUTING.md](CONTRIBUTING.md) has a map of the code.

## Planned

- Windows 11
- A bar on every screen
- A light theme
- A signed download and a winget package

Ideas and bug reports are welcome in [Issues](https://github.com/Akib-Raihan-4/Driftbar/issues).
If Driftbar made your Windows 10 nicer, a ⭐ helps others find it.

## Licence

[MIT](LICENSE)
