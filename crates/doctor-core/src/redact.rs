//! Redaction of private data in what the support report prints.
//!
//! Six kinds of value are replaced, always in this order, each kind seeing
//! only the text the kinds before it left: secrets, e-mail addresses, home
//! paths, MAC addresses, host names and user names. A replacement is never
//! matched again by a later rule. The shapes and the subjects (the users,
//! their homes, the host names and the machine id, which come from the
//! inspected system) are closed: nothing else is touched.
//!
//! Numbers in the tokens never depend on where a value first appears:
//! users and their homes are numbered by uid, e-mail and MAC addresses by
//! the sorted list of every distinct value in all the texts of one report.
//! So a [`Redactor`] is planned over every text first, then applied to
//! each.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

/// How many distinct values of each kind were replaced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// User names.
    pub user: usize,
    /// Home directory paths.
    pub home: usize,
    /// Host names; a name and its first label count once.
    pub hostname: usize,
    /// MAC addresses.
    pub mac: usize,
    /// E-mail addresses.
    pub email: usize,
    /// Secret values.
    pub secret: usize,
}

/// A user of the inspected system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// The number in `<user-N>` and `<home-N>`.
    pub number: usize,
    /// The login name.
    pub name: String,
    /// Whether the name itself is replaced (it is not when it is too
    /// short or also a word of the distribution or a package name).
    pub replace_name: bool,
    /// The home directory, as a path inside the root.
    pub home: Option<String>,
}

/// What redaction looks for besides the shapes it knows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subjects {
    /// The users, with their numbers.
    pub users: Vec<User>,
    /// Host names as found (`localhost` and `localhost.localdomain` are
    /// ignored).
    pub hostnames: Vec<String>,
    /// Words a host name is never replaced as, letter case ignored: the
    /// distribution's words and the installed packages' names.
    pub spared: Vec<String>,
    /// The machine id.
    pub machine_id: Option<String>,
}

/// Names never treated as host names.
const NOT_HOSTNAMES: [&str; 2] = ["localhost", "localhost.localdomain"];

/// The systemd unit types: an `name@instance.<type>` unit name has the
/// shape of an e-mail address but is not one.
const UNIT_TYPES: [&str; 11] = [
    "service",
    "socket",
    "target",
    "timer",
    "path",
    "mount",
    "automount",
    "swap",
    "slice",
    "scope",
    "device",
];

/// Words whose mention makes a key's value a secret.
const SECRET_WORDS: [&str; 11] = [
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "api-key",
    "apikey",
    "access_key",
    "access-key",
    "private_key",
    "private-key",
];

/// The token for every secret but the machine id.
pub const REDACTED: &str = "<redacted>";
/// The token for the machine id.
pub const MACHINE_ID: &str = "<machine-id>";

/// The passes, in the order they run. The first five are the secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    KeyValue,
    UrlUserinfo,
    TokenShape,
    MachineId,
    BusGuid,
    Email,
    Home,
    Mac,
    Hostname,
    User,
}

const PASSES: [Pass; 10] = [
    Pass::KeyValue,
    Pass::UrlUserinfo,
    Pass::TokenShape,
    Pass::MachineId,
    Pass::BusGuid,
    Pass::Email,
    Pass::Home,
    Pass::Mac,
    Pass::Hostname,
    Pass::User,
];

/// Text that is still open to matching, or a replacement.
#[derive(Debug, Clone)]
enum Piece {
    Raw(String),
    Done(String),
}

impl Piece {
    fn text(&self) -> &str {
        match self {
            Piece::Raw(s) | Piece::Done(s) => s,
        }
    }
}

/// One match: a byte range and the value it stands for (for numbering
/// and counting).
#[derive(Debug)]
struct Found {
    start: usize,
    end: usize,
    key: String,
}

/// The replacement rules of one report.
#[derive(Debug, Clone)]
pub struct Redactor {
    machine_id: Option<String>,
    /// Home paths, longest first, with their numbers.
    homes: Vec<(String, usize)>,
    /// Lower-cased host names, longest first, each with the value it
    /// counts as.
    hostnames: Vec<(String, String)>,
    /// Replaced user names, longest first, with their numbers.
    users: Vec<(String, usize)>,
    emails: BTreeMap<String, usize>,
    macs: BTreeMap<String, usize>,
    counts: Counts,
}

