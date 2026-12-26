use kikyo_core::legacy::Modifiers;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Next,
    Toggle,
    Settings,
    LayoutHelp,
}

impl Action {
    pub const ALL: [Self; 4] = [Self::Next, Self::Toggle, Self::Settings, Self::LayoutHelp];

    pub fn setting(self) -> &'static str {
        match self {
            Self::Next => "shortcut-next",
            Self::Toggle => "shortcut-toggle",
            Self::Settings => "shortcut-settings",
            Self::LayoutHelp => "shortcut-layout-help",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Shortcut {
    pub modifiers: Modifiers,
    pub key: u16,
}

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Shortcuts([Option<Shortcut>; Action::ALL.len()]);

impl Shortcuts {
    pub fn parse(&mut self, name: &str, value: &str) -> Result<bool, String> {
        let Some(action) = Action::ALL
            .into_iter()
            .find(|action| action.setting() == name)
        else {
            return Ok(false);
        };
        self.0[action as usize] = match value {
            "" | "false" => None,
            "true" if action == Action::Next => Some(Shortcut::parse("Ctrl+Alt+F11")?),
            value => Some(Shortcut::parse(value)?),
        };
        Ok(true)
    }

    pub fn bindings(&self) -> impl Iterator<Item = (Action, &Shortcut)> {
        Action::ALL
            .into_iter()
            .zip(&self.0)
            .filter_map(|(action, binding)| binding.as_ref().map(|binding| (action, binding)))
    }

    pub fn validate(&self) -> Result<(), String> {
        for (action, binding) in self.bindings() {
            if action == Action::LayoutHelp
                && !(binding.modifiers.ctrl || binding.modifiers.alt || binding.modifiers.win)
            {
                return Err(format!("{} requires Ctrl, Alt or Win", action.setting()));
            }
            if let Some((previous, _)) = self
                .bindings()
                .take_while(|(previous, _)| *previous != action)
                .find(|(_, other)| *other == binding)
            {
                return Err(format!(
                    "{} and {} use the same shortcut",
                    previous.setting(),
                    action.setting()
                ));
            }
        }
        Ok(())
    }
}

impl Shortcut {
    fn parse(text: &str) -> Result<Self, String> {
        let mut modifiers = Modifiers::default();
        let mut parts = text.split('+').map(str::trim).peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let key =
                    native_key(part).ok_or_else(|| format!("unsupported shortcut key: {part}"))?;
                return Ok(Self { modifiers, key });
            }
            let flag = match part {
                "Ctrl" | "Control" => &mut modifiers.ctrl,
                "Alt" | "Option" => &mut modifiers.alt,
                "Shift" => &mut modifiers.shift,
                "Win" | "Command" | "Meta" => &mut modifiers.win,
                _ => return Err(format!("unknown shortcut modifier: {part}")),
            };
            if *flag {
                return Err(format!("duplicate shortcut modifier: {part}"));
            }
            *flag = true;
        }
        Err("shortcut needs a key".into())
    }
}

fn scan_code(code: &str) -> Option<(u16, bool)> {
    let single = (code.len() == 1).then_some(code);
    if let Some(letter) = code
        .strip_prefix("Key")
        .or(single)
        .filter(|value| value.len() == 1 && value.as_bytes()[0].is_ascii_uppercase())
    {
        let rows = [(0x10, "QWERTYUIOP"), (0x1e, "ASDFGHJKL"), (0x2c, "ZXCVBNM")];
        return rows
            .into_iter()
            .find_map(|(start, row)| row.find(letter).map(|offset| start + offset as u16))
            .map(|scan| (scan, false));
    }
    if let Some(digit) = code
        .strip_prefix("Digit")
        .or(single)
        .filter(|value| value.len() == 1)
    {
        return "1234567890"
            .find(digit)
            .map(|offset| (2 + offset as u16, false));
    }
    if let Some(function) = code
        .strip_prefix('F')
        .and_then(|value| value.parse::<u16>().ok())
    {
        return match function {
            1..=10 => Some((0x3a + function, false)),
            11..=12 => Some((0x57 + function - 11, false)),
            _ => None,
        };
    }
    Some(match code {
        "Escape" => (0x01, false),
        "Minus" => (0x0c, false),
        "Equal" => (0x0d, false),
        "Backspace" => (0x0e, false),
        "Tab" => (0x0f, false),
        "BracketLeft" => (0x1a, false),
        "BracketRight" => (0x1b, false),
        "Enter" => (0x1c, false),
        "Semicolon" => (0x27, false),
        "Quote" => (0x28, false),
        "Backquote" => (0x29, false),
        "Backslash" => (0x2b, false),
        "Comma" => (0x33, false),
        "Period" => (0x34, false),
        "Slash" => (0x35, false),
        "Space" => (0x39, false),
        "IntlRo" => (0x73, false),
        "IntlYen" => (0x7d, false),
        "Home" => (0x47, true),
        "ArrowUp" => (0x48, true),
        "PageUp" => (0x49, true),
        "ArrowLeft" => (0x4b, true),
        "ArrowRight" => (0x4d, true),
        "End" => (0x4f, true),
        "ArrowDown" => (0x50, true),
        "PageDown" => (0x51, true),
        "Insert" => (0x52, true),
        "Delete" => (0x53, true),
        "NonConvert" => (0x7b, false),
        "Convert" => (0x79, false),
        _ => return None,
    })
}

