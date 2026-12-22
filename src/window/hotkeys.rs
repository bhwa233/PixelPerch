//! Shortcut formatting for Spark recording and legacy config parsing.

use std::fmt;

use serde::{Deserialize, Deserializer};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, MOD_SHIFT, MOD_WIN, VK_F1, VK_INSERT, VK_OEM_3, VK_SNAPSHOT,
    VK_SPACE,
};

/// What a key does; its number with Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Job {
    Search = 1,
    Screenshot = 2,
    ToggleIsland = 3,
}

pub const JOBS: [Job; 3] = [Job::Search, Job::Screenshot, Job::ToggleIsland];

impl Job {
    pub fn from_id(id: usize) -> Option<Job> {
        JOBS.into_iter().find(|j| *j as usize == id)
    }
}

/// The keys registered now, one per job.
#[derive(Default)]
pub struct Hotkeys([Hotkey; JOBS.len()]);

impl Hotkeys {
    /// Registers `key` for `job` in place of its old one; false when
    /// another program has it.
    pub fn set(&mut self, hwnd: HWND, job: Job, key: Hotkey) -> bool {
        let slot = &mut self.0[job as usize - 1];
        if *slot == key {
            return true;
        }
        unsafe {
            if slot.0.is_some() {
                let _ = UnregisterHotKey(Some(hwnd), job as i32);
            }
            let ours = match key.0 {
                Some((mods, vk)) => RegisterHotKey(Some(hwnd), job as i32, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, u32::from(vk)).is_ok(),
                None => true,
            };
            // Refused: the next call tries again.
            *slot = if ours { key } else { Hotkey::default() };
            ours
        }
    }
}

/// A key with at least one of Ctrl, Alt, Shift and Win; or none at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Hotkey(Option<(u32, u16)>);

const MODS: [(&str, HOT_KEY_MODIFIERS); 4] = [("ctrl", MOD_CONTROL), ("alt", MOD_ALT), ("shift", MOD_SHIFT), ("win", MOD_WIN)];

fn key_code(name: &str) -> Option<u16> {
    if let Some(hex) = name.strip_prefix("vk_0x") {
        return u16::from_str_radix(hex, 16).ok().filter(|k| (8..=254).contains(k));
    }
    match name {
        "space" => return Some(VK_SPACE.0),
        "printscreen" | "print screen" => return Some(VK_SNAPSHOT.0),
        "insert" => return Some(VK_INSERT.0),
        "`" => return Some(VK_OEM_3.0),
        "tab" => return Some(9),
        "enter" => return Some(13),
        "backspace" => return Some(8),
        "delete" => return Some(46),
        "home" => return Some(36),
        "end" => return Some(35),
        "left" => return Some(37),
        "up" => return Some(38),
        "right" => return Some(39),
        "down" => return Some(40),
        _ => {}
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24).contains(&n).then(|| VK_F1.0 + n - 1);
    }
    let one = name.as_bytes();
    (one.len() == 1 && one[0].is_ascii_alphanumeric()).then(|| u16::from(one[0].to_ascii_uppercase()))
}

fn key_name(vk: u16) -> String {
    match vk {
        k if k == VK_SPACE.0 => "Space".into(),
        k if k == VK_SNAPSHOT.0 => "Print Screen".into(),
        k if k == VK_INSERT.0 => "Insert".into(),
        k if k == VK_OEM_3.0 => "`".into(),
        k if (VK_F1.0..VK_F1.0 + 24).contains(&k) => format!("F{}", k - VK_F1.0 + 1),
        k if (48..=57).contains(&k) || (65..=90).contains(&k) => char::from(k as u8).to_string(),
        k => format!("VK_{k:#X}"),
    }
}

impl Hotkey {
    pub fn pressed(mods: u32, vk: u16) -> Option<Self> {
        if mods == 0 || matches!(vk, 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5) { return None; }
        Some(Self(Some((mods & 15, vk))))
    }

    /// `"ctrl+shift+x"`, or `"off"`. A letter alone (or with Shift only)
    /// would be lost for typing, so it is refused.
    pub fn parse(s: &str) -> Option<Hotkey> {
        let s = s.trim().to_ascii_lowercase();
        if s == "off" {
            return Some(Hotkey(None));
        }
        let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let vk = key_code(parts.pop()?)?;
        let mut mods = 0;
        for p in parts {
            mods |= MODS.iter().find(|(n, _)| *n == p)?.1.0;
        }
        (mods & !MOD_SHIFT.0 != 0).then_some(Hotkey(Some((mods, vk))))
    }

    /// As written in the settings file.
    pub fn is(&self, s: &str) -> bool {
        Hotkey::parse(s) == Some(*self)
    }
}

/// "Alt+Space", as people write it.
impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((mods, vk)) = self.0 else { return f.write_str("Off") };
        for (name, m) in MODS {
            if mods & m.0 != 0 {
                write!(f, "{}{}+", name[..1].to_uppercase(), &name[1..])?;
            }
        }
        f.write_str(&key_name(vk))
    }
}

impl<'de> Deserialize<'de> for Hotkey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Hotkey::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown keys {s:?}, expected something like \"alt+space\" or \"off\"")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn keys_are_read_as_people_write_them() {
        assert_eq!(Hotkey::parse("alt+space").unwrap().to_string(), "Alt+Space");
        assert_eq!(Hotkey::parse(" Ctrl + Shift + x ").unwrap().to_string(), "Ctrl+Shift+X");
        assert_eq!(Hotkey::parse("ctrl+printscreen").unwrap().to_string(), "Ctrl+Print Screen");
        assert_eq!(Hotkey::parse("win+f12").unwrap().to_string(), "Win+F12");
        assert_eq!(Hotkey::parse("off").unwrap(), Hotkey::default());
    }

    #[test]
    fn keys_needed_for_typing_are_refused() {
        for s in ["a", "space", "shift+a", "ctrl+", "ctrl+nonsense", "foo+a", "", "alt+f25"] {
            assert_eq!(Hotkey::parse(s), None, "{s:?}");
        }
    }

}
