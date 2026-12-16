//! The programs a shell script's own code runs, read without running it.
//!
//! A script is read when its first line is `#!`, optional blanks, then
//! `/bin/sh`, `/usr/bin/sh`, `/bin/bash`, `/usr/bin/bash`, `/bin/dash` or
//! `/usr/bin/dash`, or `/usr/bin/env`, blanks and `sh`, `bash` or `dash`
//! ([`is_shell_script`]). The reader ([`unguarded_runs`]):
//!
//! - **Data.** Comments, single-quoted text, here-document bodies, the
//!   words of here-strings, arithmetic (`(( ))`, `$(( ))`) and `case`
//!   patterns are never commands.
//! - **Commands** start at the start of the script, after a newline, `;`,
//!   `&`, `&&`, `||`, `|`, `|&`, `(`, `{`, `!`, the keywords `if`, `then`,
//!   `elif`, `else`, `while`, `until` and `do`, a `case` pattern's `)` and
//!   `;;`. Command substitutions (`$( )`, backquotes) and process
//!   substitutions (`<( )`, `>( )`) are read wherever they stand.
//! - **The program** is the first word after `NAME=value` words and
//!   redirections, quotes removed. `exec`, `command` (without `-v` or
//!   `-V`), `env` (after `-i` and `NAME=value` words) and `nohup` pass on
//!   to the next word; `env` and `nohup` are programs too. A word with `$`,
//!   a backquote or an unquoted `*`, `?` or `[` is not known; builtins,
//!   keywords and the names of the script's own functions are not
//!   programs.
//! - **Functions.** A function's body is read only when the function is
//!   called from code that is read, once; a function is guarded only when
//!   every call that reaches it is. `eval`, `sh -c` and `bash -c` texts are
//!   never read.
//! - **Guards.** A command draws nothing when a `||` follows it in its
//!   AND-OR list; when it is in the condition of `if`, `elif`, `while` or
//!   `until`; when what holds it (the command whose word has the
//!   substitution, a `{ }` group, a `( )` subshell, a compound command or a
//!   function call) is guarded; or when an earlier `command -v W`, `type
//!   W`, `hash W` or `which W` tests the same word: for the rest of its
//!   AND-OR list after `&&`, in the `then` list of the `if` it is the
//!   condition of, and, written `T || exit …` or `T || return …` as a
//!   command of the script or a function body, for the rest of that body.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::program;

/// The interpreters a block script is read for, given by path.
const SHELLS: [&[u8]; 6] = [
    b"/bin/sh",
    b"/usr/bin/sh",
    b"/bin/bash",
    b"/usr/bin/bash",
    b"/bin/dash",
    b"/usr/bin/dash",
];

/// The shells a script may name through `/usr/bin/env`.
const ENV_SHELLS: [&[u8]; 3] = [b"sh", b"bash", b"dash"];

/// Builtins and keywords of bash beyond the ones every command line is
/// judged with ([`program::is_builtin`]).
const BASH_BUILTINS: [&str; 25] = [
    "[[",
    "]]",
    "bind",
    "builtin",
    "caller",
    "compgen",
    "complete",
    "compopt",
    "declare",
    "dirs",
    "disown",
    "enable",
    "function",
    "help",
    "history",
    "logout",
    "mapfile",
    "popd",
    "pushd",
    "readarray",
    "shopt",
    "source",
    "suspend",
    "time",
    "typeset",
];

/// Whether a word is a builtin or keyword of the shells.
pub fn is_builtin(word: &str) -> bool {
    program::is_builtin(word) || BASH_BUILTINS.contains(&word)
}

/// Whether a file's first line makes it a script the reader reads.
pub fn is_shell_script(text: &[u8]) -> bool {
    let first = text.split(|&b| b == b'\n').next().unwrap_or_default();
    let Some(rest) = first.strip_prefix(b"#!") else {
        return false;
    };
    let (word, after) = first_word(rest);
    if SHELLS.contains(&word) {
        return true;
    }
    if word != b"/usr/bin/env" || !after.first().is_some_and(|&b| is_blank(b)) {
        return false;
    }
    ENV_SHELLS.contains(&first_word(after).0)
}

/// The first word of `bytes` after blanks, and what follows it.
fn first_word(bytes: &[u8]) -> (&[u8], &[u8]) {
    let start = bytes
        .iter()
        .position(|&b| !is_blank(b))
        .unwrap_or(bytes.len());
    let rest = &bytes[start..];
    let end = rest.iter().position(|&b| is_blank(b)).unwrap_or(rest.len());
    (&rest[..end], &rest[end..])
}

fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r')
}

/// A program the script runs where nothing guards against its absence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The program word, quotes removed.
    pub program: String,
    /// The line the word stands on, counted from 1.
    pub line: u32,
}

/// The programs `text` runs unguarded, in reading order (the top level,
/// then the bodies of the functions it reaches).
pub fn unguarded_runs(text: &str) -> Vec<Run> {
    let tree = Reader::new(text, 1).script();
    let mut functions: BTreeMap<String, Vec<&Node>> = BTreeMap::new();
    collect_functions(&tree, &mut functions);
    let mut walker = Walker {
        functions: &functions,
        runs: Vec::new(),
        calls: Vec::new(),
    };
    walker.list(&tree, &Guard::default(), true);
    let mut read = BTreeSet::new();
    let mut next = 0;
    while next < walker.calls.len() {
        let (name, guarded) = walker.calls[next].clone();
        next += 1;
        if guarded || !read.insert(name.clone()) {
            continue;
        }
        for body in functions.get(&name).into_iter().flatten() {
            walker.body(body);
        }
    }
    walker
        .runs
        .into_iter()
        .filter(|(_, _, guarded)| !guarded)
        .map(|(program, line, _)| Run { program, line })
        .collect()
}

/// A word as written.
#[derive(Debug, Default)]
struct Word {
    /// The text as written.
    raw: String,
    /// The text with quotes and escapes removed.
    text: String,
    /// Whether it holds `$`, a backquote or an unquoted glob character.
    unknown: bool,
    /// Whether it holds no quote, escape or expansion (a keyword can only
    /// be such a word).
    plain: bool,
    /// The line it starts on.
    line: u32,
    /// The command and process substitutions in it.
    subs: Vec<List>,
}