impl Redactor {
    /// Rules for `subjects`, with e-mail and MAC addresses numbered over
    /// `texts`, the texts that will be redacted, and the counts of what
    /// they contain.
    pub fn plan<'a>(subjects: &Subjects, texts: impl IntoIterator<Item = &'a str>) -> Redactor {
        let mut redactor = Redactor::new(subjects);
        let mut docs: Vec<Vec<Piece>> = texts
            .into_iter()
            .map(|t| vec![Piece::Raw(t.to_owned())])
            .collect();
        let mut seen: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
        for pass in PASSES {
            let mut keys = BTreeSet::new();
            for doc in &docs {
                for found in redactor.find_all(pass, doc) {
                    keys.extend(found.into_iter().map(|f| f.key));
                }
            }
            let number = |keys: &BTreeSet<String>| {
                keys.iter()
                    .enumerate()
                    .map(|(i, k)| (k.clone(), i + 1))
                    .collect()
            };
            match pass {
                Pass::Email => redactor.emails = number(&keys),
                Pass::Mac => redactor.macs = number(&keys),
                _ => {}
            }
            seen.entry(kind(pass)).or_default().extend(keys);
            docs = docs
                .into_iter()
                .map(|doc| redactor.run(pass, doc))
                .collect();
        }
        let count = |k: &str| seen.get(k).map_or(0, BTreeSet::len);
        redactor.counts = Counts {
            user: count("user"),
            home: count("home"),
            hostname: count("hostname"),
            mac: count("mac"),
            email: count("email"),
            secret: count("secret"),
        };
        redactor
    }

    fn new(subjects: &Subjects) -> Redactor {
        let mut homes: Vec<(String, usize)> = Vec::new();
        let mut users: Vec<(String, usize)> = Vec::new();
        let mut ordered = subjects.users.clone();
        ordered.sort_by_key(|u| u.number);
        for user in &ordered {
            if let Some(home) = user
                .home
                .as_deref()
                .map(|h| h.trim_end_matches('/'))
                .filter(|home| home.starts_with('/') && !homes.iter().any(|(h, _)| h == home))
            {
                homes.push((home.to_owned(), user.number));
            }
            if user.replace_name && !users.iter().any(|(n, _)| *n == user.name) {
                users.push((user.name.clone(), user.number));
            }
        }
        let mut hostnames: Vec<(String, String)> = Vec::new();
        for name in &subjects.hostnames {
            let name = name.trim().to_ascii_lowercase();
            let label = name.split('.').next().unwrap_or_default().to_owned();
            for candidate in [name.clone(), label.clone()] {
                if !candidate.is_empty()
                    && !NOT_HOSTNAMES.contains(&candidate.as_str())
                    && !subjects
                        .spared
                        .iter()
                        .any(|w| w.eq_ignore_ascii_case(&candidate))
                    && !hostnames.iter().any(|(n, _)| *n == candidate)
                {
                    hostnames.push((candidate, label.clone()));
                }
            }
        }
        let longest_first = |a: &String, b: &String| b.len().cmp(&a.len()).then(a.cmp(b));
        homes.sort_by(|a, b| longest_first(&a.0, &b.0));
        hostnames.sort_by(|a, b| longest_first(&a.0, &b.0));
        users.sort_by(|a, b| longest_first(&a.0, &b.0));
        Redactor {
            machine_id: subjects
                .machine_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            homes,
            hostnames,
            users,
            emails: BTreeMap::new(),
            macs: BTreeMap::new(),
            counts: Counts::default(),
        }
    }

    /// How many distinct values of each kind the planned texts held.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// `text` with every rule applied.
    pub fn apply(&self, text: &str) -> String {
        let mut doc = vec![Piece::Raw(text.to_owned())];
        for pass in PASSES {
            doc = self.run(pass, doc);
        }
        doc.iter().map(Piece::text).collect()
    }

    /// The matches of `pass` in each raw piece of `doc` (empty for the
    /// other pieces).
    fn find_all(&self, pass: Pass, doc: &[Piece]) -> Vec<Vec<Found>> {
        (0..doc.len())
            .map(|i| match &doc[i] {
                Piece::Done(_) => Vec::new(),
                Piece::Raw(raw) => {
                    // Up to four characters of the neighbouring pieces, for
                    // the boundary rules.
                    let left = i.checked_sub(1).map_or("", |j| tail(doc[j].text(), 4));
                    let right = doc.get(i + 1).map_or("", |p| head(p.text(), 4));
                    let context = format!("{left}{raw}{right}");
                    let lo = left.len();
                    self.find(pass, &context, lo, lo + raw.len())
                        .into_iter()
                        .map(|f| Found {
                            start: f.start - lo,
                            end: f.end - lo,
                            key: f.key,
                        })
                        .collect()
                }
            })
            .collect()
    }

    fn run(&self, pass: Pass, doc: Vec<Piece>) -> Vec<Piece> {
        let found = self.find_all(pass, &doc);
        let mut out = Vec::with_capacity(doc.len());
        for (piece, matches) in doc.into_iter().zip(found) {
            let Piece::Raw(raw) = piece else {
                out.push(piece);
                continue;
            };
            let mut at = 0;
            for f in matches {
                let Some(token) = self.token(pass, &f.key) else {
                    continue;
                };
                if f.start > at {
                    out.push(Piece::Raw(raw[at..f.start].to_owned()));
                }
                out.push(Piece::Done(token));
                at = f.end;
            }
            if at < raw.len() {
                out.push(Piece::Raw(raw[at..].to_owned()));
            }
        }
        out
    }

    fn token(&self, pass: Pass, key: &str) -> Option<String> {
        let numbered = |kind: &str, table: &BTreeMap<String, usize>| {
            table.get(key).map(|n| format!("<{kind}-{n}>"))
        };
        match pass {
            Pass::KeyValue | Pass::UrlUserinfo | Pass::TokenShape | Pass::BusGuid => {
                Some(REDACTED.to_owned())
            }
            Pass::MachineId => Some(MACHINE_ID.to_owned()),
            Pass::Email => numbered("email", &self.emails),
            Pass::Mac => numbered("mac", &self.macs),
            Pass::Home => self
                .homes
                .iter()
                .find(|(h, _)| h == key)
                .map(|(_, n)| format!("<home-{n}>")),
            Pass::Hostname => Some("<hostname>".to_owned()),
            Pass::User => self
                .users
                .iter()
                .find(|(u, _)| u == key)
                .map(|(_, n)| format!("<user-{n}>")),
        }
    }

    /// The matches of `pass` that lie in `text[lo..hi]`; the bytes around
    /// that range are only looked at.
    fn find(&self, pass: Pass, text: &str, lo: usize, hi: usize) -> Vec<Found> {
        match pass {
            Pass::KeyValue => find_key_values(text, lo, hi),
            Pass::UrlUserinfo => find_userinfo(text, lo, hi),
            Pass::TokenShape => find_token_shapes(text, lo, hi),
            Pass::MachineId => match &self.machine_id {
                Some(id) => find_literal(text, lo, hi, id),
                None => Vec::new(),
            },
            Pass::BusGuid => find_bus_guids(text, lo, hi),
            Pass::Email => find_emails(text, lo, hi),
            Pass::Home => find_homes(text, lo, hi, &self.homes),
            Pass::Mac => find_macs(text, lo, hi),
            Pass::Hostname => find_words(text, lo, hi, &self.hostnames, true, is_host_char),
            Pass::User => {
                let names: Vec<(String, String)> = self
                    .users
                    .iter()
                    .map(|(u, _)| (u.clone(), u.clone()))
                    .collect();
                find_words(text, lo, hi, &names, false, is_user_char)
            }
        }
    }
}

