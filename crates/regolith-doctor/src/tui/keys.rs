//! Turning the bytes a terminal sends into keys.
//!
//! Arrows and the other cursor keys come as `ESC [ …` or `ESC O …`; both
//! forms mean the same key. A lone `ESC` is the Escape key, which is only
//! known once no further byte follows it soon: [`Decoder::flush`] settles
//! it.

/// A key the front end tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Esc,
    /// Ctrl-C, which arrives as a byte in raw mode.
    Interrupt,
    Char(char),
    /// Anything else: function keys, other control bytes, unknown
    /// sequences.
    Other,
}

/// Decodes keys from terminal input that may arrive in pieces.
#[derive(Debug, Default)]
pub struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    /// Adds input and returns the keys it completes. A sequence that may
    /// still go on is kept for the next call.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.pending.extend_from_slice(bytes);
        let mut keys = Vec::new();
        let mut at = 0;
        while at < self.pending.len() {
            match decode(&self.pending[at..]) {
                Some((key, used)) => {
                    keys.extend(key);
                    at += used;
                }
                None => break,
            }
        }
        self.pending.drain(..at);
        keys
    }

    /// Whether input is held back, waiting for the rest of a sequence.
    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Settles held-back input once nothing more came: a lone `ESC` is
    /// the Escape key; the start of a sequence that never finished is an
    /// Escape followed by nothing useful.
    pub fn flush(&mut self) -> Vec<Key> {
        let keys = match self.pending.first() {
            Some(0x1b) => vec![Key::Esc],
            Some(_) => vec![Key::Other],
            None => Vec::new(),
        };
        self.pending.clear();
        keys
    }
}

/// Decodes the key at the start of `bytes`: the key (none for a byte that
/// is skipped) and the bytes it used, or `None` when more input is needed.
fn decode(bytes: &[u8]) -> Option<(Option<Key>, usize)> {
    let first = *bytes.first()?;
    match first {
        0x1b => escape(bytes),
        0x03 => Some((Some(Key::Interrupt), 1)),
        b'\r' | b'\n' => Some((Some(Key::Enter), 1)),
        0x00..=0x1f | 0x7f => Some((Some(Key::Other), 1)),
        0x20..=0x7e => Some((Some(Key::Char(char::from(first))), 1)),
        _ => utf8(bytes),
    }
}

/// A sequence that starts with `ESC`.
fn escape(bytes: &[u8]) -> Option<(Option<Key>, usize)> {
    match bytes.get(1) {
        None => None,
        Some(b'[') => csi(bytes),
        Some(b'O') => {
            let last = *bytes.get(2)?;
            let key = match last {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                b'M' => Key::Enter,
                _ => Key::Other,
            };
            Some((Some(key), 3))
        }
        // Escape followed by another key: the Escape stands alone.
        Some(_) => Some((Some(Key::Esc), 1)),
    }
}

/// A control sequence `ESC [ parameters final`.
fn csi(bytes: &[u8]) -> Option<(Option<Key>, usize)> {
    let mut end = 2;
    loop {
        let byte = *bytes.get(end)?;
        match byte {
            0x20..=0x3f => end += 1,
            0x40..=0x7e => break,
            // Not a sequence after all: drop what was read.
            _ => return Some((Some(Key::Other), end)),
        }
    }
    let params = &bytes[2..end];
    let first: Option<u32> = params
        .split(|&b| b == b';')
        .next()
        .and_then(|p| std::str::from_utf8(p).ok())
        .and_then(|p| p.parse().ok());
    let key = match bytes[end] {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'~' => match first {
            Some(1 | 7) => Key::Home,
            Some(4 | 8) => Key::End,
            Some(5) => Key::PageUp,
            Some(6) => Key::PageDown,
            _ => Key::Other,
        },
        _ => Key::Other,
    };
    Some((Some(key), end + 1))
}

