//! The bytes a terminal program expects for a key, in the xterm convention.
use eframe::egui::{Key, Modifiers};
use lumen_terminal_core::InputMode;

const ESC: u8 = 0x1b;

/// How a key without text of its own is spelled after the escape character.
enum Spelling {
    /// `ESC [ A`, or `ESC O A` in application cursor mode.
    Cursor(char),
    /// `ESC O P`: the first four function keys.
    Function(char),
    /// `ESC [ 5 ~`
    Numbered(u8),
}

/// What to send for `key`, or `None` when it has no code or arrives as text.
pub(super) fn key_bytes(
    key: Key,
    modifiers: Modifiers,
    mode: InputMode,
    mac: bool,
) -> Option<Vec<u8>> {
    let single = match key {
        Key::Enter => Some(b'\r'),
        Key::Escape => Some(ESC),
        Key::Backspace if modifiers.ctrl => Some(0x08),
        Key::Backspace => Some(0x7f),
        Key::Tab if modifiers.shift => return Some(b"\x1b[Z".to_vec()),
        Key::Tab if !modifiers.ctrl => Some(b'\t'),
        _ if modifiers.ctrl => control_byte(key),
        _ => None,
    };
    if let Some(byte) = single {
        // Alt is sent as an escape character before the key.
        return Some(if modifiers.alt {
            vec![ESC, byte]
        } else {
            vec![byte]
        });
    }
    let only_alt = modifiers.alt && !modifiers.shift && !modifiers.ctrl;
    if only_alt && matches!(key, Key::ArrowLeft | Key::ArrowRight) {
        // Shells rarely bind Alt+arrow itself. Send what moves by a word in them.
        let left = key == Key::ArrowLeft;
        let word: &[u8] = match (mac, left) {
            (true, true) => b"\x1bb",
            (true, false) => b"\x1bf",
            (false, true) => b"\x1b[1;5D",
            (false, false) => b"\x1b[1;5C",
        };
        return Some(word.to_vec());
    }
    let held =
        1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.ctrl);
    let text = match (spelling(key)?, held) {
        (Spelling::Cursor(letter), 1) if mode.application_cursor => format!("\x1bO{letter}"),
        (Spelling::Cursor(letter), 1) => format!("\x1b[{letter}"),
        (Spelling::Function(letter), 1) => format!("\x1bO{letter}"),
        (Spelling::Cursor(letter) | Spelling::Function(letter), held) => {
            format!("\x1b[1;{held}{letter}")
        }
        (Spelling::Numbered(number), 1) => format!("\x1b[{number}~"),
        (Spelling::Numbered(number), held) => format!("\x1b[{number};{held}~"),
    };
    Some(text.into_bytes())
}

fn spelling(key: Key) -> Option<Spelling> {
    use Spelling::{Cursor, Function, Numbered};
    Some(match key {
        Key::ArrowUp => Cursor('A'),
        Key::ArrowDown => Cursor('B'),
        Key::ArrowRight => Cursor('C'),
        Key::ArrowLeft => Cursor('D'),
        Key::Home => Cursor('H'),
        Key::End => Cursor('F'),
        Key::Insert => Numbered(2),
        Key::Delete => Numbered(3),
        Key::PageUp => Numbered(5),
        Key::PageDown => Numbered(6),
        Key::F1 => Function('P'),
        Key::F2 => Function('Q'),
        Key::F3 => Function('R'),
        Key::F4 => Function('S'),
        Key::F5 => Numbered(15),
        Key::F6 => Numbered(17),
        Key::F7 => Numbered(18),
        Key::F8 => Numbered(19),
        Key::F9 => Numbered(20),
        Key::F10 => Numbered(21),
        Key::F11 => Numbered(23),
        Key::F12 => Numbered(24),
        _ => return None,
    })
}

fn control_byte(key: Key) -> Option<u8> {
    match key {
        Key::Space => Some(0x00),
        Key::OpenBracket => Some(0x1b),
        Key::Backslash => Some(0x1c),
        Key::CloseBracket => Some(0x1d),
        // Ctrl+^ and Ctrl+_, by the keys that carry them on a US layout.
        Key::Num6 => Some(0x1e),
        Key::Minus | Key::Slash => Some(0x1f),
        // Ctrl+A to Ctrl+Z are the bytes 1 to 26.
        _ => match key.name().as_bytes() {
            [letter @ b'A'..=b'Z'] => Some(letter - b'A' + 1),
            _ => None,
        },
    }
}

