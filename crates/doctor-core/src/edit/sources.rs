//! Edits of apt source entries, one-line and deb822.
//!
//! An entry is found again by its line ([`Entry::line`](crate::sources::Entry::line):
//! the entry's line in a one-line file, the first field's line of a deb822
//! stanza) and changed by [`SourceOp`]s. The ops of every fix that touches
//! one entry are applied together, in order, to a model of its values;
//! only then are the splices worked out, so that fixes combine: two fixes
//! that each drop one of the two options of a one-line entry also drop
//! its brackets.
//!
//! What changes, and what does not:
//!
//! - A value that is replaced is replaced where it stands, and the line
//!   keeps its spacing. When the new value is already in the field (a
//!   deb822 field or a one-line entry's components), the old one is
//!   dropped instead, so no value appears twice.
//! - A dropped word takes the blanks that separated it with it; a
//!   continuation line left without words goes; a field left without
//!   values goes, with its continuation lines but not the comment lines
//!   between them.
//! - One-line options stay in their order and spelling; when the last one
//!   goes, the brackets and the blanks after them go too.
//! - A trailing comment stays, apart from the release upgrade's
//!   `disabled on upgrade to <codename>` note, which goes when the entry
//!   is re-enabled.
//!
//! Words are separated by blanks (space, tab, carriage return, vertical
//! tab, form feed). Values are compared with the text the readers in
//! [`sources`](crate::sources) produce.

use std::ops::Range;

use super::{EditError, Lines, Splice, is_blank};
use crate::sources::{Format, is_false, is_true};

/// A list-valued part of an entry. In a one-line entry the URI and the
/// suite are single words, the components are the words after them and
/// the architectures are the comma-separated values of the `arch=`
/// option; in a deb822 stanza each is the field of that name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `URIs`.
    Uris,
    /// `Suites`.
    Suites,
    /// `Components`.
    Components,
    /// `arch=` / `Architectures`.
    Architectures,
}

impl Field {
    fn deb822_name(self) -> &'static str {
        match self {
            Field::Uris => "uris",
            Field::Suites => "suites",
            Field::Components => "components",
            Field::Architectures => "architectures",
        }
    }
}

/// A source option that turns verification off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Override {
    /// `trusted=` / `Trusted:`.
    Trusted,
    /// `allow-insecure=` / `Allow-Insecure:`.
    AllowInsecure,
    /// `allow-weak=` / `Allow-Weak:`.
    AllowWeak,
}

impl Override {
    /// The option's name, lower case (the deb822 field name ignores case).
    pub fn name(self) -> &'static str {
        match self {
            Override::Trusted => "trusted",
            Override::AllowInsecure => "allow-insecure",
            Override::AllowWeak => "allow-weak",
        }
    }
}

/// One change to an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceOp {
    /// Replaces the value `from` of `field` with `to`. When `to` is already
    /// one of several values, `from` is dropped instead. Nothing happens
    /// when `from` is gone and `to` is there.
    Replace {
        /// The field.
        field: Field,
        /// The value to replace.
        from: String,
        /// The new value.
        to: String,
    },
    /// Makes `value` the field's only value: the first value becomes it and
    /// the others go.
    SetOnly {
        /// The field.
        field: Field,
        /// The value.
        value: String,
    },
    /// Adds `value` at the end of the field, unless it is there already.
    Append {
        /// The field.
        field: Field,
        /// The value.
        value: String,
    },
    /// Drops these values; the option or field goes when it is left empty.
    Remove {
        /// The field.
        field: Field,
        /// The values.
        values: Vec<String>,
    },
    /// Drops every occurrence of the option, or deb822 field, that is set
    /// to a true value.
    DropOverride(Override),
    /// Re-enables the entry: a commented-out one-line entry loses the
    /// comment introducer at its start and its upgrade note; a deb822
    /// stanza loses every `Enabled:` field set to a false value.
    Enable,
    /// Makes this the entry's whole `Signed-By` value, whatever it held:
    /// keyring paths, fingerprints or an inline key.
    ///
    /// - One-line: the `signed-by=` option the reader takes (the last)
    ///   gets the value in place of its own, keeping the spelling of its
    ///   name, and any other `signed-by=` goes. An entry without one gains
    ///   it after its last option, or gains `[signed-by=<value>]` before
    ///   its URI when it has no option list.
    /// - deb822: the `Signed-By:` field the reader takes (the first) gets
    ///   the value on its own line, and its continuation lines (an inline
    ///   key's) go, as does any other `Signed-By:` field. A stanza without
    ///   one gains `Signed-By: <value>` on a new line after the last line
    ///   of its `URIs`, `Suites` and `Components` fields.
    SetSignedBy(String),
}

/// The splices that make `ops` on the entry at `line` of a sources file.
pub fn edit_entry(
    format: Format,
    bytes: &[u8],
    line: u32,
    ops: &[SourceOp],
) -> Result<Vec<Splice>, EditError> {
    match format {
        Format::OneLine => edit_one_line(bytes, line, ops),
        Format::Deb822 => edit_deb822(bytes, line, ops),
    }
}

/// A word and its bytes.
#[derive(Debug, Clone)]
struct Word {
    span: Range<usize>,
    text: String,
}