impl Word {
    fn is(&self, keyword: &str) -> bool {
        self.plain && self.text == keyword
    }
}

#[derive(Debug)]
enum Tok {
    Word(Word),
    Op(&'static str),
    /// A redirection, with the word it reads or writes (none for a here
    /// document or a here-string, whose words are data).
    Redir(Option<Word>),
    Newline,
    /// `(( … ))`.
    Arith,
    Eof,
}

type List = Vec<AndOr>;

#[derive(Debug)]
struct AndOr {
    items: Vec<Pipeline>,
    /// Between item `i` and `i + 1`: `true` for `&&`, `false` for `||`.
    and: Vec<bool>,
}

#[derive(Debug)]
struct Pipeline {
    negated: bool,
    cmds: Vec<Node>,
}

#[derive(Debug)]
enum Node {
    Simple {
        words: Vec<Word>,
        redirs: Vec<Word>,
    },
    /// `{ … }` or `( … )`.
    Group {
        body: List,
        redirs: Vec<Word>,
    },
    If {
        arms: Vec<(List, List)>,
        otherwise: Option<List>,
        redirs: Vec<Word>,
    },
    /// `while` and `until`.
    Loop {
        cond: List,
        body: List,
        redirs: Vec<Word>,
    },
    /// `for` and `select`.
    For {
        words: Vec<Word>,
        body: List,
        redirs: Vec<Word>,
    },
    Case {
        word: Option<Word>,
        arms: Vec<List>,
        redirs: Vec<Word>,
    },
    /// `[[ … ]]`.
    Test(Vec<Word>),
    Arith,
    Function {
        name: String,
        body: Box<Node>,
    },
}

/// Deepest nesting of substitutions read.
const MAX_DEPTH: usize = 64;

/// The lexer and parser, one pass over the characters.
struct Reader {
    s: Vec<char>,
    pos: usize,
    line: u32,
    heredocs: Vec<(String, bool)>,
    peeked: VecDeque<Tok>,
    depth: usize,
    consumed: usize,
}

impl Reader {
    fn new(text: &str, line: u32) -> Reader {
        Reader {
            s: text.chars().collect(),
            pos: 0,
            line,
            heredocs: Vec::new(),
            peeked: VecDeque::new(),
            depth: 0,
            consumed: 0,
        }
    }

    fn cur(&self) -> Option<char> {
        self.s.get(self.pos).copied()
    }

    fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.pos + k).copied()
    }

    fn starts(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(i, c)| self.at(i) == Some(c))
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.cur()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn advance(&mut self, n: usize) {
        for _ in 0..n {
            self.bump();
        }
    }

    // ---- tokens ----

    fn peek(&mut self, k: usize) -> &Tok {
        while self.peeked.len() <= k {
            let tok = self.lex();
            self.peeked.push_back(tok);
        }
        &self.peeked[k]
    }

    fn next(&mut self) -> Tok {
        self.consumed += 1;
        match self.peeked.pop_front() {
            Some(tok) => tok,
            None => self.lex(),
        }
    }

    fn peek_word(&mut self, keyword: &str) -> bool {
        matches!(self.peek(0), Tok::Word(w) if w.is(keyword))
    }

    fn peek_op(&mut self, k: usize, op: &str) -> bool {
        matches!(self.peek(k), Tok::Op(o) if *o == op)
    }

    fn expect_word(&mut self, keyword: &str) {
        if self.peek_word(keyword) {
            self.next();
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(0), Tok::Newline) {
            self.next();
        }
    }

    fn lex(&mut self) -> Tok {
        loop {
            match self.cur() {
                None => return Tok::Eof,
                Some(' ' | '\t' | '\r') => {
                    self.bump();
                }
                Some('\\') if self.at(1) == Some('\n') => self.advance(2),
                Some('#') => {
                    while self.cur().is_some_and(|c| c != '\n') {
                        self.bump();
                    }
                }
                Some('\n') => {
                    self.bump();
                    self.read_heredocs();
                    return Tok::Newline;
                }
                Some(_) => break,
            }
        }
        let c = self.cur().unwrap_or_default();
        match c {
            ';' => {
                for op in [";;&", ";;", ";&", ";"] {
                    if self.starts(op) {
                        self.advance(op.len());
                        return Tok::Op(op);
                    }
                }
                Tok::Op(";")
            }
            '&' => {
                if self.starts("&&") {
                    self.advance(2);
                    Tok::Op("&&")
                } else if self.starts("&>>") {
                    self.advance(3);
                    Tok::Redir(self.target())
                } else if self.starts("&>") {
                    self.advance(2);
                    Tok::Redir(self.target())
                } else {
                    self.bump();
                    Tok::Op("&")
                }
            }
            '|' => {
                for op in ["||", "|&", "|"] {
                    if self.starts(op) {
                        self.advance(op.len());
                        return Tok::Op(op);
                    }
                }
                Tok::Op("|")
            }
            '(' if self.at(1) == Some('(') => {
                self.skip_arith();
                Tok::Arith
            }
            '(' => {
                self.bump();
                Tok::Op("(")
            }
            ')' => {
                self.bump();
                Tok::Op(")")
            }
            '<' | '>' if self.at(1) != Some('(') => self.redirection(),
            d if d.is_ascii_digit() && self.fd_redirection() => {
                while self.cur().is_some_and(|c| c.is_ascii_digit()) {
                    self.bump();
                }
                self.redirection()
            }
            _ => Tok::Word(self.word()),
        }
    }

    /// Whether digits here are a file descriptor before `<` or `>`.
    fn fd_redirection(&self) -> bool {
        let mut k = 0;
        while self.at(k).is_some_and(|c| c.is_ascii_digit()) {
            k += 1;
        }
        matches!(self.at(k), Some('<' | '>')) && self.at(k + 1) != Some('(')
    }

    fn redirection(&mut self) -> Tok {
        for op in ["<<<", "<<-", "<<", "<>", "<&", "<", ">>", ">&", ">|", ">"] {
            if self.starts(op) {
                self.advance(op.len());
                return match op {
                    "<<" | "<<-" => {
                        if let Some(word) = self.target() {
                            self.heredocs.push((word.text, op == "<<-"));
                        }
                        Tok::Redir(None)
                    }
                    "<<<" => {
                        self.target();
                        Tok::Redir(None)
                    }
                    _ => Tok::Redir(self.target()),
                };
            }
        }
        self.bump();
        Tok::Redir(None)
    }

    /// The word a redirection names.
    fn target(&mut self) -> Option<Word> {
        while matches!(self.cur(), Some(' ' | '\t')) {
            self.bump();
        }
        match self.cur() {
            None | Some('\n' | ';' | '&' | '|' | '(' | ')') => None,
            Some('<' | '>') if self.at(1) != Some('(') => None,
            Some(_) => Some(self.word()),
        }
    }

    fn read_heredocs(&mut self) {
        for (delimiter, strip) in std::mem::take(&mut self.heredocs) {
            while self.cur().is_some() {
                let mut text = String::new();
                while let Some(c) = self.cur() {
                    if c == '\n' {
                        break;
                    }
                    text.push(c);
                    self.bump();
                }
                self.bump();
                let text = if strip {
                    text.trim_start_matches('\t')
                } else {
                    &text
                };
                if text.trim_end_matches('\r') == delimiter {
                    break;
                }
            }
        }
    }

    /// Skips `(( … ))` (or the `(( … ))` of `$(( … ))`).
    fn skip_arith(&mut self) {
        let mut depth = 0usize;
        while let Some(c) = self.bump() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    fn word(&mut self) -> Word {
        let mut w = Word {
            line: self.line,
            plain: true,
            ..Word::default()
        };
        while let Some(c) = self.cur() {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')' => break,
                '(' if is_assignment(&w.raw) && w.raw.ends_with('=') => self.array(&mut w),
                '(' => break,
                '<' | '>' if self.at(1) == Some('(') => {
                    self.advance(2);
                    w.raw.push(c);
                    w.unknown = true;
                    w.plain = false;
                    let list = self.sub_list();
                    w.subs.push(list);
                }
                '<' | '>' => break,
                '\\' => {
                    self.bump();
                    match self.cur() {
                        Some('\n') => {
                            self.bump();
                        }
                        Some(d) => {
                            self.bump();
                            w.raw.push('\\');
                            w.raw.push(d);
                            w.text.push(d);
                            w.plain = false;
                        }
                        None => {}
                    }
                }
                '\'' => {
                    self.bump();
                    w.plain = false;
                    w.raw.push('\'');
                    while let Some(d) = self.bump() {
                        if d == '\'' {
                            break;
                        }
                        w.text.push(d);
                        w.raw.push(d);
                    }
                    w.raw.push('\'');
                }
                '"' => {
                    self.bump();
                    w.plain = false;
                    w.raw.push('"');
                    self.double_quoted(&mut w);
                    w.raw.push('"');
                }
                '$' => self.dollar(&mut w),
                '`' => self.backquote(&mut w),
                '*' | '?' | '[' => {
                    self.bump();
                    w.raw.push(c);
                    w.text.push(c);
                    w.unknown = true;
                }
                _ => {
                    self.bump();
                    w.raw.push(c);
                    w.text.push(c);
                }
            }
        }
        w
    }

    /// The rest of a double-quoted text, the opening quote read.
    fn double_quoted(&mut self, w: &mut Word) {
        while let Some(c) = self.cur() {
            match c {
                '"' => {
                    self.bump();
                    return;
                }
                '\\' => {
                    self.bump();
                    match self.cur() {
                        Some(d @ ('$' | '`' | '"' | '\\')) => {
                            self.bump();
                            w.text.push(d);
                            w.raw.push('\\');
                            w.raw.push(d);
                        }
                        Some('\n') => {
                            self.bump();
                        }
                        _ => {
                            w.text.push('\\');
                            w.raw.push('\\');
                        }
                    }
                }
                '$' => self.dollar(w),
                '`' => self.backquote(w),
                _ => {
                    self.bump();
                    w.text.push(c);
                    w.raw.push(c);
                }
            }
        }
    }

    /// A `$` expansion.
    fn dollar(&mut self, w: &mut Word) {
        w.plain = false;
        w.unknown = true;
        w.raw.push('$');
        match self.at(1) {
            Some('(') if self.at(2) == Some('(') => {
                self.bump();
                self.skip_arith();
            }
            Some('(') => {
                self.advance(2);
                let list = self.sub_list();
                w.subs.push(list);
            }
            Some('{') => {
                self.advance(2);
                self.braced(w);
            }
            Some('\'') => {
                self.advance(2);
                while let Some(d) = self.bump() {
                    match d {
                        '\\' => {
                            self.bump();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
            }
            _ => {
                self.bump();
                w.text.push('$');
            }
        }
    }

    /// The rest of a `${ … }` expansion: substitutions in it are read.
    fn braced(&mut self, w: &mut Word) {
        while let Some(c) = self.cur() {
            match c {
                '}' => {
                    self.bump();
                    return;
                }
                '\\' => self.advance(2),
                '\'' => {
                    self.bump();
                    while self.bump().is_some_and(|d| d != '\'') {}
                }
                '"' => {
                    self.bump();
                    self.double_quoted(w);
                }
                '$' => self.dollar(w),
                '`' => self.backquote(w),
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// A backquoted command, read as a script of its own.
    fn backquote(&mut self, w: &mut Word) {
        w.plain = false;
        w.unknown = true;
        w.raw.push('`');
        let line = self.line;
        self.bump();
        let mut content = String::new();
        while let Some(c) = self.bump() {
            match c {
                '`' => break,
                '\\' => match self.cur() {
                    Some(d @ ('`' | '\\' | '$')) => {
                        self.bump();
                        content.push(d);
                    }
                    _ => content.push('\\'),
                },
                _ => content.push(c),
            }
        }
        if self.depth < MAX_DEPTH {
            let mut inner = Reader::new(&content, line);
            inner.depth = self.depth + 1;
            w.subs.push(inner.script());
        }
    }

    /// The commands of a substitution up to its `)`, which is consumed.
    fn sub_list(&mut self) -> List {
        if self.depth >= MAX_DEPTH {
            let mut depth = 1usize;
            while let Some(c) = self.bump() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            return Vec::new();
        }
        let saved = std::mem::take(&mut self.peeked);
        self.depth += 1;
        let list = self.list(&[]);
        if self.peek_op(0, ")") {
            self.next();
        }
        self.depth -= 1;
        self.peeked = saved;
        list
    }

    /// The words of an array assignment's `( … )`.
    fn array(&mut self, w: &mut Word) {
        w.plain = false;
        w.raw.push('(');
        self.bump();
        loop {
            match self.cur() {
                None => break,
                Some(')') => {
                    self.bump();
                    break;
                }
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.bump();
                }
                Some('#') => {
                    while self.cur().is_some_and(|c| c != '\n') {
                        self.bump();
                    }
                }
                Some(_) => {
                    let before = self.pos;
                    let inner = self.word();
                    w.subs.extend(inner.subs);
                    if self.pos == before {
                        self.bump();
                    }
                }
            }
        }
        w.raw.push(')');
    }

    // ---- grammar ----

    fn script(&mut self) -> List {
        let mut all = Vec::new();
        loop {
            all.extend(self.list(&[]));
            if matches!(self.peek(0), Tok::Eof) {
                break;
            }
            self.next();
        }
        all
    }

    fn at_stop(&mut self, stops: &[&str]) -> bool {
        match self.peek(0) {
            Tok::Eof => true,
            Tok::Op(op) => matches!(*op, ")" | ";;" | ";&" | ";;&"),
            Tok::Word(w) => w.plain && stops.contains(&w.text.as_str()),
            _ => false,
        }
    }

    fn list(&mut self, stops: &[&str]) -> List {
        let mut list = Vec::new();
        loop {
            while matches!(self.peek(0), Tok::Newline | Tok::Op(";" | "&")) {
                self.next();
            }
            if self.at_stop(stops) {
                break;
            }
            let before = self.consumed;
            let and_or = self.and_or(stops);
            list.push(and_or);
            if self.consumed == before {
                self.next();
            }
        }
        list
    }

    fn and_or(&mut self, stops: &[&str]) -> AndOr {
        let mut items = vec![self.pipeline(stops)];
        let mut and = Vec::new();
        loop {
            let op = match self.peek(0) {
                Tok::Op("&&") => true,
                Tok::Op("||") => false,
                _ => break,
            };
            self.next();
            self.skip_newlines();
            and.push(op);
            items.push(self.pipeline(stops));
        }
        AndOr { items, and }
    }

    fn pipeline(&mut self, stops: &[&str]) -> Pipeline {
        let mut negated = false;
        loop {
            if self.peek_word("!") {
                self.next();
                negated = !negated;
            } else if self.peek_word("time") {
                self.next();
                if self.peek_word("-p") {
                    self.next();
                }
            } else {
                break;
            }
        }
        let mut cmds = vec![self.command(stops)];
        while self.peek_op(0, "|") || self.peek_op(0, "|&") {
            self.next();
            self.skip_newlines();
            cmds.push(self.command(stops));
        }
        Pipeline { negated, cmds }
    }

    fn redirs(&mut self) -> Vec<Word> {
        let mut words = Vec::new();
        while matches!(self.peek(0), Tok::Redir(_)) {
            if let Tok::Redir(Some(w)) = self.next() {
                words.push(w);
            }
        }
        words
    }

    fn command(&mut self, stops: &[&str]) -> Node {
        if self.at_stop(stops) {
            return Node::Simple {
                words: Vec::new(),
                redirs: Vec::new(),
            };
        }
        let keyword = match self.peek(0) {
            Tok::Word(w) if w.plain => Some(w.text.clone()),
            Tok::Op("(") => {
                self.next();
                let body = self.list(&[]);
                if self.peek_op(0, ")") {
                    self.next();
                }
                let redirs = self.redirs();
                return Node::Group { body, redirs };
            }
            Tok::Arith => {
                self.next();
                return Node::Arith;
            }
            _ => None,
        };
        match keyword.as_deref() {
            Some("{") => {
                self.next();
                let body = self.list(&["}"]);
                self.expect_word("}");
                let redirs = self.redirs();
                Node::Group { body, redirs }
            }
            Some("if") => self.if_clause(),
            Some("while" | "until") => {
                self.next();
                let cond = self.list(&["do"]);
                self.expect_word("do");
                let body = self.list(&["done"]);
                self.expect_word("done");
                let redirs = self.redirs();
                Node::Loop { cond, body, redirs }
            }
            Some("for" | "select") => self.for_clause(),
            Some("case") => self.case_clause(),
            Some("function") => {
                self.next();
                let name = match self.next() {
                    Tok::Word(w) => w.text,
                    _ => String::new(),
                };
                if self.peek_op(0, "(") && self.peek_op(1, ")") {
                    self.next();
                    self.next();
                }
                self.skip_newlines();
                let body = Box::new(self.command(&[]));
                Node::Function { name, body }
            }
            Some("[[") => {
                self.next();
                let mut words = Vec::new();
                loop {
                    match self.next() {
                        Tok::Eof => break,
                        Tok::Word(w) if w.is("]]") => break,
                        Tok::Word(w) | Tok::Redir(Some(w)) => words.push(w),
                        _ => {}
                    }
                }
                Node::Test(words)
            }
            _ if self.function_header() => {
                let name = match self.next() {
                    Tok::Word(w) => w.text,
                    _ => String::new(),
                };
                self.next();
                self.next();
                self.skip_newlines();
                let body = Box::new(self.command(&[]));
                Node::Function { name, body }
            }
            _ => self.simple(),
        }
    }

    /// Whether the next tokens are `name ( )`.
    fn function_header(&mut self) -> bool {
        let named = matches!(self.peek(0), Tok::Word(w) if !w.unknown && !w.text.is_empty());
        named && self.peek_op(1, "(") && self.peek_op(2, ")")
    }

    fn simple(&mut self) -> Node {
        let mut words = Vec::new();
        let mut redirs = Vec::new();
        loop {
            match self.peek(0) {
                Tok::Word(_) => {
                    if let Tok::Word(w) = self.next() {
                        words.push(w);
                    }
                }
                Tok::Redir(_) => {
                    if let Tok::Redir(Some(w)) = self.next() {
                        redirs.push(w);
                    }
                }
                _ => break,
            }
        }
        Node::Simple { words, redirs }
    }

    fn if_clause(&mut self) -> Node {
        self.next();
        let mut arms = Vec::new();
        let mut otherwise = None;
        loop {
            let cond = self.list(&["then"]);
            self.expect_word("then");
            let body = self.list(&["elif", "else", "fi"]);
            arms.push((cond, body));
            if self.peek_word("elif") {
                self.next();
                continue;
            }
            if self.peek_word("else") {
                self.next();
                otherwise = Some(self.list(&["fi"]));
            }
            self.expect_word("fi");
            break;
        }
        let redirs = self.redirs();
        Node::If {
            arms,
            otherwise,
            redirs,
        }
    }

    fn for_clause(&mut self) -> Node {
        self.next();
        let mut words = Vec::new();
        match self.peek(0) {
            Tok::Arith | Tok::Word(_) => {
                self.next();
            }
            _ => {}
        }
        self.skip_newlines();
        if self.peek_word("in") {
            self.next();
            while let Tok::Word(_) = self.peek(0) {
                if let Tok::Word(w) = self.next() {
                    words.push(w);
                }
            }
        }
        while matches!(self.peek(0), Tok::Newline | Tok::Op(";")) {
            self.next();
        }
        let body = if self.peek_word("{") {
            vec![AndOr {
                items: vec![Pipeline {
                    negated: false,
                    cmds: vec![self.command(&[])],
                }],
                and: Vec::new(),
            }]
        } else {
            self.expect_word("do");
            let body = self.list(&["done"]);
            self.expect_word("done");
            body
        };
        let redirs = self.redirs();
        Node::For {
            words,
            body,
            redirs,
        }
    }

    fn case_clause(&mut self) -> Node {
        self.next();
        let word = match self.peek(0) {
            Tok::Word(_) => match self.next() {
                Tok::Word(w) => Some(w),
                _ => None,
            },
            _ => None,
        };
        self.skip_newlines();
        self.expect_word("in");
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            if self.peek_word("esac") {
                self.next();
                break;
            }
            if matches!(self.peek(0), Tok::Eof) {
                break;
            }
            if self.peek_op(0, "(") {
                self.next();
            }
            // The patterns are data, up to their `)`.
            loop {
                match self.next() {
                    Tok::Op(")") | Tok::Eof => break,
                    _ => {}
                }
            }
            arms.push(self.list(&["esac"]));
            if matches!(self.peek(0), Tok::Op(";;" | ";&" | ";;&")) {
                self.next();
            }
        }
        let redirs = self.redirs();
        Node::Case { word, arms, redirs }
    }
}

/// Whether a word as written is a `NAME=…`, `NAME+=…` or `NAME[…]=…`
/// assignment.
fn is_assignment(raw: &str) -> bool {
    let b = raw.as_bytes();
    if !b
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        return false;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    if b.get(i) == Some(&b'[') {
        match b[i..].iter().position(|&c| c == b']') {
            Some(close) => i += close + 1,
            None => return false,
        }
    }
    if b.get(i) == Some(&b'+') {
        i += 1;
    }
    b.get(i) == Some(&b'=')
}

/// Whether an `env` argument is a `NAME=value` word.
fn is_env_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        name.bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

fn collect_functions<'a>(list: &'a List, out: &mut BTreeMap<String, Vec<&'a Node>>) {
    for and_or in list {
        for pipeline in &and_or.items {
            for node in &pipeline.cmds {
                collect_in_node(node, out);
            }
        }
    }
}

fn collect_in_words<'a>(words: &'a [Word], out: &mut BTreeMap<String, Vec<&'a Node>>) {
    for word in words {
        for sub in &word.subs {
            collect_functions(sub, out);
        }
    }
}

fn collect_in_node<'a>(node: &'a Node, out: &mut BTreeMap<String, Vec<&'a Node>>) {
    match node {
        Node::Simple { words, redirs } => {
            collect_in_words(words, out);
            collect_in_words(redirs, out);
        }
        Node::Group { body, redirs } => {
            collect_functions(body, out);
            collect_in_words(redirs, out);
        }
        Node::If {
            arms,
            otherwise,
            redirs,
        } => {
            for (cond, body) in arms {
                collect_functions(cond, out);
                collect_functions(body, out);
            }
            if let Some(body) = otherwise {
                collect_functions(body, out);
            }
            collect_in_words(redirs, out);
        }
        Node::Loop { cond, body, redirs } => {
            collect_functions(cond, out);
            collect_functions(body, out);
            collect_in_words(redirs, out);
        }
        Node::For {
            words,
            body,
            redirs,
        } => {
            collect_in_words(words, out);
            collect_functions(body, out);
            collect_in_words(redirs, out);
        }
        Node::Case { word, arms, redirs } => {
            collect_in_words(word.as_slice(), out);
            for arm in arms {
                collect_functions(arm, out);
            }
            collect_in_words(redirs, out);
        }
        Node::Test(words) => collect_in_words(words, out),
        Node::Arith => {}
        Node::Function { name, body } => {
            out.entry(name.clone()).or_default().push(body);
            collect_in_node(body, out);
        }
    }
}

