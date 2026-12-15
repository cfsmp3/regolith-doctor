//! Variable tables and replacement, as each window manager does them.
//!
//! - i3 gathers every `set` and `set_from_resource` line of a file first and
//!   then replaces the names in the whole file at once, ignoring case: at
//!   each position the nearest name wins, a longer name ahead of a shorter
//!   one and, between names of one length, the newer one. Replacement is a
//!   single pass, so a value is never expanded again.
//! - sway replaces line by line, names compared with their case, longest
//!   first. `$$` stands for a literal `$` and `\$` keeps a `$` unreplaced.

/// The variables a window manager knows at one point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    /// Names with their leading `$`, and values, in lookup order.
    vars: Vec<(String, String)>,
}

impl Table {
    /// Defines or redefines a variable the way i3 stores it: a new name goes
    /// after every longer one and ahead of the names of its own length.
    pub fn define_i3(&mut self, name: &str, value: &str) {
        if let Some(var) = self.vars.iter_mut().find(|(n, _)| n == name) {
            var.1 = value.to_owned();
            return;
        }
        let at = self
            .vars
            .iter()
            .position(|(n, _)| name.len() >= n.len())
            .unwrap_or(self.vars.len());
        self.vars.insert(at, (name.to_owned(), value.to_owned()));
    }

    /// Defines or redefines a variable the way sway stores it: longest
    /// names first.
    pub fn define_sway(&mut self, name: &str, value: &str) {
        if let Some(var) = self.vars.iter_mut().find(|(n, _)| n == name) {
            var.1 = value.to_owned();
            return;
        }
        let at = self
            .vars
            .iter()
            .position(|(n, _)| name.len() > n.len())
            .unwrap_or(self.vars.len());
        self.vars.insert(at, (name.to_owned(), value.to_owned()));
    }

    /// Replaces the variables in `text` as i3 does.
    pub fn expand_i3(&self, text: &str) -> String {
        self.replace_i3(text).0
    }

    /// The names (with their `$`, as defined) whose values replace text in
    /// `text` under i3's rule, each once, in the order they first replace.
    pub fn uses_i3(&self, text: &str) -> Vec<String> {
        self.names(self.replace_i3(text).1)
    }

    /// i3's replacement, with the index of every variable that replaced.
    fn replace_i3(&self, text: &str) -> (String, Vec<usize>) {
        let lower = text.to_ascii_lowercase();
        let names: Vec<String> = self
            .vars
            .iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        let mut out = String::with_capacity(text.len());
        let mut used = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let mut nearest: Option<(usize, usize)> = None;
            for (index, name) in names.iter().enumerate() {
                if name.is_empty() {
                    continue;
                }
                if let Some(found) = lower[at..].find(name.as_str()) {
                    if nearest.is_none_or(|(pos, _)| found < pos) {
                        nearest = Some((found, index));
                    }
                }
            }
            let Some((found, index)) = nearest else {
                out.push_str(&text[at..]);
                break;
            };
            out.push_str(&text[at..at + found]);
            out.push_str(&self.vars[index].1);
            used.push(index);
            at += found + self.vars[index].0.len();
        }
        (out, used)
    }

    /// Replaces the variables in `text` as sway does.
    pub fn expand_sway(&self, text: &str) -> String {
        self.replace_sway(text).0
    }

    /// The names (with their `$`) whose values replace text in `text` under
    /// sway's rule, each once, in the order they first replace.
    pub fn uses_sway(&self, text: &str) -> Vec<String> {
        self.names(self.replace_sway(text).1)
    }

    /// sway's replacement, with the index of every variable that replaced.
    fn replace_sway(&self, text: &str) -> (String, Vec<usize>) {
        let mut s = text.to_owned();
        let mut used = Vec::new();
        let mut find = 0;
        while let Some(off) = s[find..].find('$') {
            let at = find + off;
            let bytes = s.as_bytes();
            // A `$` after one backslash is kept; after two it is replaced.
            if at > 0 && bytes[at - 1] == b'\\' && !(at > 1 && bytes[at - 2] == b'\\') {
                find = at + 1;
                continue;
            }
            if bytes.get(at + 1) == Some(&b'$') {
                s.remove(at);
                find = at + 1;
                continue;
            }
            match self
                .vars
                .iter()
                .position(|(n, _)| s[at..].starts_with(n.as_str()))
            {
                Some(index) => {
                    let (name, value) = &self.vars[index];
                    s.replace_range(at..at + name.len(), value);
                    used.push(index);
                    find = at + value.len();
                }
                None => find = at + 1,
            }
        }
        (s, used)
    }

    /// The names of the variables at `indexes`, each once, in order.
    fn names(&self, indexes: Vec<usize>) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for index in indexes {
            let name = &self.vars[index].0;
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }
}

