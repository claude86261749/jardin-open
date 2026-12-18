//! Key names as the model writes them (`"Enter"`, `"Control+a"`, `"Shift+Tab"`), turned into
//! the key events Chromium wants. The names are Playwright's, so the declarations' examples
//! keep working.

use crate::toolset::ToolError;

/// One key: its `key` and `code` values, Windows key code, and the text it types (if any).
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub key: String,
    pub code: String,
    pub key_code: i64,
    pub text: Option<String>,
}

/// The modifier bit of a modifier key (CDP's `modifiers`): Alt 1, Control 2, Meta 4, Shift 8.
pub fn modifier_bit(key: &str) -> Option<i64> {
    match key {
        "Alt" => Some(1),
        "Control" => Some(2),
        "Meta" => Some(4),
        "Shift" => Some(8),
        _ => None,
    }
}

fn named(name: &str) -> Option<(&'static str, &'static str, i64, Option<&'static str>)> {
    Some(match name {
        "Enter" => ("Enter", "Enter", 13, Some("\r")),
        "Tab" => ("Tab", "Tab", 9, None),
        "Escape" => ("Escape", "Escape", 27, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "Insert" => ("Insert", "Insert", 45, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "PageUp" => ("PageUp", "PageUp", 33, None),
        "PageDown" => ("PageDown", "PageDown", 34, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "Space" => (" ", "Space", 32, Some(" ")),
        "Shift" => ("Shift", "ShiftLeft", 16, None),
        "Control" => ("Control", "ControlLeft", 17, None),
        "Alt" => ("Alt", "AltLeft", 18, None),
        "Meta" => ("Meta", "MetaLeft", 91, None),
        "CapsLock" => ("CapsLock", "CapsLock", 20, None),
        "ContextMenu" => ("ContextMenu", "ContextMenu", 93, None),
        "F1" => ("F1", "F1", 112, None),
        "F2" => ("F2", "F2", 113, None),
        "F3" => ("F3", "F3", 114, None),
        "F4" => ("F4", "F4", 115, None),
        "F5" => ("F5", "F5", 116, None),
        "F6" => ("F6", "F6", 117, None),
        "F7" => ("F7", "F7", 118, None),
        "F8" => ("F8", "F8", 119, None),
        "F9" => ("F9", "F9", 120, None),
        "F10" => ("F10", "F10", 121, None),
        "F11" => ("F11", "F11", 122, None),
        "F12" => ("F12", "F12", 123, None),
        _ => return None,
    })
}

/// The punctuation of a US keyboard: (unshifted, shifted, code, key code).
const PUNCT: &[(char, char, &str, i64)] = &[
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
    ('`', '~', "Backquote", 192),
];

const SHIFTED_DIGITS: &str = ")!@#$%^&*(";

/// A key by name or by the one character it types; `shift` gives the shifted character.
pub fn key(name: &str, shift: bool) -> Option<Key> {
    let name = if name == "ControlOrMeta" {
        "Control"
    } else {
        name
    };
    if let Some((key, code, key_code, text)) = named(name) {
        return Some(Key {
            key: key.into(),
            code: code.into(),
            key_code,
            text: text.map(str::to_string),
        });
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let k = |key: char, code: String, key_code: i64| Key {
        key: key.into(),
        code,
        key_code,
        text: Some(key.into()),
    };
    if c.is_ascii_alphabetic() {
        let up = c.to_ascii_uppercase();
        let typed = if shift { up } else { c.to_ascii_lowercase() };
        return Some(k(
            if c.is_ascii_uppercase() { c } else { typed },
            format!("Key{up}"),
            up as i64,
        ));
    }
    if let Some(d) = c.to_digit(10) {
        return Some(k(c, format!("Digit{d}"), 48 + d as i64));
    }
    if let Some(i) = SHIFTED_DIGITS.find(c) {
        return Some(k(c, format!("Digit{i}"), 48 + i as i64));
    }
    if let Some((plain, shifted, code, kc)) = PUNCT.iter().find(|(p, s, _, _)| *p == c || *s == c) {
        let ch = if shift && c == *plain { *shifted } else { c };
        return Some(k(ch, (*code).into(), *kc));
    }
    // Any other character: typed as text, without a key code.
    Some(Key {
        key: c.into(),
        code: String::new(),
        key_code: 0,
        text: Some(c.into()),
    })
}

/// `"Control+Shift+a"` → modifiers and the key, split as Playwright splits (`"Shift++"` is
/// Shift and `+`).
pub fn combo(spec: &str) -> Result<(Vec<Key>, Key), ToolError> {
    let mut parts: Vec<String> = Vec::new();
    let mut building = String::new();
    for c in spec.chars() {
        if c == '+' && !building.is_empty() {
            parts.push(std::mem::take(&mut building));
        } else {
            building.push(c);
        }
    }
    parts.push(building);
    let unknown = |p: &str| ToolError::error(format!("Keyboard.press: Unknown key: \"{p}\""));
    let main = parts.pop().unwrap_or_default();
    let mut mods = Vec::new();
    for p in &parts {
        let k = key(p, false).ok_or_else(|| unknown(p))?;
        if modifier_bit(&k.key).is_none() {
            return Err(unknown(p));
        }
        mods.push(k);
    }
    let shift = mods.iter().any(|m| m.key == "Shift");
    let main = key(&main, shift).ok_or_else(|| unknown(&main))?;
    Ok((mods, main))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let (m, k) = combo("Enter").unwrap();
        assert!(m.is_empty());
        assert_eq!(
            (k.key.as_str(), k.key_code, k.text.as_deref()),
            ("Enter", 13, Some("\r"))
        );
        let (m, k) = combo("Control+a").unwrap();
        assert_eq!(m[0].key, "Control");
        assert_eq!((k.key.as_str(), k.code.as_str()), ("a", "KeyA"));
        let (_, k) = combo("Shift+a").unwrap();
        assert_eq!(k.text.as_deref(), Some("A"));
        let (m, k) = combo("Shift++").unwrap();
        assert_eq!((m.len(), k.key.as_str()), (1, "+"));
        assert_eq!(combo("PageDown").unwrap().1.key_code, 34);
        assert_eq!(combo("é").unwrap().1.text.as_deref(), Some("é"));
        assert!(
            combo("Foo")
                .unwrap_err()
                .to_string()
                .contains("Unknown key: \"Foo\"")
        );
        assert!(combo("a+b").is_err());
    }
}
