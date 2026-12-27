# Contributing

Bug reports, ideas and pull requests are all welcome. For anything large, open
an issue first so we can agree on the shape of it.

## Reporting a bug

Say which Windows version you have (`winver`), your screen size and scaling, and
what you did. If Driftbar crashed, add `%LOCALAPPDATA%\Driftbar\crash.txt`.

## Working on it

```powershell
cargo build --release
cargo test
.\target\release\driftbar.exe --quit          # Windows won't replace a running exe
.\tests\clean-pc.ps1 -Exe .\target\release\driftbar.exe
.\tests\desktop.ps1 -Exe .\target\release\driftbar.exe    # full-screen games; add -Keys with a --features demo build
.\target\release\driftbar.exe --render out    # paints every panel into BMP files
```

The pictures in the README are painted with made-up data:

```powershell
cargo run --release --features demo -- --demo out
cargo run --release --features demo -- --demo film --screen 1280x720@1
cargo run --release --features demo -- --demo small --screen 1366x768@1.25
```

This creates `C:\DriftbarDemo`, which you can delete afterwards.

## A map of the code

Window procedures only write down what happened; the main loop hands each event
to `App` afterwards, so nothing re-enters it. Everything slow has its own thread
and posts a message when it is done.

| File | What it does |
|---|---|
| `main.rs` | Windows, the event queue, the main loop |
| `gfx.rs` | Direct2D drawing into a window with per-pixel alpha |
| `anim.rs` | Springs and easing |
| `bar.rs` | The bar: islands, layout, clicks |
| `drag.rs` | Rearranging icons by dragging |
| `pins.rs` | Pinned apps |
| `panel.rs` | The panel window, home panel and sound |
| `flyouts.rs` | Network, Bluetooth, notifications, battery and the arrow |
| `follow.rs` | Moves tray apps' small windows above the bar |
| `launcher.rs` | Start and search on screen |
| `search.rs` | Apps, settings, sums; matching and grouping |
| `index.rs` | File names: the index, its watchers, ranking |
| `content.rs` | Text inside files |
| `edit.rs` | The text field |
| `status.rs` | Network, battery and tray icons |
| `bt.rs` | Bluetooth |
| `notes.rs` | Windows' notifications |
| `media.rs` | What is playing |
| `keys.rs` | The Windows key and the shortcut |
| `settings.rs` | The settings file and panel |
| `taskbar.rs` | Hiding the taskbar, and the guard that puts it back |
| `sys.rs` | Everything else Windows offers |
| `demo.rs` | The README's pictures |
| `build.rs` | Icon and version details, without a resource compiler |
