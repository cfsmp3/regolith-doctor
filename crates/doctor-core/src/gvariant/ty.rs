//! GVariant type strings.

use std::fmt;

/// Deepest nesting of containers accepted in a type or a value, as GLib
/// limits it.
pub const MAX_DEPTH: usize = 128;

/// One complete GVariant type, kept as its type string (`s`, `as`,
/// `a{sv}`, `(ii)`, ...). Indefinite types (`*`, `?`, `r`) are valid
/// types but never the type of a value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Type(String);

impl Type {
    /// Parses a type string holding exactly one complete type.
    pub fn parse(text: &str) -> Option<Type> {
        match scan(text.as_bytes(), 0) {
            Some(len) if len == text.len() => Some(Type(text.to_owned())),
            _ => None,
        }
    }

    /// A type known to be valid, such as a literal in code.
    pub(crate) fn of(text: &str) -> Type {
        debug_assert!(Type::parse(text).is_some(), "{text}");
        Type(text.to_owned())
    }

    /// The type string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first character, which tells the kind of type.
    pub fn class(&self) -> u8 {
        self.0.as_bytes()[0]
    }

    /// Whether the type holds no `*`, `?` or `r`.
    pub fn is_definite(&self) -> bool {
        !self.0.bytes().any(|b| matches!(b, b'*' | b'?' | b'r'))
    }

    /// How many levels of nesting the type holds, as GLib counts them for
    /// its limit: one for a basic type, a variant or the empty tuple, one
    /// more for each array or maybe, and one more than its deepest member
    /// for a tuple or dictionary entry.
    pub fn depth(&self) -> usize {
        match self.class() {
            b'a' | b'm' => 1 + self.element().depth(),
            b'(' | b'{' => 1 + self.items().iter().map(Type::depth).max().unwrap_or(0),
            _ => 1,
        }
    }

    /// Whether this is an array type.
    pub fn is_array(&self) -> bool {
        self.class() == b'a'
    }

    /// Whether this is a maybe type.
    pub fn is_maybe(&self) -> bool {
        self.class() == b'm'
    }

    /// Whether this is a tuple type.
    pub fn is_tuple(&self) -> bool {
        self.class() == b'('
    }

    /// Whether this is a dictionary entry type.
    pub fn is_dict_entry(&self) -> bool {
        self.class() == b'{'
    }

    /// The element type of an array or maybe type.
    ///
    /// # Panics
    ///
    /// When the type is neither.
    pub fn element(&self) -> Type {
        assert!(self.is_array() || self.is_maybe(), "{self} has no element");
        Type(self.0[1..].to_owned())
    }

    /// The member types of a tuple, or the key and value types of a
    /// dictionary entry; empty for any other type.
    pub fn items(&self) -> Vec<Type> {
        if !self.is_tuple() && !self.is_dict_entry() {
            return Vec::new();
        }
        let bytes = self.0.as_bytes();
        let mut items = Vec::new();
        let mut pos = 1;
        while pos < bytes.len() - 1 {
            let len = scan(bytes, pos).expect("a valid type");
            items.push(Type(self.0[pos..pos + len].to_owned()));
            pos += len;
        }
        items
    }

    /// The alignment of the type's serialised form.
    pub fn alignment(&self) -> usize {
        match self.class() {
            b'b' | b'y' | b's' | b'o' | b'g' => 1,
            b'n' | b'q' => 2,
            b'i' | b'u' | b'h' => 4,
            b'x' | b't' | b'd' | b'v' => 8,
            b'a' | b'm' => self.element().alignment(),
            _ => self.items().iter().map(Type::alignment).max().unwrap_or(1),
        }
    }

    /// The size of the type's serialised form when every value of the type
    /// has the same size; `None` otherwise.
    pub fn fixed_size(&self) -> Option<usize> {
        match self.class() {
            b'b' | b'y' => Some(1),
            b'n' | b'q' => Some(2),
            b'i' | b'u' | b'h' => Some(4),
            b'x' | b't' | b'd' => Some(8),
            b'(' | b'{' => {
                let items = self.items();
                if items.is_empty() {
                    return Some(1);
                }
                let mut size = 0;
                for item in &items {
                    size = align(size, item.alignment()) + item.fixed_size()?;
                }
                Some(align(size, self.alignment()))
            }
            _ => None,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Rounds `offset` up to a multiple of `alignment` (a power of two).
pub(crate) fn align(offset: usize, alignment: usize) -> usize {
    (offset + alignment - 1) & !(alignment - 1)
}

/// The length of the complete type starting at `pos`, if one does.
pub(crate) fn scan(bytes: &[u8], pos: usize) -> Option<usize> {
    scan_depth(bytes, pos, 0)
}

fn scan_depth(bytes: &[u8], pos: usize, depth: usize) -> Option<usize> {
    if depth > MAX_DEPTH {
        return None;
    }
    match *bytes.get(pos)? {
        b'b' | b'y' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'h' | b'd' | b's' | b'o'
        | b'g' | b'v' | b'*' | b'?' | b'r' => Some(1),
        b'a' | b'm' => Some(1 + scan_depth(bytes, pos + 1, depth + 1)?),
        b'(' => {
            let mut end = pos + 1;
            while *bytes.get(end)? != b')' {
                end += scan_depth(bytes, end, depth + 1)?;
            }
            Some(end + 1 - pos)
        }
        b'{' => {
            let key = *bytes.get(pos + 1)?;
            if !b"bynqiuxthdsog?".contains(&key) {
                return None;
            }
            let value = scan_depth(bytes, pos + 2, depth + 1)?;
            (*bytes.get(pos + 2 + value)? == b'}').then_some(value + 3)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_types_only() {
        for good in [
            "s",
            "as",
            "a{sv}",
            "(ii)",
            "()",
            "mmi",
            "a(sa{sv})",
            "{sd}",
            "*",
            "r",
        ] {
            assert!(Type::parse(good).is_some(), "{good}");
        }
        for bad in ["", "z", "a", "(i", "{vs}", "{s}", "ss", "{sss}", "m", "a{s"] {
            assert!(Type::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn items_alignment_and_fixed_size() {
        let t = Type::of("(yqs)");
        assert_eq!(
            t.items().iter().map(Type::as_str).collect::<Vec<_>>(),
            ["y", "q", "s"]
        );
        assert_eq!(t.alignment(), 2);
        assert_eq!(t.fixed_size(), None);
        assert_eq!(Type::of("(yi)").fixed_size(), Some(8));
        assert_eq!(Type::of("(iy)").fixed_size(), Some(8));
        assert_eq!(Type::of("()").fixed_size(), Some(1));
        assert_eq!(Type::of("{yd}").fixed_size(), Some(16));
        assert_eq!(Type::of("ax").alignment(), 8);
        // Only tuples and entries have items.
        assert!(Type::of("as").items().is_empty());
    }

    #[test]
    fn types_nest_128_deep_at_most() {
        let nested = |n: usize| format!("{}i", "a".repeat(n));
        assert!(Type::parse(&nested(128)).is_some());
        assert!(Type::parse(&nested(129)).is_none());
    }
}