/// A character outside ASCII, in UTF-8.
fn utf8(bytes: &[u8]) -> Option<(Option<Key>, usize)> {
    let len = match bytes[0] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Some((Some(Key::Other), 1)),
    };
    if bytes.len() < len {
        // A continuation byte that is not one cannot be completed.
        if bytes[1..].iter().any(|b| b & 0xc0 != 0x80) {
            return Some((Some(Key::Other), 1));
        }
        return None;
    }
    match std::str::from_utf8(&bytes[..len]) {
        Ok(text) => Some((text.chars().next().map(Key::Char), len)),
        Err(_) => Some((Some(Key::Other), 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(input: &[u8]) -> Vec<Key> {
        let mut decoder = Decoder::default();
        let mut keys = decoder.feed(input);
        keys.extend(decoder.flush());
        keys
    }

    #[test]
    fn both_arrow_encodings_mean_the_same_key() {
        assert_eq!(keys(b"\x1b[A\x1bOA"), [Key::Up, Key::Up]);
        assert_eq!(keys(b"\x1b[B\x1bOB"), [Key::Down, Key::Down]);
        assert_eq!(keys(b"\x1b[1;5A"), [Key::Up]);
    }

    #[test]
    fn paging_and_jumping_keys() {
        assert_eq!(
            keys(b"\x1b[5~\x1b[6~\x1b[H\x1b[F\x1b[1~\x1b[4~\x1bOH\x1bOF"),
            [
                Key::PageUp,
                Key::PageDown,
                Key::Home,
                Key::End,
                Key::Home,
                Key::End,
                Key::Home,
                Key::End
            ]
        );
    }

    #[test]
    fn a_lone_escape_waits_for_the_flush() {
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\x1b").is_empty());
        assert!(decoder.is_pending());
        assert_eq!(decoder.flush(), [Key::Esc]);
        assert!(!decoder.is_pending());
    }

    #[test]
    fn a_sequence_split_across_reads_is_one_key() {
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\x1b").is_empty());
        assert!(decoder.feed(b"[").is_empty());
        assert_eq!(decoder.feed(b"B"), [Key::Down]);
    }

    #[test]
    fn control_bytes_and_characters() {
        assert_eq!(
            keys(b"\x03\rq \x1b\x1b"),
            [
                Key::Interrupt,
                Key::Enter,
                Key::Char('q'),
                Key::Char(' '),
                Key::Esc,
                Key::Esc
            ]
        );
        assert_eq!(keys("é".as_bytes()), [Key::Char('é')]);
        assert_eq!(keys(b"\x1b[99z\x01"), [Key::Other, Key::Other]);
    }

    #[test]
    fn the_other_cursor_keys_and_unknown_sequences() {
        assert_eq!(
            keys(b"\x1bOC\x1bOD\x1bOM\x1bOx\x1b[C\x1b[D\x1b[9~"),
            [
                Key::Right,
                Key::Left,
                Key::Enter,
                Key::Other,
                Key::Right,
                Key::Left,
                Key::Other
            ]
        );
        // A byte that cannot be part of a sequence ends it.
        assert_eq!(
            keys(b"\x1b[1\x01q"),
            [Key::Other, Key::Other, Key::Char('q')]
        );
    }

    #[test]
    fn characters_of_three_and_four_bytes_and_broken_utf8() {
        assert_eq!(keys("€😀".as_bytes()), [Key::Char('€'), Key::Char('😀')]);
        // A byte that starts no character, an overlong form, and a
        // character cut by a byte that cannot continue it.
        assert_eq!(keys(b"\xff"), [Key::Other]);
        assert_eq!(keys(b"\xe0\x80\x80"), [Key::Other, Key::Other, Key::Other]);
        assert_eq!(keys(b"\xe2\x41"), [Key::Other, Key::Char('A')]);
        // The start of a character waits for the rest; flushed alone, it is
        // nothing useful.
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\xe2\x82").is_empty());
        assert_eq!(decoder.flush(), [Key::Other]);
        assert_eq!(decoder.flush(), []);
    }
}