/// Pasted text. Enter is a carriage return to a terminal. A program that asked for
/// marked pastes gets the marks, and the text cannot contain an end mark itself.
pub(super) fn paste_bytes(text: &str, mode: InputMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.bracketed_paste {
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(key: Key, modifiers: Modifiers) -> String {
        let bytes = key_bytes(key, modifiers, InputMode::default(), false).unwrap_or_default();
        String::from_utf8(bytes).unwrap().replace('\x1b', "^[")
    }

    #[test]
    fn keys_are_spelled_the_way_xterm_does() {
        const NONE: Modifiers = Modifiers::NONE;
        const CTRL: Modifiers = Modifiers::CTRL;
        const ALT: Modifiers = Modifiers::ALT;
        const SHIFT: Modifiers = Modifiers::SHIFT;
        for (key, modifiers, expected) in [
            (Key::ArrowUp, NONE, "^[[A"),
            (Key::ArrowUp, SHIFT, "^[[1;2A"),
            (Key::ArrowRight, CTRL, "^[[1;5C"),
            (Key::ArrowUp, ALT, "^[[1;3A"),
            (Key::Home, NONE, "^[[H"),
            (Key::End, CTRL | SHIFT, "^[[1;6F"),
            (Key::Insert, NONE, "^[[2~"),
            (Key::Delete, CTRL, "^[[3;5~"),
            (Key::PageUp, NONE, "^[[5~"),
            (Key::F1, NONE, "^[OP"),
            (Key::F4, SHIFT, "^[[1;2S"),
            (Key::F5, NONE, "^[[15~"),
            (Key::F12, NONE, "^[[24~"),
            (Key::Tab, SHIFT, "^[[Z"),
            (Key::Backspace, ALT, "^[\x7f"),
            (Key::Backspace, CTRL, "\x08"),
            (Key::Enter, ALT, "^[\r"),
            (Key::Escape, NONE, "^["),
            (Key::A, CTRL, "\x01"),
            (Key::Z, CTRL, "\x1a"),
            (Key::C, CTRL | ALT, "^[\x03"),
            (Key::Space, CTRL, "\0"),
            (Key::OpenBracket, CTRL, "^["),
            (Key::Backslash, CTRL, "\x1c"),
            (Key::CloseBracket, CTRL, "\x1d"),
            (Key::Num6, CTRL, "\x1e"),
            (Key::Minus, CTRL | SHIFT, "\x1f"),
            // These arrive as text, or have no code.
            (Key::A, NONE, ""),
            (Key::B, ALT, ""),
            (Key::Period, CTRL, ""),
        ] {
            assert_eq!(sent(key, modifiers), expected, "{modifiers:?} {key:?}");
        }
    }

    #[test]
    fn alt_arrows_move_by_words_the_way_each_platforms_shells_expect() {
        let bytes = |key, mac| key_bytes(key, Modifiers::ALT, InputMode::default(), mac).unwrap();
        assert_eq!(bytes(Key::ArrowLeft, true), b"\x1bb");
        assert_eq!(bytes(Key::ArrowRight, true), b"\x1bf");
        assert_eq!(bytes(Key::ArrowLeft, false), b"\x1b[1;5D");
        assert_eq!(bytes(Key::ArrowRight, false), b"\x1b[1;5C");
    }

    #[test]
    fn programs_can_ask_for_other_arrows_and_marked_pastes() {
        let asked = InputMode {
            application_cursor: true,
            bracketed_paste: true,
        };
        let arrow = |modifiers| key_bytes(Key::ArrowUp, modifiers, asked, false).unwrap();
        assert_eq!(arrow(Modifiers::NONE), b"\x1bOA");
        assert_eq!(arrow(Modifiers::CTRL), b"\x1b[1;5A");
        assert_eq!(paste_bytes("a\r\nb\n", InputMode::default()), b"a\rb\r");
        assert_eq!(
            paste_bytes("x\x1b[201~rm\n", asked),
            b"\x1b[200~x[201~rm\r\x1b[201~",
            "pasted text cannot end the paste early"
        );
    }
}