/// The words of `bytes[range]`.
fn words(bytes: &[u8], range: Range<usize>) -> Vec<Word> {
    let mut words = Vec::new();
    let mut at = range.start;
    while at < range.end {
        if is_blank(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < range.end && !is_blank(bytes[at]) {
            at += 1;
        }
        words.push(Word {
            span: start..at,
            text: String::from_utf8_lossy(&bytes[start..at]).into_owned(),
        });
    }
    words
}

/// Offset after the blanks that start at `at`, up to `end`.
fn skip_blanks(bytes: &[u8], mut at: usize, end: usize) -> usize {
    while at < end && is_blank(bytes[at]) {
        at += 1;
    }
    at
}

/// Offset where the blanks that end at `at` start, down to `start`.
fn back_over_blanks(bytes: &[u8], mut at: usize, start: usize) -> usize {
    while at > start && is_blank(bytes[at - 1]) {
        at -= 1;
    }
    at
}

/// One value of a list being edited.
#[derive(Debug, Clone)]
struct Slot {
    /// The word it came from; `None` for an appended value.
    word: Option<usize>,
    value: String,
    dropped: bool,
}

/// The values of a field being edited.
#[derive(Debug, Clone)]
struct List {
    slots: Vec<Slot>,
    /// A field that holds exactly one value (a one-line URI or suite).
    single: bool,
}

impl List {
    fn new<'a>(values: impl IntoIterator<Item = &'a str>, single: bool) -> Self {
        List {
            slots: values
                .into_iter()
                .enumerate()
                .map(|(i, v)| Slot {
                    word: Some(i),
                    value: v.to_owned(),
                    dropped: false,
                })
                .collect(),
            single,
        }
    }

    fn live(&self) -> impl Iterator<Item = (usize, &Slot)> {
        self.slots.iter().enumerate().filter(|(_, s)| !s.dropped)
    }

    fn position(&self, value: &str) -> Option<usize> {
        self.live().find(|(_, s)| s.value == value).map(|(i, _)| i)
    }

    fn apply(&mut self, op: &SourceOp, line: u32) -> Result<(), EditError> {
        match op {
            SourceOp::Replace { from, to, .. } if from == to => {}
            SourceOp::Replace { from, to, .. } => match self.position(from) {
                Some(i) if !self.single && self.position(to).is_some() => {
                    self.slots[i].dropped = true;
                }
                Some(i) => self.slots[i].value.clone_from(to),
                None if self.position(to).is_some() => {}
                None => {
                    return Err(EditError::Mismatch {
                        line,
                        what: format!("no value `{from}` to replace"),
                    });
                }
            },
            SourceOp::SetOnly { value, .. } => {
                let live: Vec<usize> = self.live().map(|(i, _)| i).collect();
                match live.split_first() {
                    None => self.slots.push(Slot {
                        word: None,
                        value: value.clone(),
                        dropped: false,
                    }),
                    Some((&first, rest)) => {
                        self.slots[first].value.clone_from(value);
                        for &i in rest {
                            self.slots[i].dropped = true;
                        }
                    }
                }
            }
            SourceOp::Append { value, .. } => {
                if self.position(value).is_none() {
                    self.slots.push(Slot {
                        word: None,
                        value: value.clone(),
                        dropped: false,
                    });
                }
            }
            SourceOp::Remove { values, .. } => {
                for slot in &mut self.slots {
                    if values.contains(&slot.value) {
                        slot.dropped = true;
                    }
                }
            }
            SourceOp::DropOverride(_) | SourceOp::Enable | SourceOp::SetSignedBy(_) => {}
        }
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.live().next().is_none()
    }

    fn is_changed(&self, words: &[Word]) -> bool {
        self.slots.iter().any(|s| match s.word {
            None => true,
            Some(w) => s.dropped || s.value != words[w].text,
        })
    }

    /// Values replaced in place: `(word index, new value)`.
    fn replaced<'a>(&'a self, words: &'a [Word]) -> impl Iterator<Item = (usize, &'a str)> {
        self.slots.iter().filter_map(move |s| match s.word {
            Some(w) if !s.dropped && s.value != words[w].text => Some((w, s.value.as_str())),
            _ => None,
        })
    }

    /// Whether word `w` is kept.
    fn keeps(&self, w: usize) -> bool {
        self.slots.iter().any(|s| s.word == Some(w) && !s.dropped)
    }

    fn appended(&self) -> impl Iterator<Item = &str> {
        self.slots
            .iter()
            .filter(|s| s.word.is_none() && !s.dropped)
            .map(|s| s.value.as_str())
    }
}

fn field_of(op: &SourceOp) -> Option<Field> {
    match op {
        SourceOp::Replace { field, .. }
        | SourceOp::SetOnly { field, .. }
        | SourceOp::Append { field, .. }
        | SourceOp::Remove { field, .. } => Some(*field),
        SourceOp::DropOverride(_) | SourceOp::Enable | SourceOp::SetSignedBy(_) => None,
    }
}

/// The value the last [`SourceOp::SetSignedBy`] of `ops` sets, if any.
fn signed_by_of(ops: &[SourceOp]) -> Option<&str> {
    ops.iter().rev().find_map(|op| match op {
        SourceOp::SetSignedBy(value) => Some(value.as_str()),
        _ => None,
    })
}

// One-line entries.

/// A `key=value` word of a one-line option list.
#[derive(Debug, Clone)]
struct OptionWord {
    span: Range<usize>,
    /// The key, lower case.
    key: String,
    /// The non-empty comma-separated items of the value.
    items: Vec<Word>,
    value: String,
}

/// Where the parts of a one-line entry are.
#[derive(Debug)]
struct OneLine {
    line: Range<usize>,
    /// The comment introducer of a commented-out entry: its `#` and the
    /// `#`s and blanks after it.
    introducer: Option<Range<usize>>,
    /// `[` through `]`, and the option words.
    options: Option<(Range<usize>, Vec<OptionWord>)>,
    uri: Word,
    suite: Word,
    components: Vec<Word>,
    /// Offset of the `#` that starts the trailing comment.
    comment: Option<usize>,
}

fn parse_one_line(bytes: &[u8], line: Range<usize>) -> Option<OneLine> {
    let mut at = skip_blanks(bytes, line.start, line.end);
    let mut introducer = None;
    if bytes.get(at) == Some(&b'#') && at < line.end {
        let start = at;
        while at < line.end && (bytes[at] == b'#' || is_blank(bytes[at])) {
            at += 1;
        }
        introducer = Some(start..at);
    }
    let comment = bytes[at..line.end]
        .iter()
        .position(|&b| b == b'#')
        .map(|i| at + i);
    let end = comment.unwrap_or(line.end);
    let mut rest = words(bytes, at..end).into_iter();
    let kind = rest.next()?;
    if kind.text != "deb" && kind.text != "deb-src" {
        return None;
    }
    let after_kind = skip_blanks(bytes, kind.span.end, end);
    let (options, tail) = if bytes.get(after_kind) == Some(&b'[') && after_kind < end {
        // apt rejects an option list without its `]`; such an entry is
        // never edited.
        let close = after_kind + bytes[after_kind..end].iter().position(|&b| b == b']')?;
        let option_words = words(bytes, after_kind + 1..close)
            .into_iter()
            .filter_map(|word| {
                let eq = word.text.find('=')?;
                let value_start = word.span.start + eq + 1;
                let mut items = Vec::new();
                let mut item_start = value_start;
                for i in value_start..=word.span.end {
                    if i == word.span.end || bytes[i] == b',' {
                        if i > item_start {
                            items.push(Word {
                                span: item_start..i,
                                text: String::from_utf8_lossy(&bytes[item_start..i]).into_owned(),
                            });
                        }
                        item_start = i + 1;
                    }
                }
                Some(OptionWord {
                    key: word.text[..eq].to_ascii_lowercase(),
                    value: word.text[eq + 1..].to_owned(),
                    span: word.span,
                    items,
                })
            })
            .collect();
        (
            Some((after_kind..close + 1, option_words)),
            words(bytes, close + 1..end),
        )
    } else {
        (None, rest.collect())
    };
    let mut tail = tail.into_iter();
    let uri = tail.next()?;
    let suite = tail.next()?;
    Some(OneLine {
        line,
        introducer,
        options,
        uri,
        suite,
        components: tail.collect(),
        comment,
    })
}