/// Whether a character may be part of a variable name in a message: the
/// names Regolith uses are made of letters, digits, `_`, `-` and `.`.
fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// The `$name`s left in a line after replacement, each once, in order,
/// without the `$`. Names shaped like environment variables (capitals,
/// digits and `_`) are left out: in a command they are the shell's.
pub fn leftovers(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (at, _) in text.match_indices('$') {
        let name: String = text[at + 1..]
            .chars()
            .take_while(|&c| name_char(c))
            .collect();
        let name = name.trim_end_matches(['.', '-']).to_owned();
        if name.is_empty()
            || name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i3_ignores_case_and_prefers_longer_then_newer_names() {
        let mut t = Table::default();
        t.define_i3("$a", "A");
        t.define_i3("$ab", "AB");
        assert_eq!(t.expand_i3("x $ab $a $AB"), "x AB A AB");
        t.define_i3("$Mod", "Mod4");
        t.define_i3("$mod", "Mod1");
        // Same length, same position: the newer name wins.
        assert_eq!(t.expand_i3("$mod+x"), "Mod1+x");
        // A prefix of a longer word still matches.
        assert_eq!(t.expand_i3("$modx"), "Mod1x");
        // One pass: values are not expanded again.
        t.define_i3("$b", "$a");
        assert_eq!(t.expand_i3("$b"), "$a");
    }

    #[test]
    fn sway_is_case_sensitive_and_honours_escapes() {
        let mut t = Table::default();
        t.define_sway("$a", "A");
        t.define_sway("$ab", "AB");
        assert_eq!(t.expand_sway("$ab $a $AB"), "AB A $AB");
        assert_eq!(t.expand_sway("$$a \\$a \\\\$a"), "$a \\$a \\\\A");
        t.define_sway("$a", "new");
        assert_eq!(t.expand_sway("$a"), "new");
    }

    #[test]
    fn the_names_that_replace_are_listed_in_order() {
        let mut t = Table::default();
        t.define_i3("$a", "A");
        t.define_i3("$ab", "AB");
        t.define_i3("$c", "$a");
        assert_eq!(t.uses_i3("$C $AB $a $ab x"), ["$c", "$ab", "$a"]);
        assert!(t.uses_i3("nothing").is_empty());
        let mut t = Table::default();
        t.define_sway("$a", "A");
        t.define_sway("$ab", "AB");
        assert_eq!(t.uses_sway("$ab $A \\$a $$a $a"), ["$ab", "$a"]);
    }

    #[test]
    fn leftovers_skip_environment_names() {
        assert_eq!(
            leftovers("bindsym $mod+x exec $i3-wm.foo $HOME $( $x."),
            ["mod", "i3-wm.foo", "x"]
        );
    }

    #[test]
    fn an_empty_name_replaces_nothing_and_leftovers_come_once() {
        let mut table = Table::default();
        table.define_i3("", "x");
        assert_eq!(table.expand_i3("set $a b"), "set $a b");
        assert_eq!(leftovers("exec $prog $prog"), ["prog"]);
    }
}
