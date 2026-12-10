//! User-configurable global shortcuts ("Super+Shift+S", "Print", "Ctrl+Alt+F12", …).
//!
//! Chords are stored as human-readable strings in `config.toml` and parsed with xkbcommon key
//! names, so any key the keymap knows can be bound. Letters are compared case-insensitively so
//! `Shift` does not change which key a chord refers to.

use smithay::input::keyboard::{xkb, ModifiersState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyChord {
    pub logo: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Normalised (lower-case for ASCII letters) keysym.
    pub keysym: u32,
}

/// Lower-cases ASCII letter keysyms (`XK_A..XK_Z` → `XK_a..XK_z`).
fn normalise(sym: u32) -> u32 {
    if (0x41..=0x5a).contains(&sym) {
        sym + 0x20
    } else {
        sym
    }
}

/// True for keysyms that are themselves modifiers (never the "key" of a chord).
pub fn is_modifier_sym(sym: u32) -> bool {
    // XK_Shift_L .. XK_Hyper_R, plus ISO_Level3/5 shifts.
    (0xffe1..=0xffee).contains(&sym) || sym == 0xfe03 || sym == 0xfe11
}

impl KeyChord {
    /// Parses `"Super+Shift+S"`-style text. Modifier names: Super/Logo/Meta/Win, Ctrl/Control,
    /// Alt, Shift. The final component is an xkb key name (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        let mut chord = KeyChord { logo: false, ctrl: false, alt: false, shift: false, keysym: 0 };
        let parts: Vec<&str> = text.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        let (key, mods) = parts.split_last()?;
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "super" | "logo" | "meta" | "win" | "mod4" => chord.logo = true,
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "mod1" => chord.alt = true,
                "shift" => chord.shift = true,
                _ => return None,
            }
        }
        let sym = xkb::keysym_from_name(key, xkb::KEYSYM_NO_FLAGS);
        let sym = if sym.raw() == 0 { xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE) } else { sym };
        if sym.raw() == 0 || is_modifier_sym(sym.raw()) {
            return None;
        }
        chord.keysym = normalise(sym.raw());
        Some(chord)
    }

    /// Builds a chord from a live key press (used by the "record shortcut" buttons).
    pub fn from_press(mods: &ModifiersState, sym: u32) -> Option<Self> {
        if sym == 0 || is_modifier_sym(sym) {
            return None;
        }
        Some(KeyChord { logo: mods.logo, ctrl: mods.ctrl, alt: mods.alt, shift: mods.shift, keysym: normalise(sym) })
    }

    pub fn matches(&self, mods: &ModifiersState, sym: u32) -> bool {
        self.keysym == normalise(sym)
            && self.logo == mods.logo
            && self.ctrl == mods.ctrl
            && self.alt == mods.alt
            && self.shift == mods.shift
    }

    /// Canonical text form, e.g. `Super+Shift+S`.
    pub fn to_config_string(&self) -> String {
        let mut s = String::new();
        if self.logo {
            s.push_str("Super+");
        }
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        let mut name = xkb::keysym_get_name(xkb::Keysym::new(self.keysym));
        if name.len() == 1 {
            name = name.to_ascii_uppercase();
        }
        s.push_str(&name);
        s
    }

    /// Human-readable display form, e.g. `Shift Super S`.
    pub fn display(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl ");
        }
        if self.alt {
            s.push_str("Alt ");
        }
        if self.shift {
            s.push_str("Shift ");
        }
        if self.logo {
            s.push_str("Super ");
        }
        let mut name = xkb::keysym_get_name(xkb::Keysym::new(self.keysym));
        if name.len() == 1 {
            name = name.to_ascii_uppercase();
        }
        s.push_str(&name);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roundtrip() {
        let c = KeyChord::parse("Super+Shift+s").unwrap();
        assert!(c.logo && c.shift && !c.ctrl && !c.alt);
        assert_eq!(c.to_config_string(), "Super+Shift+S");
        let p = KeyChord::parse("Print").unwrap();
        assert_eq!(p.to_config_string(), "Print");
        assert!(KeyChord::parse("Super+Shift").is_none());
        assert!(KeyChord::parse("Hyper+X").is_none());
    }
}