/// What guards the commands being walked.
#[derive(Debug, Clone, Default)]
struct Guard {
    /// Everything here is guarded.
    on: bool,
    /// Words an earlier test guards.
    probed: BTreeSet<String>,
}

struct Walker<'a> {
    functions: &'a BTreeMap<String, Vec<&'a Node>>,
    /// (program, line, guarded).
    runs: Vec<(String, u32, bool)>,
    /// (function, guarded).
    calls: Vec<(String, bool)>,
}

impl Walker<'_> {
    /// A function's body, as a body of its own.
    fn body(&mut self, node: &Node) {
        match node {
            Node::Group { body, redirs } => {
                self.list(body, &Guard::default(), true);
                self.words(redirs, &Guard::default());
            }
            other => self.node(other, &Guard::default()),
        }
    }

    /// A list; `body` when its commands are those of the script or of a
    /// function body, where `T || exit` guards the rest.
    fn list(&mut self, list: &List, guard: &Guard, body: bool) {
        let mut probed = guard.probed.clone();
        for and_or in list {
            let inner = Guard {
                on: guard.on,
                probed: probed.clone(),
            };
            self.and_or(and_or, &inner);
            if body {
                if let Some(names) = exit_probe(and_or) {
                    probed.extend(names);
                }
            }
        }
    }

    fn and_or(&mut self, and_or: &AndOr, guard: &Guard) {
        let mut probed = guard.probed.clone();
        for (i, pipeline) in and_or.items.iter().enumerate() {
            let before_or = and_or.and[i..].iter().any(|&and| !and);
            let inner = Guard {
                on: guard.on || before_or,
                probed: probed.clone(),
            };
            for node in &pipeline.cmds {
                self.node(node, &inner);
            }
            if and_or.and.get(i) == Some(&true) {
                if let Some(names) = probe_names(pipeline) {
                    probed.extend(names);
                }
            }
        }
    }

    fn words(&mut self, words: &[Word], guard: &Guard) {
        for word in words {
            for sub in &word.subs {
                self.list(sub, guard, false);
            }
        }
    }

    fn node(&mut self, node: &Node, guard: &Guard) {
        let condition = Guard {
            on: true,
            probed: guard.probed.clone(),
        };
        match node {
            Node::Simple { words, redirs } => {
                self.words(words, guard);
                self.words(redirs, guard);
                self.simple(words, guard);
            }
            Node::Group { body, redirs } => {
                self.list(body, guard, false);
                self.words(redirs, guard);
            }
            Node::If {
                arms,
                otherwise,
                redirs,
            } => {
                for (cond, body) in arms {
                    self.list(cond, &condition, false);
                    let mut then = guard.clone();
                    for and_or in cond {
                        for pipeline in &and_or.items {
                            then.probed
                                .extend(probe_names(pipeline).unwrap_or_default());
                        }
                    }
                    self.list(body, &then, false);
                }
                if let Some(body) = otherwise {
                    self.list(body, guard, false);
                }
                self.words(redirs, guard);
            }
            Node::Loop { cond, body, redirs } => {
                self.list(cond, &condition, false);
                self.list(body, guard, false);
                self.words(redirs, guard);
            }
            Node::For {
                words,
                body,
                redirs,
            } => {
                self.words(words, guard);
                self.list(body, guard, false);
                self.words(redirs, guard);
            }
            Node::Case { word, arms, redirs } => {
                self.words(word.as_slice(), guard);
                for arm in arms {
                    self.list(arm, guard, false);
                }
                self.words(redirs, guard);
            }
            Node::Test(words) => self.words(words, guard),
            Node::Arith | Node::Function { .. } => {}
        }
    }

    /// The program a simple command runs, through its wrappers.
    fn simple(&mut self, words: &[Word], guard: &Guard) {
        let mut i = words.iter().take_while(|w| is_assignment(&w.raw)).count();
        loop {
            let Some(word) = words.get(i) else {
                return;
            };
            if word.unknown {
                return;
            }
            match word.text.as_str() {
                "exec" => {
                    i += 1;
                    while let Some(w) = words.get(i) {
                        if w.unknown || !w.text.starts_with('-') {
                            break;
                        }
                        i += if w.text == "-a" { 2 } else { 1 };
                    }
                }
                "command" => {
                    i += 1;
                    while let Some(w) = words.get(i) {
                        if w.unknown || !w.text.starts_with('-') || w.text == "-" {
                            break;
                        }
                        if w.text.contains(['v', 'V']) {
                            return;
                        }
                        i += 1;
                    }
                }
                "env" => {
                    self.run("env", word.line, guard);
                    i += 1;
                    while let Some(w) = words.get(i) {
                        let skipped = !w.unknown
                            && (matches!(w.text.as_str(), "-i" | "-" | "--ignore-environment")
                                || is_env_assignment(&w.text));
                        if !skipped {
                            break;
                        }
                        i += 1;
                    }
                }
                "nohup" => {
                    self.run("nohup", word.line, guard);
                    i += 1;
                }
                other => {
                    self.run(other, word.line, guard);
                    return;
                }
            }
        }
    }

    fn run(&mut self, word: &str, line: u32, guard: &Guard) {
        if word.is_empty() || is_builtin(word) {
            return;
        }
        let guarded = guard.on || guard.probed.contains(word);
        if self.functions.contains_key(word) {
            self.calls.push((word.to_owned(), guarded));
        } else {
            self.runs.push((word.to_owned(), line, guarded));
        }
    }
}

