//! Preparing text for a pane: characters the terminal cannot show, tabs in
//! patch lines, and wrapping prose at the frame.

use unicode_width::UnicodeWidthChar;

/// How text may be drawn on this terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Charset {
    /// Whether the locale is UTF-8; otherwise only printable ASCII is drawn.
    pub utf8: bool,
}

impl Charset {
    /// UTF-8 is decided by the first of `LC_ALL`, `LC_CTYPE` and `LANG` that
    /// holds a value: the locale is UTF-8 when it says `UTF-8` or `utf8`, in
    /// any case.
    pub fn from_locale(var: impl Fn(&str) -> Option<String>) -> Charset {
        let value = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .filter_map(&var)
            .find(|value| !value.is_empty())
            .unwrap_or_default()
            .to_ascii_lowercase();
        Charset {
            utf8: value.contains("utf-8") || value.contains("utf8"),
        }
    }

    /// The character as drawn: control characters never reach the
    /// terminal, and without UTF-8 nothing beyond printable ASCII does.
    fn show(self, c: char) -> char {
        let printable = if self.utf8 {
            !c.is_control()
        } else {
            c.is_ascii_graphic() || c == ' '
        };
        if printable { c } else { '?' }
    }

    /// A line of text as drawn, with tabs taken as single blanks.
    pub fn clean(self, text: &str) -> String {
        text.chars()
            .map(|c| if c == '\t' { ' ' } else { self.show(c) })
            .collect()
    }

    /// A patch line as drawn: each tab moves to the next column that is a
    /// multiple of eight.
    pub fn patch_line(self, line: &str) -> String {
        let mut out = String::new();
        let mut column = 0;
        for c in line.chars() {
            if c == '\t' {
                let next = (column / 8 + 1) * 8;
                out.extend(std::iter::repeat_n(' ', next - column));
                column = next;
            } else {
                let c = self.show(c);
                column += c.width().unwrap_or(0);
                out.push(c);
            }
        }
        out
    }

    /// Prose wrapped at `width` columns: lines break between words, and a
    /// word longer than the width is broken where it reaches the frame.
    pub fn wrap(self, text: &str, width: usize) -> Vec<String> {
        let width = width.max(1);
        let mut lines = Vec::new();
        for raw in text.split('\n') {
            wrap_line(&self.clean(raw), width, &mut lines);
        }
        if text.ends_with('\n') {
            lines.pop();
        }
        lines
    }
}

fn wrap_line(line: &str, width: usize, out: &mut Vec<String>) {
    if line.is_empty() {
        out.push(String::new());
        return;
    }
    let mut current = String::new();
    let mut used = 0;
    for word in tokens(line) {
        let w: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
        if used + w <= width {
            current.push_str(word);
            used += w;
            continue;
        }
        if word.starts_with(' ') {
            // Blanks at a break disappear.
            out.push(std::mem::take(&mut current).trim_end().to_owned());
            used = 0;
            continue;
        }
        if used > 0 {
            out.push(std::mem::take(&mut current).trim_end().to_owned());
            used = 0;
        }
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if used + cw > width && used > 0 {
                out.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(c);
            used += cw;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

/// Words and the runs of blanks between them, in order.
fn tokens(line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut blank = None;
    for (i, c) in line.char_indices() {
        let is_blank = c == ' ';
        if blank.is_some_and(|b| b != is_blank) {
            tokens.push(&line[start..i]);
            start = i;
        }
        blank = Some(is_blank);
    }
    // The line is not empty, so a last token is left.
    tokens.push(&line[start..]);
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTF8: Charset = Charset { utf8: true };
    const ASCII: Charset = Charset { utf8: false };

    #[test]
    fn the_first_locale_variable_with_a_value_decides() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert!(Charset::from_locale(env(&[("LANG", "en_US.UTF-8")])).utf8);
        assert!(Charset::from_locale(env(&[("LC_CTYPE", "C.utf8"), ("LANG", "C")])).utf8);
        assert!(!Charset::from_locale(env(&[("LC_ALL", "C"), ("LANG", "C.UTF-8")])).utf8);
        assert!(Charset::from_locale(env(&[("LC_ALL", ""), ("LANG", "de_DE.Utf-8")])).utf8);
        assert!(!Charset::from_locale(env(&[])).utf8);
    }

    #[test]
    fn without_utf8_only_printable_ascii_is_drawn() {
        assert_eq!(ASCII.clean("caf\u{e9} \u{2192} ok"), "caf? ? ok");
        assert_eq!(UTF8.clean("caf\u{e9} \u{1b}[31m"), "caf\u{e9} ?[31m");
    }

    #[test]
    fn tabs_in_patch_lines_reach_the_next_stop_of_eight() {
        assert_eq!(UTF8.patch_line("+a\tb"), "+a      b");
        assert_eq!(UTF8.patch_line("\t"), "        ");
        assert_eq!(UTF8.patch_line("+1234567\tx"), "+1234567        x");
    }

    #[test]
    fn prose_wraps_between_words() {
        assert_eq!(
            UTF8.wrap("one two three four", 9),
            ["one two", "three", "four"]
        );
        assert_eq!(UTF8.wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(UTF8.wrap("a\n\nb\n", 10), ["a", "", "b"]);
    }

    #[test]
    fn blanks_at_a_break_disappear_and_a_long_word_starts_its_own_line() {
        assert_eq!(UTF8.wrap("abcd  efgh", 5), ["abcd", "efgh"]);
        assert_eq!(UTF8.wrap("ab cdefghij", 4), ["ab", "cdef", "ghij"]);
        assert_eq!(UTF8.wrap("a ", 4), ["a "]);
        assert_eq!(UTF8.wrap("abcd  ", 5), ["abcd"]);
    }
}