/// Whether the text of a comment part is the release upgrade's note, as
/// the sources reader recognises it.
fn is_upgrade_note(text: &[u8]) -> bool {
    const NOTE: &str = "disabled on upgrade to";
    let text = String::from_utf8_lossy(text);
    text.trim_start().strip_prefix(NOTE).is_some_and(|rest| {
        rest.starts_with(char::is_whitespace) && rest.split_whitespace().next().is_some()
    })
}

/// The bytes to delete for the upgrade note of a trailing comment: the
/// `#` part that holds it, with the blanks before its `#`, through the end
/// of the line when it is the last part, else through its last non-blank
/// byte.
fn upgrade_note(bytes: &[u8], entry: &OneLine) -> Option<Range<usize>> {
    let comment = entry.comment?;
    let end = entry.line.end;
    // The comment's parts each follow one `#`; the reader takes the first
    // part that is the note.
    let hashes: Vec<usize> = (comment..end).filter(|&i| bytes[i] == b'#').collect();
    hashes.iter().enumerate().find_map(|(k, &hash)| {
        let text_end = hashes.get(k + 1).copied().unwrap_or(end);
        if !is_upgrade_note(&bytes[hash + 1..text_end]) {
            return None;
        }
        let start = back_over_blanks(bytes, hash, entry.line.start);
        let stop = if k + 1 == hashes.len() {
            end
        } else {
            back_over_blanks(bytes, text_end, hash + 1)
        };
        Some(start..stop)
    })
}

fn edit_one_line(bytes: &[u8], line: u32, ops: &[SourceOp]) -> Result<Vec<Splice>, EditError> {
    let lines = Lines::new(bytes);
    let number = line as usize;
    if number == 0 || number > lines.count() {
        return Err(EditError::NoEntry(line));
    }
    let entry = parse_one_line(bytes, lines.range(number)).ok_or(EditError::NoEntry(line))?;
    let words_of = |field: Field| -> Vec<Word> {
        match field {
            Field::Uris => vec![entry.uri.clone()],
            Field::Suites => vec![entry.suite.clone()],
            Field::Components => entry.components.clone(),
            Field::Architectures => arch_option(&entry)
                .map(|(_, word)| word.items.clone())
                .unwrap_or_default(),
        }
    };
    let fields = [
        Field::Uris,
        Field::Suites,
        Field::Components,
        Field::Architectures,
    ];
    let mut lists: Vec<(Field, Vec<Word>, List)> = fields
        .iter()
        .map(|&field| {
            let words = words_of(field);
            let single = matches!(field, Field::Uris | Field::Suites);
            let list = List::new(words.iter().map(|w| w.text.as_str()), single);
            (field, words, list)
        })
        .collect();
    let mut dropped_options: Vec<usize> = Vec::new();
    let mut enable = false;
    for op in ops {
        match op {
            SourceOp::DropOverride(name) => {
                if let Some((_, words)) = &entry.options {
                    for (i, word) in words.iter().enumerate() {
                        if word.key == name.name() && is_true(&word.value) {
                            dropped_options.push(i);
                        }
                    }
                }
            }
            SourceOp::Enable => enable = true,
            SourceOp::SetSignedBy(_) => {}
            _ => {
                let field = field_of(op).unwrap_or(Field::Uris);
                if field == Field::Architectures && arch_option(&entry).is_none() {
                    return Err(EditError::Mismatch {
                        line,
                        what: "the entry has no arch= option".to_owned(),
                    });
                }
                let (_, _, list) = lists
                    .iter_mut()
                    .find(|(f, ..)| *f == field)
                    .ok_or(EditError::NoEntry(line))?;
                list.apply(op, line)?;
            }
        }
    }

    let mut splices = Vec::new();
    if enable {
        if let Some(introducer) = &entry.introducer {
            splices.push(Splice::delete(introducer.clone()));
            if let Some(note) = upgrade_note(bytes, &entry) {
                splices.push(Splice::delete(note));
            }
        }
    }
    for (field, words, list) in &lists {
        if !list.is_changed(words) {
            continue;
        }
        match field {
            Field::Uris | Field::Suites | Field::Components => {
                for (w, value) in list.replaced(words) {
                    splices.push(Splice::replace(words[w].span.clone(), value));
                }
                // Components follow the suite, so a dropped one takes the
                // blanks before it.
                for (w, word) in words.iter().enumerate() {
                    if !list.keeps(w) {
                        let start = back_over_blanks(bytes, word.span.start, entry.line.start);
                        splices.push(Splice::delete(start..word.span.end));
                    }
                }
                let after = words.last().unwrap_or(&entry.suite).span.end;
                for value in list.appended() {
                    splices.push(Splice::insert(after, format!(" {value}")));
                }
            }
            Field::Architectures => {
                let Some((index, _)) = arch_option(&entry) else {
                    continue;
                };
                if list.is_empty() {
                    dropped_options.push(index);
                    continue;
                }
                splices.extend(comma_list_splices(words, list));
            }
        }
    }
    // A new `signed-by=` option, when the entry has none to set.
    let mut signed_option = None;
    if let Some(value) = signed_by_of(ops) {
        let existing: Vec<(usize, &OptionWord)> = entry
            .options
            .iter()
            .flat_map(|(_, words)| words.iter().enumerate())
            .filter(|(_, w)| w.key == "signed-by")
            .collect();
        match existing.split_last() {
            Some(((_, word), others)) => {
                if word.value != value {
                    let start = word.span.end - word.value.len();
                    splices.push(Splice::replace(start..word.span.end, value));
                }
                dropped_options.extend(others.iter().map(|(i, _)| *i));
            }
            None => signed_option = Some(format!("signed-by={value}")),
        }
    }
    if let (None, Some(option)) = (&entry.options, &signed_option) {
        splices.push(Splice::insert(entry.uri.span.start, format!("[{option}] ")));
    }
    if let Some((brackets, option_words)) = &entry.options {
        dropped_options.sort_unstable();
        dropped_options.dedup();
        let kept_last = (0..option_words.len())
            .rev()
            .find(|i| !dropped_options.contains(i));
        if let Some(option) = &signed_option {
            match kept_last {
                Some(i) => splices.push(Splice::insert(
                    option_words[i].span.end,
                    format!(" {option}"),
                )),
                // Every option goes, or there was none: the list holds the
                // new option alone.
                None => splices.push(Splice::replace(brackets.clone(), format!("[{option}]"))),
            }
        }
        if !dropped_options.is_empty() {
            // A kept `arch=` or `signed-by=` is the only option changed
            // inside the brackets, so these deletions never meet another
            // splice.
            if kept_last.is_none() {
                // No option left: the brackets go, with the blanks after
                // them, unless a new option takes their place.
                if signed_option.is_none() {
                    let end = skip_blanks(bytes, brackets.end, entry.line.end);
                    splices.push(Splice::delete(brackets.start..end));
                }
            } else {
                let spans: Vec<Range<usize>> =
                    option_words.iter().map(|w| w.span.clone()).collect();
                let kept: Vec<bool> = (0..spans.len())
                    .map(|i| !dropped_options.contains(&i))
                    .collect();
                for &i in &dropped_options {
                    splices.push(Splice::delete(word_deletion(
                        bytes,
                        &spans,
                        &kept,
                        i,
                        brackets.start + 1,
                    )));
                }
            }
        }
    }
    Ok(splices)
}