/// The words a pipeline tests for: `command -v W…`, `type W…`, `hash W…`
/// or `which W…`, alone and not negated.
fn probe_names(pipeline: &Pipeline) -> Option<Vec<String>> {
    if pipeline.negated || pipeline.cmds.len() != 1 {
        return None;
    }
    let Node::Simple { words, .. } = &pipeline.cmds[0] else {
        return None;
    };
    let i = words.iter().take_while(|w| is_assignment(&w.raw)).count();
    let first = words.get(i)?;
    if first.unknown {
        return None;
    }
    let rest = &words[i + 1..];
    let options = rest
        .iter()
        .take_while(|w| !w.unknown && w.text.starts_with('-'))
        .count();
    match first.text.as_str() {
        "command" if rest[..options].iter().any(|w| w.text.contains(['v', 'V'])) => {}
        "type" | "hash" | "which" => {}
        _ => return None,
    }
    let names: Vec<String> = rest[options..]
        .iter()
        .filter(|w| !w.unknown)
        .map(|w| w.text.clone())
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The words `T || exit …` or `T || return …` guards for the rest of its
/// body.
fn exit_probe(and_or: &AndOr) -> Option<Vec<String>> {
    if and_or.items.len() != 2 || and_or.and != [false] {
        return None;
    }
    let leaves = &and_or.items[1];
    if leaves.negated || leaves.cmds.len() != 1 {
        return None;
    }
    let Node::Simple { words, .. } = &leaves.cmds[0] else {
        return None;
    };
    let i = words.iter().take_while(|w| is_assignment(&w.raw)).count();
    let word = words.get(i)?;
    if word.unknown || !matches!(word.text.as_str(), "exit" | "return") {
        return None;
    }
    probe_names(&and_or.items[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(text: &str) -> Vec<(String, u32)> {
        unguarded_runs(text)
            .into_iter()
            .map(|r| (r.program, r.line))
            .collect()
    }

    fn names(text: &str) -> Vec<String> {
        unguarded_runs(text)
            .into_iter()
            .map(|r| r.program)
            .collect()
    }

    fn run(program: &str, line: u32) -> (String, u32) {
        (program.to_owned(), line)
    }

    #[test]
    fn shebangs_that_are_read() {
        for yes in [
            "#!/bin/bash\n",
            "#!/bin/sh",
            "#! /usr/bin/dash -e\n",
            "#!/usr/bin/env bash\n",
            "#!/usr/bin/env  sh -x\n",
            "#!/usr/bin/bash\r\n",
        ] {
            assert!(is_shell_script(yes.as_bytes()), "{yes:?}");
        }
        for no in [
            "#!/usr/bin/perl\n",
            "#!/usr/bin/env python3\n",
            "#!/usr/bin/python3\n",
            "#!/bin/bashx\n",
            "#!/usr/bin/envbash\n",
            "#!/usr/bin/env zsh\n",
            "echo hi\n#!/bin/sh\n",
            "",
        ] {
            assert!(!is_shell_script(no.as_bytes()), "{no:?}");
        }
    }

    #[test]
    fn command_positions_and_substitutions() {
        assert_eq!(
            runs("#!/bin/bash\nRX=$(echo \"($A-$B)/$C\" | bc)\na; b && c | d\n"),
            [
                run("bc", 2),
                run("a", 3),
                run("b", 3),
                run("c", 3),
                run("d", 3)
            ]
        );
        assert_eq!(names("echo \"$(x)\""), ["x"]);
        assert_eq!(names("echo ${v:-$(x)}"), ["x"]);
        assert_eq!(names("v=`x --get`"), ["x"]);
        assert_eq!(names("while read l; do y; done < <(x)"), ["y", "x"]);
        assert_eq!(names("[[ $(x) == 1 ]]"), ["x"]);
        assert_eq!(names("arr=( $(x) b )"), ["x"]);
        assert_eq!(names("cat > >(x)"), ["x", "cat"]);
        assert_eq!(names("( x ) && { y; }"), ["x", "y"]);
        assert_eq!(names("! x\nif true; then y; else z; fi"), ["x", "y", "z"]);
        assert_eq!(names("case $v in\n a) x ;;\n *) y\nesac"), ["x", "y"]);
        assert_eq!(names("for f in $(x); do y \"$f\"; done"), ["x", "y"]);
    }

    #[test]
    fn data_is_never_a_command() {
        assert!(names("awk '\n x\n y { print }\n' file").contains(&"awk".to_owned()));
        assert_eq!(names("awk '\n x\n'"), ["awk"]);
        assert_eq!(names("cat <<EOF\nx\n$(y)\nEOF\nz"), ["cat", "z"]);
        assert_eq!(names("cat <<-'E'\n\tx\n\tE\nz"), ["cat", "z"]);
        assert_eq!(names("cat <<< $(x)"), ["cat"]);
        assert_eq!(names("n=$(( x + 1 ))\n(( y++ ))"), Vec::<String>::new());
        assert_eq!(names("case $v in x) true ;; esac"), Vec::<String>::new());
        assert_eq!(names("# x\necho a # y"), Vec::<String>::new());
    }

    #[test]
    fn program_words() {
        assert_eq!(names("$CMD -q"), Vec::<String>::new());
        assert_eq!(names("$(which x) -q"), ["which"]);
        assert_eq!(names("LC_ALL=C x"), ["x"]);
        assert_eq!(names("A+=1 B[2]=3 x"), ["x"]);
        assert_eq!(names("env FOO=1 x"), ["env", "x"]);
        assert_eq!(names("env -i x"), ["env", "x"]);
        assert_eq!(names("nohup x"), ["nohup", "x"]);
        assert_eq!(names("exec x"), ["x"]);
        assert_eq!(names("command x"), ["x"]);
        assert_eq!(names("command -v x"), Vec::<String>::new());
        assert_eq!(names("2>/dev/null x arg"), ["x"]);
        assert_eq!(names("\"x\" a"), ["x"]);
        assert_eq!(names("x* a; [ -f a ]; ./y"), ["./y"]);
        assert_eq!(
            names("declare -a x; source f; local y; printf a"),
            Vec::<String>::new()
        );
        assert_eq!(names("x\nx() { :; }"), Vec::<String>::new());
        assert_eq!(names("function y { :; }\ny"), Vec::<String>::new());
    }

    #[test]
    fn guards() {
        assert_eq!(names("x || true"), Vec::<String>::new());
        assert_eq!(names("true || x"), ["x"]);
        assert_eq!(names("x && y || z"), ["z"]);
        assert_eq!(names("if x; then :; fi"), Vec::<String>::new());
        assert_eq!(names("if true; then x; fi"), ["x"]);
        assert_eq!(
            names("while x; do :; done; until y; do :; done"),
            Vec::<String>::new()
        );
        assert_eq!(names("command -v x >/dev/null && x"), Vec::<String>::new());
        assert_eq!(
            names("command -v x >/dev/null && echo $(x)"),
            Vec::<String>::new()
        );
        assert_eq!(
            names("if command -v x >/dev/null; then x; fi"),
            Vec::<String>::new()
        );
        assert_eq!(names("if command -v x; then :; else x; fi"), ["x"]);
        assert_eq!(
            names("command -v x >/dev/null || exit 0\nx"),
            Vec::<String>::new()
        );
        assert_eq!(names("type x || exit 1\nx; y"), ["y"]);
        // `which` itself is a program; the `x` it tests is guarded.
        assert_eq!(names("which x >/dev/null && x"), ["which"]);
        assert_eq!(
            names("f() {\n  y=$(x) || return 1\n}\nf"),
            Vec::<String>::new()
        );
        assert_eq!(names("{ x 2>/dev/null || true; } | awk 'x'"), ["awk"]);
        assert_eq!(names("x 2>/dev/null"), ["x"]);
        assert_eq!(names("if ! W=$(x); then :; fi"), Vec::<String>::new());
        assert_eq!(names("{ x; } || true"), Vec::<String>::new());
        assert_eq!(names("! command -v x && x"), ["x"]);
    }

    #[test]
    fn functions_are_read_when_called() {
        assert_eq!(names("f() { x; }"), Vec::<String>::new());
        assert_eq!(names("f() { x; }\nf"), ["x"]);
        assert_eq!(names("f() { x; }\nf || true"), Vec::<String>::new());
        assert_eq!(names("f() { x; }\nf || true\nf"), ["x"]);
        assert_eq!(names("f() { g; }\ng() { x; }\nf"), ["x"]);
        assert_eq!(
            names("f() { x; }\neval \"f\"\nA=f; $A"),
            Vec::<String>::new()
        );
        assert_eq!(names("sh -c 'x'; bash -c \"y\""), ["sh", "bash"]);
        assert_eq!(names("f() { x; f; }\nf"), ["x"]);
    }

    #[test]
    fn line_numbers_follow_the_text() {
        assert_eq!(
            runs("a \\\n  b\nc=\"\n\"; d\n`e\nf`"),
            [run("a", 1), run("d", 4), run("e", 5), run("f", 6)]
        );
    }

    #[test]
    fn timed_and_background_pipelines_keep_command_positions() {
        assert_eq!(
            runs("time -p collect |&\n  filter &\n\\\nfinish"),
            [run("collect", 1), run("filter", 2), run("finish", 4)]
        );
    }

    #[test]
    fn combined_redirects_read_substitutions_but_skip_plain_targets() {
        assert_eq!(
            runs("collect &> log\nappend &>> \"$(log-path)\"\n{ generate; } 2>> \"$(error-path)\""),
            [
                run("collect", 1),
                run("log-path", 2),
                run("append", 2),
                run("generate", 3),
                run("error-path", 3),
            ]
        );
    }

    #[test]
    fn escapes_preserve_literal_program_words() {
        assert_eq!(
            names(r#"my\ tool; "quoted\$tool"; "dir\tool"; \[literal"#),
            ["my tool", "quoted$tool", r"dir\tool", "[literal"]
        );
        assert_eq!(names("\"line\\\njoin\""), ["linejoin"]);
    }

    #[test]
    fn data_expansions_keep_only_command_substitutions() {
        assert_eq!(
            names(r#"echo $'data\' text' ${v:-'single'\} "`quoted\$name`" `other\q`}"#),
            ["otherq"]
        );
        assert_eq!(
            names("items=(\n # ignored\n $(list-items)\n)"),
            ["list-items"]
        );
    }

    #[test]
    fn for_and_case_variants_read_only_commands() {
        assert_eq!(
            names("for ((i=0; i<2; i++)); do render; done\nselect x in first; { choose; }"),
            ["render", "choose"]
        );
        assert_eq!(
            names("case $(mode) in (a|b) one ;& c) two ;;& *) three ;; esac"),
            ["mode", "one", "two", "three"]
        );
    }

    #[test]
    fn elif_uses_its_own_probe_and_reads_the_clause_redirect() {
        assert_eq!(
            names(
                "if probe; then render; elif hash optional; then optional; fallback; fi > \"$(out)\""
            ),
            ["render", "fallback", "out"]
        );
    }

    #[test]
    fn wrapper_options_keep_the_program_and_drop_dynamic_targets() {
        assert_eq!(
            names("exec -c -a nickname /opt/actual; command -p wrapped; exec -a name \"$target\""),
            ["/opt/actual", "wrapped"]
        );
        assert_eq!(
            names(
                "env --ignore-environment VAR_2=v nohup worker; env \"$target\"; command -V worker"
            ),
            ["env", "nohup", "worker", "env"]
        );
    }

    #[test]
    fn only_a_direct_probe_and_exit_guard_the_rest_of_a_body() {
        assert_eq!(names("command -v x | cat || exit; x"), ["x"]);
        assert_eq!(names("command -v x || { exit; }; x"), ["x"]);
        assert_eq!(names("command -v x || ! exit; x"), ["x"]);
        assert_eq!(names("{ command -v x; } && x"), ["x"]);
        assert_eq!(names("command -v \"$target\" && x"), ["x"]);
        assert_eq!(names("f() { hash x || return; x; y; }; f"), ["y"]);
    }

    #[test]
    fn deep_substitutions_skip_the_inner_command_and_resume_after_it() {
        let text = format!(
            "echo {}discarded (ignored){}; after",
            "$(echo ".repeat(MAX_DEPTH + 1),
            ")".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(names(&text), ["after"]);

        let text = format!(
            "echo {}`discarded`{}; after",
            "$(echo ".repeat(MAX_DEPTH),
            ")".repeat(MAX_DEPTH)
        );
        assert_eq!(names(&text), ["after"]);
    }

    #[test]
    fn unfinished_constructs_keep_commands_parsed_so_far() {
        assert_eq!(names("first; ) next; final >"), ["first", "next", "final"]);
        assert_eq!(
            names("first; [[ $(left) < $(right)"),
            ["first", "left", "right"]
        );
        assert_eq!(
            names("first; case mode in one) second ;;"),
            ["first", "second"]
        );
        assert_eq!(names("first; array=( $(second)"), ["first", "second"]);
        assert_eq!(
            names("first; function helper() remote; helper"),
            ["first", "remote"]
        );
    }

    #[test]
    fn group_redirects_skip_heredoc_data_and_resume_at_the_next_line() {
        assert_eq!(
            runs("{ collect; } <<EOF\nignored\nEOF\nfinish"),
            [run("collect", 1), run("finish", 4)]
        );
        assert_eq!(names("collect <<"), ["collect"]);
    }

    #[test]
    fn continuation_inside_a_program_word_preserves_its_start_line() {
        assert_eq!(
            runs("col\\\nlect | filter\nfinish\\"),
            [run("collect", 1), run("filter", 2), run("finish", 3)]
        );
        assert_eq!(
            names("collect>\"$(log-path)\"; time finish"),
            ["log-path", "collect", "finish"]
        );
    }

    #[test]
    fn incomplete_nested_commands_keep_their_visible_programs() {
        assert_eq!(names("echo $(discover"), ["discover"]);
        assert_eq!(names("(collect; filter"), ["collect", "filter"]);
        assert_eq!(names("collect |"), ["collect"]);
        assert_eq!(names("if true; then collect"), ["collect"]);
        assert_eq!(names("for; do collect; done"), ["collect"]);
        assert_eq!(names("case\nin *) collect ;; esac"), ["collect"]);
        assert_eq!(names("function (collect); finish"), ["finish"]);
    }

    #[test]
    fn punctuation_inside_data_and_dynamic_probes_keeps_following_commands() {
        assert_eq!(
            names("items=(<literal)\n[[ ( $(probe) ) ]]\n\"$probe\" && finish"),
            ["probe", "finish"]
        );
        assert_eq!(names("unfinished[subscript; finish"), ["finish"]);
    }
}