fn kind(pass: Pass) -> &'static str {
    match pass {
        Pass::KeyValue | Pass::UrlUserinfo | Pass::TokenShape | Pass::MachineId | Pass::BusGuid => {
            "secret"
        }
        Pass::Email => "email",
        Pass::Home => "home",
        Pass::Mac => "mac",
        Pass::Hostname => "hostname",
        Pass::User => "user",
    }
}

/// The last `n` characters of `s`.
fn tail(s: &str, n: usize) -> &str {
    let start = s.char_indices().rev().nth(n - 1).map_or(0, |(i, _)| i);
    &s[start..]
}

/// The first `n` characters of `s`.
fn head(s: &str, n: usize) -> &str {
    let end = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    &s[..end]
}

fn is_blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

fn is_space(b: u8) -> bool {
    b.is_ascii_whitespace() || b == 0x0b
}

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn is_host_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn is_user_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// A character of a file name in the POSIX portable set.
fn is_path_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

impl Found {
    fn new(start: usize, end: usize, key: String) -> Found {
        Found { start, end, key }
    }
}

/// `KEY=value` and `KEY: value` where the key mentions a secret word: the
/// value, from after the blanks that follow the separator to the end of
/// the line.
fn find_key_values(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = lo;
    while i < hi {
        if b[i] == b'=' || b[i] == b':' {
            let mut key_end = i;
            while key_end > lo && is_blank(b[key_end - 1]) {
                key_end -= 1;
            }
            let mut key_start = key_end;
            while key_start > lo && is_key_char(b[key_start - 1]) {
                key_start -= 1;
            }
            let key = text[key_start..key_end].to_ascii_lowercase();
            if key_start < key_end && SECRET_WORDS.iter().any(|w| key.contains(w)) {
                let mut start = i + 1;
                while start < hi && is_blank(b[start]) {
                    start += 1;
                }
                let end = text[start..hi].find('\n').map_or(hi, |p| start + p);
                if start < end {
                    out.push(Found::new(start, end, text[start..end].to_owned()));
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// The userinfo of `scheme://userinfo@`: the text between `://` and the
/// first `@`, holding neither whitespace nor `/`.
fn find_userinfo(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = lo;
    while i + 3 <= hi {
        if &b[i..i + 3] != b"://" {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > lo
            && (b[start - 1].is_ascii_alphanumeric() || matches!(b[start - 1], b'+' | b'.' | b'-'))
        {
            start -= 1;
        }
        let has_scheme = b[start..i].iter().any(u8::is_ascii_alphabetic);
        let from = i + 3;
        let mut at = from;
        while at < hi && b[at] != b'@' && !is_space(b[at]) && b[at] != b'/' {
            at += 1;
        }
        if has_scheme && at < hi && b[at] == b'@' && at > from {
            out.push(Found::new(from, at, text[from..at].to_owned()));
            i = at + 1;
        } else {
            i = from;
        }
    }
    out
}

/// Well-known access token shapes.
fn find_token_shapes(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let run = |from: usize, class: &dyn Fn(u8) -> bool| {
        b[from..hi].iter().take_while(|&&c| class(c)).count()
    };
    let mut out = Vec::new();
    let mut i = lo;
    while i < hi {
        let rest = &b[i..hi];
        let end = if rest.starts_with(b"github_pat_") {
            let n = run(i + 11, &word);
            (n >= 20).then_some(i + 11 + n)
        } else if [b"ghp_", b"gho_", b"ghu_", b"ghs_", b"ghr_"]
            .iter()
            .any(|p| rest.starts_with(*p))
        {
            let n = run(i + 4, &word);
            (n >= 20).then_some(i + 4 + n)
        } else if rest.starts_with(b"glpat-") {
            let n = run(i + 6, &|c| word(c) || c == b'-');
            (n >= 20).then_some(i + 6 + n)
        } else if rest.len() >= 5
            && rest.starts_with(b"xox")
            && matches!(rest[3], b'a' | b'b' | b'p' | b'r' | b's')
            && rest[4] == b'-'
        {
            let n = run(i + 5, &|c| c.is_ascii_alphanumeric() || c == b'-');
            (n >= 10).then_some(i + 5 + n)
        } else if rest.starts_with(b"AKIA") {
            let upper = |c: u8| c.is_ascii_digit() || c.is_ascii_uppercase();
            let n = b[i + 4..].iter().take_while(|&&c| upper(c)).count();
            (n == 16 && i + 20 <= hi).then_some(i + 20)
        } else {
            None
        };
        match end {
            Some(end) => {
                out.push(Found::new(i, end, text[i..end].to_owned()));
                i = end;
            }
            None => i += 1,
        }
    }
    out
}

/// Every occurrence of `needle`.
fn find_literal(text: &str, lo: usize, hi: usize, needle: &str) -> Vec<Found> {
    text[lo..hi]
        .match_indices(needle)
        .map(|(at, s)| Found::new(lo + at, lo + at + s.len(), s.to_owned()))
        .collect()
}

/// The value of a D-Bus address's `guid=` key.
fn find_bus_guids(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (at, _) in text[lo..hi].match_indices("guid=") {
        let at = lo + at;
        if at == 0 || !matches!(b[at - 1], b':' | b',') {
            continue;
        }
        let start = at + 5;
        let end = start
            + b[start..hi]
                .iter()
                .take_while(|&&c| !matches!(c, b',' | b';' | b'"' | b'\'') && !is_space(c))
                .count();
        if end > start && out.last().is_none_or(|f: &Found| f.end <= at) {
            out.push(Found::new(start, end, text[start..end].to_owned()));
        }
    }
    out
}

/// E-mail addresses: `[A-Za-z0-9._%+-]+@`, then dot-joined
/// `[A-Za-z0-9-]+` labels ending in a label of two letters or more, that
/// label not a systemd unit type (`user@1000.service` is a unit name).
fn find_emails(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let local = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-');
    let label = |c: u8| c.is_ascii_alphanumeric() || c == b'-';
    let mut out = Vec::new();
    let mut last_end = lo;
    for at in lo..hi {
        if b[at] != b'@' || at < last_end {
            continue;
        }
        let mut start = at;
        while start > last_end && local(b[start - 1]) {
            start -= 1;
        }
        if start == at {
            continue;
        }
        // The ends of each `label.` group, in order.
        let mut groups = Vec::new();
        let mut k = at + 1;
        loop {
            let from = k;
            while k < hi && label(b[k]) {
                k += 1;
            }
            if k == from || k >= hi || b[k] != b'.' {
                break;
            }
            k += 1;
            groups.push(k);
        }
        let last = groups.iter().rev().find_map(|&g| {
            let letters = b[g..hi]
                .iter()
                .take_while(|c| c.is_ascii_alphabetic())
                .count();
            (letters >= 2).then_some((g, g + letters))
        });
        let not_a_unit = |&(label_start, end): &(usize, usize)| {
            !UNIT_TYPES
                .iter()
                .any(|t| t.eq_ignore_ascii_case(&text[label_start..end]))
        };
        if let Some((_, end)) = last.filter(not_a_unit) {
            out.push(Found::new(
                start,
                end,
                text[start..end].to_ascii_lowercase(),
            ));
            last_end = end;
        }
    }
    out
}

/// Home paths, followed by `/` or by a character that cannot continue a
/// path component.
fn find_homes(text: &str, lo: usize, hi: usize, homes: &[(String, usize)]) -> Vec<Found> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = lo;
    'scan: while i < hi {
        if b[i] == b'/' {
            for (home, _) in homes {
                let end = i + home.len();
                if end <= hi
                    && text[i..].starts_with(home.as_str())
                    && b.get(end).is_none_or(|&c| c == b'/' || !is_path_char(c))
                {
                    out.push(Found::new(i, end, home.clone()));
                    i = end;
                    continue 'scan;
                }
            }
        }
        i += 1;
    }
    out
}

/// MAC addresses: six pairs of hexadecimal digits joined by one kind of
/// separator, `:` or `-`, that are not part of a longer run of such
/// groups. All zeros and all `ff` are not addresses of a device.
fn find_macs(text: &str, lo: usize, hi: usize) -> Vec<Found> {
    let b = text.as_bytes();
    let hex = |c: u8| c.is_ascii_hexdigit();
    let sep = |c: u8| c == b':' || c == b'-';
    let mut out = Vec::new();
    let mut i = lo;
    while i + 17 <= hi {
        let s = b[i + 2];
        let shaped = sep(s)
            && (0..6).all(|g| hex(b[i + 3 * g]) && hex(b[i + 3 * g + 1]))
            && (0..5).all(|g| b[i + 3 * g + 2] == s);
        let before_ok = i == 0 || !(hex(b[i - 1]) || (sep(b[i - 1]) && i >= 2 && hex(b[i - 2])));
        let end = i + 17;
        let after_ok = match b.get(end) {
            Some(&c) if hex(c) => false,
            Some(&c) if sep(c) => !b.get(end + 1).is_some_and(|&c| hex(c)),
            _ => true,
        };
        if shaped && before_ok && after_ok {
            let normal = text[i..end].to_ascii_lowercase().replace('-', ":");
            if normal != "00:00:00:00:00:00" && normal != "ff:ff:ff:ff:ff:ff" {
                out.push(Found::new(i, end, normal));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Whole-word occurrences of `words` (pattern, value counted), longest
/// first, not preceded or followed by a byte of `inner`.
fn find_words(
    text: &str,
    lo: usize,
    hi: usize,
    words: &[(String, String)],
    ignore_case: bool,
    inner: fn(u8) -> bool,
) -> Vec<Found> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = lo;
    'scan: while i < hi {
        if i == 0 || !inner(b[i - 1]) {
            for (word, value) in words {
                let end = i + word.len();
                if end > hi {
                    continue;
                }
                let same = if ignore_case {
                    b[i..end].eq_ignore_ascii_case(word.as_bytes())
                } else {
                    &b[i..end] == word.as_bytes()
                };
                if same && !b.get(end).is_some_and(|&c| inner(c)) {
                    out.push(Found::new(i, end, value.clone()));
                    i = end;
                    continue 'scan;
                }
            }
        }
        i += 1;
    }
    out
}

/// Every string of a JSON text, object keys and values alike, decoded.
pub fn json_strings(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    map_json_strings(json, |s| {
        out.push(s.to_owned());
        s.to_owned()
    });
    out
}

/// A JSON text with every string (object keys and values alike) replaced
/// by `f` of its decoded value, re-encoded; everything else is kept byte
/// for byte, so the text stays well-formed JSON.
pub fn map_json_strings(json: &str, mut f: impl FnMut(&str) -> String) -> String {
    let b = json.as_bytes();
    let mut out = String::with_capacity(json.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < b.len() && b[i] != b'"' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        let end = (i + 1).min(b.len());
        let literal = &json[start..end];
        out.push_str(&json[copied..start]);
        match serde_json::from_str::<String>(literal) {
            Ok(decoded) => {
                out.push_str(&serde_json::Value::from(f(&decoded)).to_string());
            }
            Err(_) => out.push_str(literal),
        }
        copied = end;
        i = end;
    }
    out.push_str(&json[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subjects() -> Subjects {
        Subjects {
            users: vec![
                User {
                    number: 1,
                    name: "ubuntu".into(),
                    replace_name: false,
                    home: Some("/home/ubuntu".into()),
                },
                User {
                    number: 2,
                    name: "jroe".into(),
                    replace_name: true,
                    home: Some("/home/jroe/".into()),
                },
                User {
                    number: 3,
                    name: "pquinn".into(),
                    replace_name: true,
                    home: Some("/home/pquinn".into()),
                },
            ],
            hostnames: vec!["Workstation-42.lab.example.org".into(), "localhost".into()],
            spared: vec!["ubuntu".into(), "sway".into()],
            machine_id: Some("8f3c2a1b9d4e4f6a8b0c1d2e3f4a5b6c\n".into()),
        }
    }

    fn redact(texts: &[&str]) -> (Vec<String>, Counts) {
        let r = Redactor::plan(&subjects(), texts.iter().copied());
        (texts.iter().map(|t| r.apply(t)).collect(), r.counts())
    }

    fn one(text: &str) -> String {
        redact(&[text]).0.remove(0)
    }

    #[test]
    fn secrets() {
        assert_eq!(
            one("deb https://mirror-bot:Sup3rSecret@apt-mirror.example.org/ubuntu resolute main"),
            "deb https://<redacted>@apt-mirror.example.org/ubuntu resolute main"
        );
        assert_eq!(
            one("GITHUB_TOKEN=ghp_0000000000000000000000000000000000000"),
            "GITHUB_TOKEN=<redacted>"
        );
        assert_eq!(
            one("db.Password :\t hunter2 x\nnext"),
            "db.Password :\t <redacted>\nnext"
        );
        assert_eq!(one("password=\nnext"), "password=\nnext");
        assert_eq!(
            one("see ghp_abcdefghijklmnopqrstuvwxyz now"),
            "see <redacted> now"
        );
        assert_eq!(one("ghp_short"), "ghp_short");
        assert_eq!(
            one("x github_pat_11ABCDEFG0123456789abcdefghij y"),
            "x <redacted> y"
        );
        assert_eq!(one("glpat-abcdefghij-klmnopqrst"), "<redacted>");
        assert_eq!(one("xoxb-1234567890-abc"), "<redacted>");
        assert_eq!(one("AKIAABCDEFGHIJKLMNOP"), "<redacted>");
        assert_eq!(one("AKIAABCDEFGHIJKLMNOPQ"), "AKIAABCDEFGHIJKLMNOPQ");
        assert_eq!(
            one("id 8f3c2a1b9d4e4f6a8b0c1d2e3f4a5b6c."),
            "id <machine-id>."
        );
        assert_eq!(
            one("unix:path=/run/user/1001/bus,guid=0123abcd"),
            "unix:path=/run/user/1001/bus,guid=<redacted>"
        );
        assert_eq!(one("no guid=here"), "no guid=here");
        // Each guid of an address list; an empty one is left.
        assert_eq!(
            one("unix:abstract=/tmp/a,guid=0123;unix:path=/b,guid=4567,guid=,x"),
            "unix:abstract=/tmp/a,guid=<redacted>;unix:path=/b,guid=<redacted>,guid=,x"
        );
        // A scheme needs a letter; a slash ends the userinfo.
        assert_eq!(one("1://a@b and http://a/b@c"), "1://a@b and http://a/b@c");
        let (_, counts) = redact(&["password: a", "token=a", "https://u@x"]);
        assert_eq!(counts.secret, 2);
    }

    #[test]
    fn emails_are_numbered_by_sorted_value() {
        let (out, counts) = redact(&[
            "! saved by Zed@example.org and jane.roe@example.org.",
            "copy: JANE.ROE@EXAMPLE.ORG, not a@b.c or x@localhost",
            "ops@service.example.org",
        ]);
        assert_eq!(out[0], "! saved by <email-3> and <email-1>.");
        assert_eq!(out[1], "copy: <email-1>, not a@b.c or x@localhost");
        assert_eq!(out[2], "<email-2>");
        assert_eq!(counts.email, 3);
    }

    #[test]
    fn unit_instance_names_are_not_emails() {
        for unit in [
            "gnome-session@regolith-x11.target",
            "user@1000.service",
            "getty@tty1.Service",
            "a@b.c.SOCKET",
            "x@y.automount",
            "dev-disk@by-id.device",
            "wg@home.lan.path",
        ] {
            assert_eq!(one(unit), unit);
        }
        let (_, counts) = redact(&["systemd-fsck@dev-sda1.service"]);
        assert_eq!(counts.email, 0);
        // A unit type that is not the last label does not matter.
        assert_eq!(one("me@target.example.org"), "<email-1>");
        assert_eq!(one("me@example.services"), "<email-1>");
    }

    #[test]
    fn homes_and_users() {
        assert_eq!(
            one("/home/jroe/.Xresources /home/jroe /home/jroe2 /home/jroe.bak /home/ubuntu/x"),
            "<home-2>/.Xresources <home-2> /home/jroe2 /home/<user-2>.bak <home-1>/x"
        );
        // ubuntu is in the set (numbered, home replaced) but its name stays.
        assert_eq!(
            one("jroe jroe. xjroe jroe_x jroe-x ID: ubuntu pquinn"),
            "<user-2> <user-2>. xjroe jroe_x jroe-x ID: ubuntu <user-3>"
        );
        assert_eq!(one("JROE"), "JROE");
    }

    #[test]
    fn macs() {
        assert_eq!(
            one("bindsym x exec connect 00:00:5E:00:53:7C # 00-00-5e-00-53-7c"),
            "bindsym x exec connect <mac-1> # <mac-1>"
        );
        for kept in [
            "00:00:00:00:00:00",
            "FF:FF:FF:FF:FF:FF",
            "00:00:5e:00:53:7c:01",
            "01:00:00:5e:00:53:7c",
            "a00:00:5e:00:53:7c",
            "00:00:5e-00:53:7c",
            "2001:db8:0:0:1:2",
        ] {
            assert_eq!(one(kept), kept);
        }
        let (out, counts) = redact(&["02:00:00:00:00:01 01:00:00:00:00:02"]);
        assert_eq!(out[0], "<mac-2> <mac-1>");
        assert_eq!(counts.mac, 2);
    }

    #[test]
    fn hostnames() {
        let (out, counts) = redact(&[
            "on workstation-42.LAB.example.org and WORKSTATION-42: x-workstation-42 localhost",
        ]);
        assert_eq!(
            out[0],
            "on <hostname> and <hostname>: x-workstation-42 localhost"
        );
        assert_eq!(counts.hostname, 1);
    }

    #[test]
    fn hostnames_named_like_a_spared_word_stay() {
        let spared = |hostnames: &[&str]| Subjects {
            hostnames: hostnames.iter().map(|h| (*h).to_owned()).collect(),
            ..subjects()
        };
        // A machine called like the distribution or a package.
        let r = Redactor::plan(&spared(&["Ubuntu"]), ["ID: ubuntu"]);
        assert_eq!(r.apply("ID: ubuntu\nsway 1.11"), "ID: ubuntu\nsway 1.11");
        assert_eq!(r.counts().hostname, 0);
        // Only the spared label stays; the full name is still a host name.
        let texts = ["sway.lab.example.org runs sway 1.11"];
        let r = Redactor::plan(&spared(&["sway.lab.example.org"]), texts);
        assert_eq!(r.apply(texts[0]), "<hostname> runs sway 1.11");
        assert_eq!(r.counts().hostname, 1);
    }

    #[test]
    fn kinds_run_in_order_and_never_rematch() {
        // The e-mail address's local part is the user name; the address goes
        // first, so no user token appears inside it.
        assert_eq!(one("mail jroe@example.org"), "mail <email-1>");
        // A secret value holding a home path is a secret.
        assert_eq!(one("password=/home/jroe/pw"), "password=<redacted>");
        let (out, counts) = redact(&["/home/jroe on workstation-42", "nothing"]);
        assert_eq!(out, ["<home-2> on <hostname>", "nothing"]);
        assert_eq!(
            counts,
            Counts {
                user: 0,
                home: 1,
                hostname: 1,
                mac: 0,
                email: 0,
                secret: 0
            }
        );
    }

    #[test]
    fn json_strings_are_redacted_decoded() {
        let json = "{\n  \"jroe\": \"line\\njroe\\\"quoted\\\" /home/jroe\",\n  \"n\": 1001\n}";
        let r = Redactor::plan(&subjects(), json_strings(json).iter().map(String::as_str));
        let out = map_json_strings(json, |s| r.apply(s));
        assert_eq!(
            out,
            "{\n  \"<user-2>\": \"line\\n<user-2>\\\"quoted\\\" <home-2>\",\n  \"n\": 1001\n}"
        );
        assert_eq!(
            json_strings(json),
            ["jroe", "line\njroe\"quoted\" /home/jroe", "n"]
        );
    }

    #[test]
    fn a_string_that_is_no_json_string_is_kept() {
        assert_eq!(
            map_json_strings(r#"["\q", "ok"]"#, |s| s.to_uppercase()),
            r#"["\q", "OK"]"#
        );
    }

    #[test]
    fn homes_that_cannot_be_matched_and_no_machine_id() {
        let user = |number, name: &str, home: Option<&str>| User {
            number,
            name: name.into(),
            replace_name: false,
            home: home.map(Into::into),
        };
        let subjects = Subjects {
            users: vec![
                user(1, "a", Some("/home/a")),
                // The same home again, a relative one and none.
                user(2, "b", Some("/home/a/")),
                user(3, "c", Some("home/c")),
                user(4, "d", None),
            ],
            hostnames: Vec::new(),
            spared: Vec::new(),
            machine_id: None,
        };
        let text = "/home/a/x home/c/y 8f3c2a1b9d4e4f6a8b0c1d2e3f4a5b6c";
        let r = Redactor::plan(&subjects, [text]);
        assert_eq!(
            r.apply(text),
            "<home-1>/x home/c/y 8f3c2a1b9d4e4f6a8b0c1d2e3f4a5b6c"
        );
        assert_eq!(r.counts().home, 1);
    }
}