/// The option the reader takes the architectures from: the last `arch=`.
fn arch_option(entry: &OneLine) -> Option<(usize, &OptionWord)> {
    let (_, words) = entry.options.as_ref()?;
    words
        .iter()
        .enumerate()
        .rev()
        .find(|(_, w)| w.key == "arch")
}

/// Splices for a comma-separated list: replaced items in place, dropped
/// ones with the comma before them (after them for the first kept item),
/// appended ones after the last item.
fn comma_list_splices(items: &[Word], list: &List) -> Vec<Splice> {
    let appended: Vec<&str> = list.appended().collect();
    if let (Some(first), Some(last)) = (items.first(), items.last()) {
        if !appended.is_empty() && !(0..items.len()).any(|w| list.keeps(w)) {
            // Every value is replaced by the new ones: the list's bytes go
            // whole, commas included.
            return vec![Splice::replace(
                first.span.start..last.span.end,
                appended.join(","),
            )];
        }
    }
    let mut splices = Vec::new();
    for (w, value) in list.replaced(items) {
        splices.push(Splice::replace(items[w].span.clone(), value));
    }
    for (w, item) in items.iter().enumerate() {
        if list.keeps(w) {
            continue;
        }
        let kept_before = (0..w).rev().find(|&p| list.keeps(p));
        let range = match kept_before {
            Some(p) => items[p].span.end..item.span.end,
            None => match (w + 1..items.len()).find(|&n| list.keeps(n)) {
                Some(n) => item.span.start..items[n].span.start,
                None => item.span.clone(),
            },
        };
        splices.push(Splice::delete(range));
    }
    if let Some(last) = items.last() {
        for value in list.appended() {
            splices.push(Splice::insert(last.span.end, format!(",{value}")));
        }
    }
    splices
}

/// The bytes that delete word `i` of `spans` (words on one line, in
/// order) with the blanks that separate it from its neighbours: the
/// blanks before it when a kept word comes before it, else the blanks
/// after it when a kept word follows it, else only the word.
/// `line_start` bounds the blanks taken before the word.
fn word_deletion(
    bytes: &[u8],
    spans: &[Range<usize>],
    kept: &[bool],
    i: usize,
    line_start: usize,
) -> Range<usize> {
    let span = &spans[i];
    if kept[..i].iter().any(|&k| k) {
        back_over_blanks(bytes, span.start, line_start)..span.end
    } else if kept[i + 1..].iter().any(|&k| k) {
        // Up to the next word; a dropped word in between deletes itself.
        span.start..spans[i + 1].start
    } else {
        span.clone()
    }
}

// deb822 stanzas.

/// One field of a stanza: its lower-cased name, its lines (the field's
/// own line and its continuation lines) and its value words with their
/// line.
#[derive(Debug)]
struct FieldLines {
    name: String,
    lines: Vec<usize>,
    /// Offset just after the field's `:`.
    value_start: usize,
    words: Vec<(usize, Word)>,
}

