//! The number syntax kanshi accepts: C's `strtol` (base 10) and `strtof`
//! in the C locale, and `strtok` for splitting `mode` and `position`.

/// C's `isspace` in the C locale.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Whether `strtol(s, &end, 10)` converts all of a non-empty `s` without
/// overflowing a 64-bit `long`.
pub(crate) fn is_int(s: &[u8]) -> bool {
    let mut i = s.iter().take_while(|&&b| is_space(b)).count();
    let negative = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = &s[i..];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let mut value: i128 = 0;
    for &d in digits {
        value = value * 10 + i128::from(d - b'0');
        if value > i128::from(i64::MAX) + 1 {
            return false;
        }
    }
    negative || value <= i128::from(i64::MAX)
}

/// The result of `strtof`: how many bytes it consumed (0 when nothing
/// converts) and whether it set `ERANGE`.
pub(crate) struct Float {
    pub end: usize,
    pub range_error: bool,
}

/// `strtof(s, &end)` in the C locale.
pub(crate) fn strtof(s: &[u8]) -> Float {
    let none = Float {
        end: 0,
        range_error: false,
    };
    let start = s.iter().take_while(|&&b| is_space(b)).count();
    let mut i = start;
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let rest = &s[i..];
    let lower = |n: usize| rest.get(..n).map(<[u8]>::to_ascii_lowercase);
    if lower(8).as_deref() == Some(b"infinity") {
        return ok(i + 8);
    }
    if lower(3).as_deref() == Some(b"inf") {
        return ok(i + 3);
    }
    if lower(3).as_deref() == Some(b"nan") {
        let mut end = i + 3;
        if s.get(end) == Some(&b'(') {
            let inner = s[end + 1..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            if s.get(end + 1 + inner) == Some(&b')') {
                end += inner + 2;
            }
        }
        return ok(end);
    }
    let hex = rest.len() > 2
        && rest[0] == b'0'
        && matches!(rest[1], b'x' | b'X')
        && (rest[2].is_ascii_hexdigit()
            || (rest[2] == b'.' && rest.get(3).is_some_and(u8::is_ascii_hexdigit)));
    if hex {
        return hex_float(s, i + 2);
    }
    let digit = |b: &u8| b.is_ascii_digit();
    let int_digits = rest.iter().take_while(|b| digit(b)).count();
    let mut j = i + int_digits;
    let mut frac_digits = 0;
    if s.get(j) == Some(&b'.') {
        frac_digits = s[j + 1..].iter().take_while(|b| digit(b)).count();
        if int_digits + frac_digits > 0 {
            j += 1 + frac_digits;
        }
    }
    if int_digits + frac_digits == 0 {
        return none;
    }
    let mantissa_end = j;
    if matches!(s.get(j), Some(b'e' | b'E')) {
        let mut k = j + 1;
        if matches!(s.get(k), Some(b'+' | b'-')) {
            k += 1;
        }
        let exp_digits = s[k.min(s.len())..].iter().take_while(|b| digit(b)).count();
        if exp_digits > 0 {
            j = k + exp_digits;
        }
    }
    let text = String::from_utf8_lossy(&s[i..j]);
    let value: f32 = text.parse().unwrap_or(0.0);
    let nonzero = s[i..mantissa_end].iter().any(|b| matches!(b, b'1'..=b'9'));
    Float {
        end: j,
        range_error: out_of_range(value, nonzero),
    }
}

fn ok(end: usize) -> Float {
    Float {
        end,
        range_error: false,
    }
}

/// `ERANGE`: an overflow to infinity, or an underflow to zero or a
/// subnormal value.
fn out_of_range(value: f32, nonzero: bool) -> bool {
    value.is_infinite() || (nonzero && (value == 0.0 || value.is_subnormal()))
}

/// A hexadecimal float, its digits starting at `i`.
fn hex_float(s: &[u8], mut i: usize) -> Float {
    let mut mantissa = 0f64;
    let mut exponent: i64 = 0;
    let mut nonzero = false;
    let mut seen_point = false;
    while let Some(&b) = s.get(i) {
        if b == b'.' && !seen_point {
            seen_point = true;
        } else if let Some(d) = (b as char).to_digit(16) {
            nonzero |= d != 0;
            mantissa = mantissa * 16.0 + f64::from(d);
            if seen_point {
                exponent -= 4;
            }
        } else {
            break;
        }
        i += 1;
    }
    if matches!(s.get(i), Some(b'p' | b'P')) {
        let mut k = i + 1;
        let negative = s.get(k) == Some(&b'-');
        if matches!(s.get(k), Some(b'+' | b'-')) {
            k += 1;
        }
        let digits = s[k.min(s.len())..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits > 0 {
            let text = String::from_utf8_lossy(&s[k..k + digits]);
            let value: i64 = text.parse().unwrap_or(i64::MAX / 2);
            exponent = exponent.saturating_add(if negative { -value } else { value });
            i = k + digits;
        }
    }
    let power = i32::try_from(exponent.clamp(-10_000, 10_000)).unwrap_or(0);
    let value = (mantissa * 2f64.powi(power)) as f32;
    Float {
        end: i,
        range_error: out_of_range(value, nonzero),
    }
}

/// Whether `strtof` converts all of a non-empty `s` without `ERANGE`.
pub(crate) fn is_float(s: &[u8]) -> bool {
    let float = strtof(s);
    !s.is_empty() && float.end == s.len() && !float.range_error
}

/// C's `strtok` over a string it keeps a position in.
pub(crate) struct Tokens<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> Tokens<'a> {
    pub fn new(s: &'a [u8]) -> Self {
        Tokens { s, pos: 0 }
    }

    /// The next token ending at one of `delims`, skipping leading ones.
    pub fn next(&mut self, delims: &[u8]) -> Option<&'a [u8]> {
        while self.pos < self.s.len() && delims.contains(&self.s[self.pos]) {
            self.pos += 1;
        }
        if self.pos >= self.s.len() {
            return None;
        }
        let start = self.pos;
        match self.s[start..].iter().position(|b| delims.contains(b)) {
            Some(len) => {
                self.pos = start + len + 1;
                Some(&self.s[start..start + len])
            }
            None => {
                self.pos = self.s.len();
                Some(&self.s[start..])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        for good in [
            "0",
            "-10",
            "+5",
            " 7",
            "9223372036854775807",
            "-9223372036854775808",
        ] {
            assert!(is_int(good.as_bytes()), "{good}");
        }
        for bad in ["", "+", "1 ", "1.0", "0x10", "9223372036854775808", "1,"] {
            assert!(!is_int(bad.as_bytes()), "{bad}");
        }
    }

    #[test]
    fn floats() {
        for good in [
            "0", "1.5", ".5", "5.", "1e3", "-2", "inf", "NaN", "nan(x1)", "0x1p3", "1e38",
        ] {
            assert!(is_float(good.as_bytes()), "{good}");
        }
        for bad in ["", "x", "1e", "1.5x", "1e39", "1e-50", ".", "0x", "1 "] {
            assert!(!is_float(bad.as_bytes()), "{bad}");
        }
        assert_eq!(strtof(b"60Hz").end, 2);
        assert_eq!(strtof(b"Hz").end, 0);
        assert_eq!(strtof(b"0x").end, 1);
    }

    #[test]
    fn tokens() {
        let mut t = Tokens::new(b"x1920x1080@60");
        assert_eq!(t.next(b"x"), Some(&b"1920"[..]));
        assert_eq!(t.next(b"@"), Some(&b"1080"[..]));
        assert_eq!(t.next(b""), Some(&b"60"[..]));
        let mut t = Tokens::new(b"1920x1080@");
        t.next(b"x");
        t.next(b"@");
        assert_eq!(t.next(b""), None);
    }

    #[test]
    fn overflows_infinities_partial_nans_and_hexadecimal_floats_as_c_reads_them() {
        // Each expectation is what glibc's strtol and strtof give.
        assert!(!is_int(b"99999999999999999999"));
        assert!(!is_int(b"-99999999999999999999"));
        let end = |s: &[u8]| strtof(s).end;
        assert_eq!(end(b"infinity"), 8);
        assert_eq!(end(b"INFINITYx"), 8);
        assert_eq!(end(b"nan(ab"), 3);
        assert_eq!(end(b"0x.8"), 4);
        assert_eq!(end(b"0x1.8p1"), 7);
        assert_eq!(end(b"0x1p+3"), 6);
        assert_eq!(end(b"0x1p"), 3);
        assert_eq!(end(b"0x1p-2"), 6);
        assert_eq!(end(b"0x.8p0x"), 6);
        for (s, range_error) in [
            (&b"0x1p-200"[..], true),
            (b"0x1p200", true),
            (b"0x1.8p1", false),
        ] {
            assert_eq!(
                strtof(s).range_error,
                range_error,
                "{}",
                String::from_utf8_lossy(s)
            );
        }
    }
}
