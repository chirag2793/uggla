//! Key names a bot may press, and what DevTools needs to make each one behave like a real key:
//! the DOM `key` and `code`, the Windows virtual key code (without it Enter does not submit a
//! form and arrows do not move a caret), and the text a printable key types.

use uggla_sandbox::browser_qa::KeyModifier;

/// One key as DevTools dispatches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyDef {
    pub key: String,
    pub code: String,
    pub virtual_key: i32,
    /// What pressing the key types, if anything.
    pub text: Option<String>,
}

/// A named key: (canonical name, aliases, code, Windows virtual key, text).
type NamedKey = (
    &'static str,
    &'static [&'static str],
    &'static str,
    i32,
    Option<&'static str>,
);

const NAMED: &[NamedKey] = &[
    ("Enter", &["return"], "Enter", 13, Some("\r")),
    ("Tab", &[], "Tab", 9, None),
    ("Escape", &["esc"], "Escape", 27, None),
    ("Backspace", &[], "Backspace", 8, None),
    ("Delete", &["del"], "Delete", 46, None),
    ("Insert", &[], "Insert", 45, None),
    ("ArrowUp", &["up"], "ArrowUp", 38, None),
    ("ArrowDown", &["down"], "ArrowDown", 40, None),
    ("ArrowLeft", &["left"], "ArrowLeft", 37, None),
    ("ArrowRight", &["right"], "ArrowRight", 39, None),
    ("Home", &[], "Home", 36, None),
    ("End", &[], "End", 35, None),
    ("PageUp", &[], "PageUp", 33, None),
    ("PageDown", &[], "PageDown", 34, None),
    (" ", &["space", "spacebar"], "Space", 32, Some(" ")),
];

/// The key a modifier itself is, pressed before the main key and released after it.
#[must_use]
pub fn modifier_key(m: KeyModifier) -> KeyDef {
    let (key, code, vk) = match m {
        KeyModifier::Alt => ("Alt", "AltLeft", 18),
        KeyModifier::Control => ("Control", "ControlLeft", 17),
        KeyModifier::Meta => ("Meta", "MetaLeft", 91),
        KeyModifier::Shift => ("Shift", "ShiftLeft", 16),
    };
    KeyDef {
        key: key.into(),
        code: code.into(),
        virtual_key: vk,
        text: None,
    }
}

/// Looks up `name` (case-insensitive for named keys, `F1`-`F12`, or exactly one character) and
/// applies the modifiers: Shift upper-cases a letter, and Control, Alt or Meta make a shortcut
/// that types nothing.
pub fn key_def(name: &str, modifiers: &[KeyModifier]) -> Result<KeyDef, String> {
    let shortcut = modifiers.iter().any(|m| {
        matches!(
            m,
            KeyModifier::Control | KeyModifier::Alt | KeyModifier::Meta
        )
    });
    let shift = modifiers.contains(&KeyModifier::Shift);
    let lower = name.to_ascii_lowercase();
    let mut def = if let Some((key, _, code, vk, text)) = NAMED.iter().find(|(key, aliases, ..)| {
        key.eq_ignore_ascii_case(name) || aliases.contains(&lower.as_str())
    }) {
        KeyDef {
            key: (*key).into(),
            code: (*code).into(),
            virtual_key: *vk,
            text: text.map(str::to_string),
        }
    } else if let Some(n) = lower
        .strip_prefix('f')
        .and_then(|d| d.parse::<i32>().ok())
        .filter(|n| (1..=12).contains(n))
    {
        KeyDef {
            key: format!("F{n}"),
            code: format!("F{n}"),
            virtual_key: 111 + n,
            text: None,
        }
    } else {
        let mut chars = name.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return Err(format!(
                "unknown key `{}`; use a key name such as Enter, Tab, Escape, ArrowDown, \
                 Backspace, PageDown or F5, or a single character",
                name.chars().take(40).collect::<String>()
            ));
        };
        if c.is_control() {
            return Err("a control character is not a key; use its name, such as Enter".into());
        }
        let (code, vk) = if c.is_ascii_alphabetic() {
            let up = c.to_ascii_uppercase();
            (format!("Key{up}"), up as i32)
        } else if c.is_ascii_digit() {
            (format!("Digit{c}"), c as i32)
        } else {
            (String::new(), 0)
        };
        let shown = if shift && c.is_ascii_alphabetic() {
            c.to_ascii_uppercase()
        } else {
            c
        };
        KeyDef {
            key: shown.to_string(),
            code,
            virtual_key: vk,
            text: Some(shown.to_string()),
        }
    };
    if shortcut {
        def.text = None;
    }
    Ok(def)
}

/// The DevTools modifier bit mask for a set of modifiers.
#[must_use]
pub fn modifier_bits(modifiers: &[KeyModifier]) -> u8 {
    modifiers.iter().fold(0, |bits, m| bits | m.devtools_bit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_types_a_carriage_return_with_its_virtual_key_so_forms_submit() {
        let enter = key_def("enter", &[]).unwrap();
        assert_eq!(
            enter,
            KeyDef {
                key: "Enter".into(),
                code: "Enter".into(),
                virtual_key: 13,
                text: Some("\r".into()),
            }
        );
        assert_eq!(key_def("Return", &[]).unwrap(), enter);
    }

    #[test]
    fn navigation_keys_carry_codes_and_type_nothing() {
        for (name, vk) in [
            ("ArrowDown", 40),
            ("tab", 9),
            ("Esc", 27),
            ("PageUp", 33),
            ("F5", 116),
        ] {
            let def = key_def(name, &[]).unwrap();
            assert_eq!(def.virtual_key, vk, "{name}");
            assert_eq!(def.text, None, "{name}");
        }
    }

    #[test]
    fn characters_type_themselves_and_shift_upper_cases_letters() {
        let a = key_def("a", &[]).unwrap();
        assert_eq!(
            (a.code.as_str(), a.virtual_key, a.text.as_deref()),
            ("KeyA", 65, Some("a"))
        );
        let big = key_def("a", &[KeyModifier::Shift]).unwrap();
        assert_eq!((big.key.as_str(), big.text.as_deref()), ("A", Some("A")));
        let seven = key_def("7", &[]).unwrap();
        assert_eq!((seven.code.as_str(), seven.virtual_key), ("Digit7", 55));
        assert_eq!(key_def("é", &[]).unwrap().text.as_deref(), Some("é"));
        assert_eq!(key_def("space", &[]).unwrap().text.as_deref(), Some(" "));
    }

    #[test]
    fn shortcuts_type_nothing() {
        let select_all = key_def("a", &[KeyModifier::Control]).unwrap();
        assert_eq!(select_all.text, None);
        assert_eq!(select_all.virtual_key, 65);
        assert_eq!(key_def("Enter", &[KeyModifier::Meta]).unwrap().text, None);
        assert_eq!(
            modifier_bits(&[KeyModifier::Control, KeyModifier::Shift]),
            2 | 8
        );
    }

    #[test]
    fn unknown_names_and_control_characters_are_refused() {
        assert!(key_def("Hyper", &[]).unwrap_err().contains("unknown key"));
        assert!(key_def("ab", &[]).is_err());
        assert!(key_def("", &[]).is_err());
        assert!(key_def("\n", &[]).is_err());
        assert!(key_def("F13", &[]).is_err());
    }
}