impl FieldLines {
    fn text(&self) -> String {
        self.words
            .iter()
            .map(|(_, w)| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The stanzas of a deb822 file, as the sources reader splits them:
/// `#` lines are skipped, blank lines end a stanza, lines starting with a
/// space or tab continue the field before them, and other lines without
/// a `:` are ignored.
fn parse_deb822(bytes: &[u8]) -> Vec<Vec<FieldLines>> {
    let lines = Lines::new(bytes);
    let mut stanzas = Vec::new();
    let mut stanza: Vec<FieldLines> = Vec::new();
    for number in 1..=lines.count() {
        let range = lines.range(number);
        let raw = &bytes[range.clone()];
        if raw.first() == Some(&b'#') {
            continue;
        }
        if raw.iter().all(|&b| is_blank(b)) {
            if !stanza.is_empty() {
                stanzas.push(std::mem::take(&mut stanza));
            }
            continue;
        }
        if matches!(raw.first(), Some(b' ' | b'\t')) {
            if let Some(field) = stanza.last_mut() {
                field.lines.push(number);
                let content = words(bytes, range);
                if !(content.len() == 1 && content[0].text == ".") {
                    field.words.extend(content.into_iter().map(|w| (number, w)));
                }
            }
            continue;
        }
        let Some(colon) = raw.iter().position(|&b| b == b':') else {
            continue;
        };
        let name = String::from_utf8_lossy(&raw[..colon])
            .trim()
            .to_ascii_lowercase();
        let value_start = range.start + colon + 1;
        stanza.push(FieldLines {
            name,
            lines: vec![number],
            value_start,
            words: words(bytes, value_start..range.end)
                .into_iter()
                .map(|w| (number, w))
                .collect(),
        });
    }
    if !stanza.is_empty() {
        stanzas.push(stanza);
    }
    stanzas
}

fn edit_deb822(bytes: &[u8], line: u32, ops: &[SourceOp]) -> Result<Vec<Splice>, EditError> {
    let lines = Lines::new(bytes);
    let stanzas = parse_deb822(bytes);
    let stanza = stanzas
        .iter()
        .find(|s| s.first().is_some_and(|f| f.lines[0] == line as usize))
        .ok_or(EditError::NoEntry(line))?;
    let first_of = |name: &str| stanza.iter().position(|f| f.name == name);
    // Fields to remove whole, by index.
    let mut removed: Vec<usize> = Vec::new();
    let mut lists: Vec<(usize, List)> = Vec::new();
    for op in ops {
        match op {
            SourceOp::Enable => removed.extend(
                stanza
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.name == "enabled" && is_false(&f.text()))
                    .map(|(i, _)| i),
            ),
            SourceOp::DropOverride(name) => removed.extend(
                stanza
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.name == name.name() && is_true(&f.text()))
                    .map(|(i, _)| i),
            ),
            SourceOp::SetSignedBy(_) => {}
            _ => {
                let field = field_of(op).unwrap_or(Field::Uris);
                let index = first_of(field.deb822_name()).ok_or_else(|| EditError::Mismatch {
                    line,
                    what: format!("the stanza has no {} field", field.deb822_name()),
                })?;
                let position = match lists.iter().position(|(i, _)| *i == index) {
                    Some(position) => position,
                    None => {
                        let words = stanza[index].words.iter().map(|(_, w)| w.text.as_str());
                        lists.push((index, List::new(words, false)));
                        lists.len() - 1
                    }
                };
                lists[position].1.apply(op, line)?;
            }
        }
    }
    for (index, list) in &lists {
        if list.is_empty() {
            removed.push(*index);
        }
    }
    let mut splices = Vec::new();
    if let Some(value) = signed_by_of(ops) {
        let fields: Vec<usize> = (0..stanza.len())
            .filter(|&i| stanza[i].name == "signed-by")
            .collect();
        match fields.split_first() {
            Some((&kept, others)) => {
                removed.extend_from_slice(others);
                let field = &stanza[kept];
                if field.lines.len() > 1 || field.text() != value {
                    let own = lines.range(field.lines[0]);
                    splices.push(Splice::replace(
                        field.value_start..own.end,
                        format!(" {value}"),
                    ));
                    for &number in &field.lines[1..] {
                        splices.push(Splice::delete(lines.deletion(number)));
                    }
                }
            }
            None => {
                let after = stanza
                    .iter()
                    .filter(|f| matches!(f.name.as_str(), "uris" | "suites" | "components"))
                    .flat_map(|f| f.lines.iter().copied())
                    .max()
                    .ok_or(EditError::NoEntry(line))?;
                let end = lines.range(after).end;
                splices.push(if end < bytes.len() {
                    Splice::insert(end + 1, format!("Signed-By: {value}\n"))
                } else {
                    Splice::insert(end, format!("\nSigned-By: {value}"))
                });
            }
        }
    }
    removed.sort_unstable();
    removed.dedup();

    for &index in &removed {
        for &number in &stanza[index].lines {
            splices.push(Splice::delete(lines.deletion(number)));
        }
    }
    for (index, list) in &lists {
        if removed.contains(index) {
            continue;
        }
        let field = &stanza[*index];
        let words: Vec<Word> = field.words.iter().map(|(_, w)| w.clone()).collect();
        for (w, value) in list.replaced(&words) {
            splices.push(Splice::replace(words[w].span.clone(), value));
        }
        for &number in &field.lines {
            let on_line: Vec<usize> = (0..words.len())
                .filter(|&w| field.words[w].0 == number)
                .collect();
            if on_line.is_empty() || on_line.iter().any(|&w| list.keeps(w)) {
                let spans: Vec<Range<usize>> =
                    on_line.iter().map(|&w| words[w].span.clone()).collect();
                let kept: Vec<bool> = on_line.iter().map(|&w| list.keeps(w)).collect();
                for (k, &w) in on_line.iter().enumerate() {
                    if !list.keeps(w) {
                        let start = lines.range(number).start;
                        splices.push(Splice::delete(word_deletion(
                            bytes, &spans, &kept, k, start,
                        )));
                    }
                }
            } else if number == field.lines[0] {
                // The field's own line keeps its name.
                for &w in &on_line {
                    let start = back_over_blanks(bytes, words[w].span.start, field.value_start);
                    splices.push(Splice::delete(start..words[w].span.end));
                }
            } else {
                splices.push(Splice::delete(lines.deletion(number)));
            }
        }
        // Appended values follow the last value kept, which may sit on a
        // continuation line that stays, or the name when none is kept.
        let after = (0..words.len())
            .rev()
            .find(|&w| list.keeps(w))
            .map_or(field.value_start, |w| words[w].span.end);
        for value in list.appended() {
            splices.push(Splice::insert(after, format!(" {value}")));
        }
    }
    Ok(splices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::apply;

    fn one_line(text: &str, line: u32, ops: &[SourceOp]) -> String {
        let splices = edit_entry(Format::OneLine, text.as_bytes(), line, ops).unwrap();
        String::from_utf8(apply(text.as_bytes(), splices).unwrap()).unwrap()
    }

    fn deb822(text: &str, line: u32, ops: &[SourceOp]) -> String {
        let splices = edit_entry(Format::Deb822, text.as_bytes(), line, ops).unwrap();
        String::from_utf8(apply(text.as_bytes(), splices).unwrap()).unwrap()
    }

    fn replace(field: Field, from: &str, to: &str) -> SourceOp {
        SourceOp::Replace {
            field,
            from: from.into(),
            to: to.into(),
        }
    }

    const URI: &str = "https://archive.regolith-desktop.com/ubuntu/stable";

    #[test]
    fn one_line_tokens_change_where_they_stand() {
        let text = format!("# keep\ndeb  [arch=amd64]\t{URI}   plucky  v3.4 # tail\n");
        assert_eq!(
            one_line(
                &text,
                2,
                &[
                    replace(Field::Suites, "plucky", "resolute"),
                    replace(Field::Components, "v3.4", "v3.5"),
                ]
            ),
            format!("# keep\ndeb  [arch=amd64]\t{URI}   resolute  v3.5 # tail\n")
        );
        // Without a final newline, and with a component that becomes one
        // already listed.
        let text = format!("deb {URI} noble v3.4 v3.5");
        assert_eq!(
            one_line(&text, 1, &[replace(Field::Components, "v3.4", "v3.5")]),
            format!("deb {URI} noble v3.5")
        );
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::SetOnly {
                    field: Field::Components,
                    value: "main".into()
                }]
            ),
            format!("deb {URI} noble main")
        );
    }

    #[test]
    fn one_line_options_drop_in_order_and_take_the_brackets_last() {
        let text = format!("deb [Trusted=YES arch=amd64 allow-weak=yes] {URI} noble main\n");
        assert_eq!(
            one_line(&text, 1, &[SourceOp::DropOverride(Override::Trusted)]),
            format!("deb [arch=amd64 allow-weak=yes] {URI} noble main\n")
        );
        assert_eq!(
            one_line(&text, 1, &[SourceOp::DropOverride(Override::AllowWeak)]),
            format!("deb [Trusted=YES arch=amd64] {URI} noble main\n")
        );
        let text = format!("deb [ trusted=yes  allow-insecure=1 ]  {URI} noble main # c\n");
        assert_eq!(
            one_line(
                &text,
                1,
                &[
                    SourceOp::DropOverride(Override::Trusted),
                    SourceOp::DropOverride(Override::AllowInsecure)
                ]
            ),
            format!("deb {URI} noble main # c\n")
        );
        // A false value is not an override.
        let text = format!("deb [trusted=no] {URI} noble main\n");
        assert_eq!(
            one_line(&text, 1, &[SourceOp::DropOverride(Override::Trusted)]),
            text
        );
    }

    #[test]
    fn one_line_architectures() {
        let text = format!("deb [arch=amd64,i386 signed-by=/k.gpg] {URI} noble main\n");
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::Append {
                    field: Field::Architectures,
                    value: "arm64".into()
                }]
            ),
            format!("deb [arch=amd64,i386,arm64 signed-by=/k.gpg] {URI} noble main\n")
        );
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::Remove {
                    field: Field::Architectures,
                    values: vec!["amd64".into()]
                }]
            ),
            format!("deb [arch=i386 signed-by=/k.gpg] {URI} noble main\n")
        );
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::Remove {
                    field: Field::Architectures,
                    values: vec!["amd64".into(), "i386".into()]
                }]
            ),
            format!("deb [signed-by=/k.gpg] {URI} noble main\n")
        );
        let text = format!("deb [arch=i386] {URI} noble main\n");
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::Remove {
                    field: Field::Architectures,
                    values: vec!["i386".into()]
                }]
            ),
            format!("deb {URI} noble main\n")
        );
        // Every value dropped and another added.
        let drop_add = [
            SourceOp::Remove {
                field: Field::Architectures,
                values: vec!["i386".into(), "armhf".into()],
            },
            SourceOp::Append {
                field: Field::Architectures,
                value: "amd64".into(),
            },
        ];
        let text = format!("deb [arch=i386,armhf signed-by=/k.gpg] {URI} noble main\n");
        assert_eq!(
            one_line(&text, 1, &drop_add),
            format!("deb [arch=amd64 signed-by=/k.gpg] {URI} noble main\n")
        );
        let stanza = format!("Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\n");
        let text = format!("{stanza}Architectures: i386\n armhf\nSigned-By: /k.gpg\n");
        assert_eq!(
            deb822(&text, 1, &drop_add),
            format!("{stanza}Architectures: amd64\nSigned-By: /k.gpg\n")
        );
        let text = format!("{stanza}Architectures: arm64\n i386\n");
        assert_eq!(
            deb822(
                &text,
                1,
                &[
                    SourceOp::Remove {
                        field: Field::Architectures,
                        values: vec!["i386".into()],
                    },
                    SourceOp::Append {
                        field: Field::Architectures,
                        value: "amd64".into(),
                    },
                ]
            ),
            format!("{stanza}Architectures: arm64 amd64\n")
        );
    }

    #[test]
    fn one_line_entries_are_re_enabled_without_the_upgrade_note() {
        let text = format!("#  deb {URI} noble v3.4 # disabled on upgrade to resolute\n");
        assert_eq!(
            one_line(
                &text,
                1,
                &[
                    SourceOp::Enable,
                    replace(Field::Suites, "noble", "resolute"),
                    replace(Field::Components, "v3.4", "v3.5")
                ]
            ),
            format!("deb {URI} resolute v3.5\n")
        );
        let text = format!("# deb {URI} noble main # mine # disabled on upgrade to resolute");
        assert_eq!(
            one_line(&text, 1, &[SourceOp::Enable]),
            format!("deb {URI} noble main # mine")
        );
        // No note to take away.
        let text = format!("# deb {URI} noble main\n");
        assert_eq!(
            one_line(&text, 1, &[SourceOp::Enable]),
            format!("deb {URI} noble main\n")
        );
        let text = format!("# deb {URI} noble main #disabled on upgrade to resolute  # mine\n");
        assert_eq!(
            one_line(&text, 1, &[SourceOp::Enable]),
            format!("deb {URI} noble main  # mine\n")
        );
    }

    #[test]
    fn one_line_entries_that_apt_rejects_are_not_edited() {
        let text = format!("deb [arch=amd64 {URI} noble main\n");
        assert_eq!(
            edit_entry(
                Format::OneLine,
                text.as_bytes(),
                1,
                &[replace(Field::Suites, "noble", "resolute")]
            ),
            Err(EditError::NoEntry(1))
        );
        assert!(matches!(
            edit_entry(
                Format::OneLine,
                text.as_bytes(),
                1,
                &[replace(Field::Suites, "jammy", "resolute")]
            ),
            Err(EditError::NoEntry(1))
        ));
    }

    #[test]
    fn deb822_values_change_in_place_and_never_twice() {
        let text = format!(
            "# head\nTypes: deb\nURIs: {URI}\n# inside\nSuites: jammy\n  noble\nComponents:\tv3.2  v3.5\n\nTypes: deb\nURIs: x\nSuites: y\n"
        );
        assert_eq!(
            deb822(&text, 2, &[replace(Field::Suites, "jammy", "noble")]),
            format!(
                "# head\nTypes: deb\nURIs: {URI}\n# inside\nSuites:\n  noble\nComponents:\tv3.2  v3.5\n\nTypes: deb\nURIs: x\nSuites: y\n"
            )
        );
        assert_eq!(
            deb822(&text, 2, &[replace(Field::Suites, "noble", "jammy")]),
            format!(
                "# head\nTypes: deb\nURIs: {URI}\n# inside\nSuites: jammy\nComponents:\tv3.2  v3.5\n\nTypes: deb\nURIs: x\nSuites: y\n"
            )
        );
        assert_eq!(
            deb822(&text, 2, &[replace(Field::Components, "v3.2", "v3.4")]),
            format!(
                "# head\nTypes: deb\nURIs: {URI}\n# inside\nSuites: jammy\n  noble\nComponents:\tv3.4  v3.5\n\nTypes: deb\nURIs: x\nSuites: y\n"
            )
        );
        assert_eq!(
            deb822(&text, 2, &[replace(Field::Components, "v3.2", "v3.5")]),
            format!(
                "# head\nTypes: deb\nURIs: {URI}\n# inside\nSuites: jammy\n  noble\nComponents:\tv3.5\n\nTypes: deb\nURIs: x\nSuites: y\n"
            )
        );
    }

    #[test]
    fn deb822_fields_go_with_their_continuation_lines() {
        let text = format!(
            "Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\nTrusted: yes\nEnabled: no\nArchitectures: amd64\n i386\n# kept\n riscv64"
        );
        assert_eq!(
            deb822(
                &text,
                1,
                &[
                    SourceOp::Enable,
                    SourceOp::DropOverride(Override::Trusted),
                    SourceOp::Remove {
                        field: Field::Architectures,
                        values: vec!["amd64".into(), "i386".into(), "riscv64".into()]
                    }
                ]
            ),
            format!("Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\n# kept")
        );
        assert_eq!(
            deb822(
                &text,
                1,
                &[SourceOp::Remove {
                    field: Field::Architectures,
                    values: vec!["i386".into(), "riscv64".into()]
                }]
            ),
            format!(
                "Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\nTrusted: yes\nEnabled: no\nArchitectures: amd64\n# kept"
            )
        );
        assert_eq!(
            deb822(
                &text,
                1,
                &[SourceOp::Append {
                    field: Field::Architectures,
                    value: "arm64".into()
                }]
            ),
            format!(
                "Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\nTrusted: yes\nEnabled: no\nArchitectures: amd64\n i386\n# kept\n riscv64 arm64"
            )
        );
    }

    #[test]
    fn deb822_retired_uris_merge_into_one() {
        let old1 = "https://regolith-desktop.org/a";
        let old2 = "http://ppa.launchpad.net/regolith-linux/release/ubuntu";
        let text = format!("Types: deb\nURIs: {old1}\n {old2}\nSuites: focal\nComponents: main\n");
        assert_eq!(
            deb822(
                &text,
                1,
                &[
                    replace(Field::Uris, old1, URI),
                    replace(Field::Suites, "focal", "resolute"),
                    SourceOp::SetOnly {
                        field: Field::Components,
                        value: "v3.5".into()
                    },
                    replace(Field::Uris, old2, URI),
                    replace(Field::Suites, "focal", "resolute"),
                ]
            ),
            format!("Types: deb\nURIs: {URI}\nSuites: resolute\nComponents: v3.5\n")
        );
    }

    fn refusal(format: Format, text: &str, line: u32, ops: &[SourceOp]) -> String {
        edit_entry(format, text.as_bytes(), line, ops)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn values_that_are_not_there_are_not_replaced() {
        let text = format!("Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\n");
        assert_eq!(
            refusal(
                Format::Deb822,
                &text,
                1,
                &[replace(Field::Suites, "jammy", "resolute")]
            ),
            EditError::Mismatch {
                line: 1,
                what: "no value `jammy` to replace".into()
            }
            .to_string()
        );
        assert_eq!(
            refusal(
                Format::Deb822,
                &text,
                1,
                &[SourceOp::Append {
                    field: Field::Architectures,
                    value: "amd64".into()
                }]
            ),
            EditError::Mismatch {
                line: 1,
                what: "the stanza has no architectures field".into()
            }
            .to_string()
        );
        // A value that is there already is not appended again.
        let append = SourceOp::Append {
            field: Field::Components,
            value: "main".into(),
        };
        assert_eq!(deb822(&text, 1, &[append]), text);
    }

    #[test]
    fn an_empty_field_gets_its_only_value() {
        let text = format!("Types: deb\nURIs: {URI}\nSuites:\nComponents: main\n");
        let set = SourceOp::SetOnly {
            field: Field::Suites,
            value: "resolute".into(),
        };
        assert_eq!(
            deb822(&text, 1, &[set]),
            format!("Types: deb\nURIs: {URI}\nSuites: resolute\nComponents: main\n")
        );
    }

    #[test]
    fn ops_that_name_no_field_leave_a_list_alone() {
        let mut list = List::new(["main"], false);
        for op in [SourceOp::Enable, SourceOp::DropOverride(Override::Trusted)] {
            assert_eq!(field_of(&op), None);
            list.apply(&op, 1).unwrap();
        }
        assert_eq!(list.appended().count(), 0);
        assert!(list.keeps(0));
    }

    #[test]
    fn deb822_stanzas_are_split_as_apt_reads_them() {
        // A continuation line before any field and a blank line before the
        // first stanza are ignored, as are a line without a colon and the
        // `.` that stands for an empty continuation line; the file ends
        // with blank lines.
        let text = format!(
            " stray\n\nTypes: deb\nURIs: {URI}\n .\nnot a field\nSuites: noble\nComponents: main\n\n\n"
        );
        let set = SourceOp::SetOnly {
            field: Field::Suites,
            value: "resolute".into(),
        };
        assert_eq!(
            deb822(&text, 3, &[set]),
            text.replace("Suites: noble", "Suites: resolute")
        );
        let stanzas = parse_deb822(text.as_bytes());
        assert_eq!(stanzas.len(), 1);
        assert_eq!(stanzas[0][1].lines, [4, 5]);
        assert_eq!(stanzas[0][1].text(), URI);
    }

    #[test]
    fn one_line_entries_that_are_not_there() {
        let text = format!("# a comment\ndeb {URI} noble main\n");
        for line in [0, 1, 3] {
            assert_eq!(
                refusal(Format::OneLine, &text, line, &[SourceOp::Enable]),
                EditError::NoEntry(line).to_string()
            );
        }
        let remove = SourceOp::Remove {
            field: Field::Architectures,
            values: vec!["i386".into()],
        };
        assert_eq!(
            refusal(Format::OneLine, &text, 2, &[remove]),
            EditError::Mismatch {
                line: 2,
                what: "the entry has no arch= option".into()
            }
            .to_string()
        );
    }

    #[test]
    fn one_line_ops_with_nothing_to_do_change_nothing() {
        let text = format!("deb {URI} noble main\n");
        // No options to drop, nothing commented out to enable.
        assert_eq!(
            one_line(
                &text,
                1,
                &[SourceOp::DropOverride(Override::Trusted), SourceOp::Enable]
            ),
            text
        );
        let append = SourceOp::Append {
            field: Field::Components,
            value: "universe".into(),
        };
        assert_eq!(
            one_line(&text, 1, &[append]),
            format!("deb {URI} noble main universe\n")
        );
    }

    #[test]
    fn one_line_architecture_lists_change_item_by_item() {
        // An empty item between two commas is no item.
        let text = format!("deb [arch=amd64,,i386,armhf trusted=yes] {URI} noble main\n");
        let ops = [
            replace(Field::Architectures, "i386", "arm64"),
            SourceOp::Remove {
                field: Field::Architectures,
                values: vec!["armhf".into()],
            },
        ];
        assert_eq!(
            one_line(&text, 1, &ops),
            format!("deb [arch=amd64,,arm64 trusted=yes] {URI} noble main\n")
        );
        let first = SourceOp::Remove {
            field: Field::Architectures,
            values: vec!["amd64".into()],
        };
        assert_eq!(
            one_line(&text, 1, &[first]),
            format!("deb [arch=i386,armhf trusted=yes] {URI} noble main\n")
        );
    }

    const KEY: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

    fn signed() -> SourceOp {
        SourceOp::SetSignedBy(KEY.into())
    }

    #[test]
    fn one_line_signed_by_is_set_replaced_or_added() {
        // An existing value gives way, keeping the name's spelling; any
        // earlier duplicate goes.
        assert_eq!(
            one_line(
                &format!("deb [arch=amd64 Signed-By=/old.gpg,/b.gpg] {URI} noble main # keep\n"),
                1,
                &[signed()]
            ),
            format!("deb [arch=amd64 Signed-By={KEY}] {URI} noble main # keep\n")
        );
        assert_eq!(
            one_line(
                &format!("deb [signed-by=/a signed-by=/b arch=amd64] {URI} noble main\n"),
                1,
                &[signed()]
            ),
            format!("deb [signed-by={KEY} arch=amd64] {URI} noble main\n")
        );
        // The same value already there: nothing changes.
        let same = format!("deb [signed-by={KEY}] {URI} noble main\n");
        assert_eq!(one_line(&same, 1, &[signed()]), same);
        // Without the option it follows the last option.
        assert_eq!(
            one_line(
                &format!("deb [ arch=amd64 ] {URI} noble main\n"),
                1,
                &[signed()]
            ),
            format!("deb [ arch=amd64 signed-by={KEY} ] {URI} noble main\n")
        );
        // Without an option list one is made before the URI.
        assert_eq!(
            one_line(&format!("deb {URI} noble main # x\n"), 1, &[signed()]),
            format!("deb [signed-by={KEY}] {URI} noble main # x\n")
        );
    }

    #[test]
    fn one_line_signed_by_combines_with_the_other_ops() {
        let text = "deb [trusted=yes] https://regolith-desktop.org/ubuntu focal main\n";
        let ops = [
            replace(Field::Uris, "https://regolith-desktop.org/ubuntu", URI),
            replace(Field::Suites, "focal", "resolute"),
            SourceOp::DropOverride(Override::Trusted),
            signed(),
        ];
        // The dropped option leaves the new one alone in the list.
        assert_eq!(
            one_line(text, 1, &ops),
            format!("deb [signed-by={KEY}] {URI} resolute main\n")
        );
        let text = format!("deb [arch=amd64 trusted=yes] {URI} noble main\n");
        let ops = [SourceOp::DropOverride(Override::Trusted), signed()];
        assert_eq!(
            one_line(&text, 1, &ops),
            format!("deb [arch=amd64 signed-by={KEY}] {URI} noble main\n")
        );
        // No option list, and the URI replaced too.
        let text = "deb http://ppa.launchpad.net/regolith-linux/release/ubuntu focal main\n";
        let ops = [
            replace(
                Field::Uris,
                "http://ppa.launchpad.net/regolith-linux/release/ubuntu",
                URI,
            ),
            signed(),
        ];
        assert_eq!(
            one_line(text, 1, &ops),
            format!("deb [signed-by={KEY}] {URI} focal main\n")
        );
    }

    #[test]
    fn deb822_signed_by_replaces_values_and_inline_keys() {
        let stanza = |signed: &str| {
            format!(
                "Types: deb\nURIs: {URI}\n# suite\nSuites: noble\nComponents: main\n{signed}# after\nArchitectures: amd64\n"
            )
        };
        let expected = stanza(&format!("Signed-By: {KEY}\n"));
        assert_eq!(
            deb822(&stanza("Signed-By: /old.gpg /b.gpg\n"), 1, &[signed()]),
            expected
        );
        assert_eq!(
            deb822(&stanza("signed-by:/old.gpg\n"), 1, &[signed()]),
            stanza(&format!("signed-by: {KEY}\n"))
        );
        // An inline key: every continuation line goes, comments stay.
        let inline = "Signed-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n# note\n mQINBF\n -----END PGP PUBLIC KEY BLOCK-----\n";
        assert_eq!(
            deb822(&stanza(inline), 1, &[signed()]),
            stanza(&format!("Signed-By: {KEY}\n# note\n"))
        );
        // A second field goes; the same value stays as it is.
        assert_eq!(
            deb822(
                &stanza(&format!("Signed-By: {KEY}\nSigned-By: /x.gpg\n")),
                1,
                &[signed()]
            ),
            expected
        );
        assert_eq!(deb822(&expected, 1, &[signed()]), expected);
        // Without the field it follows the last of URIs, Suites and
        // Components, after their continuation lines.
        assert_eq!(deb822(&stanza(""), 1, &[signed()]), expected);
        assert_eq!(
            deb822(
                &format!("Components: main\n extra\nTypes: deb\nSuites: noble\nURIs: {URI}"),
                1,
                &[signed()]
            ),
            format!(
                "Components: main\n extra\nTypes: deb\nSuites: noble\nURIs: {URI}\nSigned-By: {KEY}"
            )
        );
        let ops = [
            SourceOp::SetOnly {
                field: Field::Components,
                value: "v3.5".into(),
            },
            signed(),
        ];
        assert_eq!(
            deb822(
                &format!("Types: deb\nURIs: {URI}\nSuites: noble\nComponents: main\n v3.4\n"),
                1,
                &ops
            ),
            format!("Types: deb\nURIs: {URI}\nSuites: noble\nComponents: v3.5\nSigned-By: {KEY}\n")
        );
    }
}