#[cfg(windows)]
fn native_key(code: &str) -> Option<u16> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, VK_CAPITAL, VK_F12, VK_NUMLOCK, VK_PAUSE, VK_SCROLL,
        VK_SNAPSHOT,
    };
    match code {
        "Pause" => return Some(VK_PAUSE),
        "ScrollLock" => return Some(VK_SCROLL),
        "CapsLock" => return Some(VK_CAPITAL),
        "NumLock" => return Some(VK_NUMLOCK),
        "PrintScreen" => return Some(VK_SNAPSHOT),
        _ => (),
    }
    let (scan, extended) = scan_code(code)?;
    let scan = u32::from(scan) | if extended { 0xe000 } else { 0 };
    let key = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) } as u16;
    (key != 0 && key != VK_F12).then_some(key)
}

#[cfg(target_os = "macos")]
fn native_key(code: &str) -> Option<u16> {
    let (scan, extended) = scan_code(code)?;
    crate::macos::shortcut_key(scan, extended)
}

pub(crate) fn migrate(binding: &serde_json::Value) -> Result<Option<String>, String> {
    if binding.is_null() {
        return Ok(None);
    }
    let code = binding["code"].as_str().ok_or("shortcut code is missing")?;
    let mut parts = Vec::new();
    for (field, label) in [
        ("ctrl", "Ctrl"),
        ("shift", "Shift"),
        ("alt", "Alt"),
        ("win", "Meta"),
    ] {
        match binding.get(field).and_then(serde_json::Value::as_bool) {
            Some(true) => parts.push(label),
            Some(false) => (),
            None => return Err(format!("shortcut {field} must be a boolean")),
        }
    }
    parts.push(code);
    let text = parts.join("+");
    Shortcut::parse(&text)?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn special_keys_can_toggle_conversion_without_modifiers() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            VK_CAPITAL, VK_NUMLOCK, VK_PAUSE, VK_SCROLL, VK_SNAPSHOT,
        };

        for (name, key) in [
            ("Pause", VK_PAUSE),
            ("ScrollLock", VK_SCROLL),
            ("CapsLock", VK_CAPITAL),
            ("NumLock", VK_NUMLOCK),
            ("PrintScreen", VK_SNAPSHOT),
        ] {
            let mut shortcuts = Shortcuts::default();
            shortcuts.parse("shortcut-toggle", name).unwrap();
            shortcuts.validate().unwrap();
            assert_eq!(
                shortcuts.bindings().next(),
                Some((
                    Action::Toggle,
                    &Shortcut {
                        modifiers: Modifiers::default(),
                        key,
                    },
                )),
                "{name}"
            );
        }
    }

    #[test]
    fn legacy_next_and_modifier_aliases_are_checked_for_duplicates() {
        let mut shortcuts = Shortcuts::default();
        shortcuts.parse("shortcut-next", "true").unwrap();
        shortcuts
            .parse("shortcut-toggle", "Option+Control+F11")
            .unwrap();
        assert!(shortcuts.validate().is_err());
        shortcuts
            .parse("shortcut-toggle", "Ctrl+Shift+KeyK")
            .unwrap();
        shortcuts.parse("shortcut-settings", "Alt+ArrowUp").unwrap();
        assert!(shortcuts.validate().is_ok());
        assert_eq!(shortcuts.bindings().count(), 3);
        assert!(shortcuts.parse("shortcut-next", "Ctrl+Ctrl+KeyK").is_err());
        assert!(shortcuts.parse("shortcut-next", "Ctrl+ShiftLeft").is_err());
        shortcuts.parse("shortcut-next", "false").unwrap();
        assert_eq!(shortcuts.bindings().count(), 2);
    }
}
