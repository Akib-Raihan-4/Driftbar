//! Pinned apps: always on the bar, and first in Start.

use crate::search::{Kind, Link, Res};
use crate::{sys, App};

#[derive(Clone, PartialEq, Debug)]
pub struct Pin {
    pub name: String,
    /// What starts it: a shortcut, a program, or `shell:AppsFolder\…` for a Store app.
    pub path: String,
    /// What its windows are recognised by: the program's path or the Store app's id, in lower case.
    pub id: String,
}

fn parse(s: &str) -> Vec<Pin> {
    s.lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let (name, path, id) = (p.next()?, p.next()?, p.next()?);
            if path.is_empty() {
                return None;
            }
            Some(Pin { name: name.into(), path: path.into(), id: id.into() })
        })
        .collect()
}

fn store(pins: &[Pin]) -> String {
    pins.iter().map(|p| format!("{}\t{}\t{}\n", p.name, p.path, p.id)).collect()
}

pub fn load() -> Vec<Pin> {
    std::fs::read_to_string(sys::data_dir().join("pins.txt")).map(|s| parse(&s)).unwrap_or_default()
}

impl Pin {
    /// Is a window of the app `id` one of this app's?
    pub fn owns(&self, id: &str) -> bool {
        if self.id == id {
            return true;
        }
        // Discord and others start through an updater, so the program that runs is not the one
        // the shortcut names. The program's name still gives it away.
        let stem = id.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe");
        id.ends_with(".exe") && stem == self.name.to_lowercase()
    }

    pub fn from_link(name: &str, path: &str) -> Pin {
        let id = match sys::link_target(path) {
            // With arguments it is one page or mode of a bigger program, not the program itself.
            Some((exe, args)) if !exe.is_empty() && args.is_empty() => exe.to_lowercase(),
            _ => path.to_lowercase(),
        };
        Pin { name: name.into(), path: path.into(), id }
    }

    /// For an open window of a program. A Start menu shortcut to it is better than the bare
    /// program: it has the proper name and survives updates that move the program.
    pub fn from_window(id: &str, launch: &str, links: &[Link]) -> Pin {
        if launch.starts_with("shell:") {
            return Pin { name: sys::display_name(launch), path: launch.into(), id: id.into() };
        }
        let stem = std::path::Path::new(launch).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let same = links.iter().find(|l| sys::link_target(&l.path).map(|(exe, args)| args.is_empty() && exe.to_lowercase() == id).unwrap_or(false));
        let named = same.or_else(|| links.iter().find(|l| l.name.eq_ignore_ascii_case(&stem)));
        match named {
            Some(l) => Pin { name: l.name.clone(), path: l.path.clone(), id: id.into() },
            None => Pin { name: stem, path: launch.into(), id: id.into() },
        }
    }
}

impl App {
    pub fn pin_at(&self, path: &str) -> Option<usize> {
        self.pins.iter().position(|p| p.path.eq_ignore_ascii_case(path))
    }

    pub fn pin(&mut self, p: Pin) {
        if !self.pins.iter().any(|q| q.path.eq_ignore_ascii_case(&p.path) || q.id == p.id) {
            self.pins.push(p);
            self.pins_changed();
        }
    }

    pub fn unpin(&mut self, i: usize) {
        if i < self.pins.len() {
            self.pins.remove(i);
            self.pins_changed();
        }
    }

    /// Puts the pins in a new order, given as their present numbers.
    pub fn order_pins(&mut self, order: &[usize]) {
        self.pins = order.iter().filter_map(|&i| self.pins.get(i).cloned()).collect();
        self.pins_changed();
    }

    fn pins_changed(&mut self) {
        let path = sys::data_dir().join("pins.txt");
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, store(&self.pins)).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        self.refresh_apps();
        self.dirty = true;
    }

    pub fn toggle_pin(&mut self, r: &Res) {
        if let (Kind::App, Some(path)) = (r.kind, &r.path) {
            match self.pin_at(path) {
                Some(i) => self.unpin(i),
                None => self.pin(Pin::from_link(&r.title, path)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_and_read_back() {
        let v = vec![
            Pin { name: "Notepad".into(), path: r"C:\a\Notepad.lnk".into(), id: r"c:\windows\notepad.exe".into() },
            Pin { name: "Photos".into(), path: r"shell:AppsFolder\Photos_x!App".into(), id: "photos_x!app".into() },
        ];
        assert_eq!(parse(&store(&v)), v);
        assert!(parse("half a line\n\n\t\t\n").is_empty());
    }

    #[test]
    fn whose_window() {
        let p = Pin { name: "Discord".into(), path: "x.lnk".into(), id: r"c:\d\update.exe".into() };
        assert!(p.owns(r"c:\d\app-1.0.9\discord.exe"));
        assert!(p.owns(r"c:\d\update.exe"));
        assert!(!p.owns(r"c:\d\discordcanary.exe"));
        assert!(!p.owns("discord"));
    }
}
