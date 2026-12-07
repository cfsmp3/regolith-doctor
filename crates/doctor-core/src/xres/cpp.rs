//! The C preprocessor both sessions run over resource files.
//!
//! The i3 session's `xrdb` and the sway session's `trawld` both run GCC's
//! `cpp -fno-extended-identifiers` (through `regolith-xres-cpp`); `xrdb`
//! adds `-P`. This module produces what that preprocessor writes, from the
//! files under the root, without running it:
//!
//! - directives: `#define` (object-like, function-like and variadic),
//!   `#undef`, `#ifdef`, `#ifndef`, `#if`, `#elif`, `#else`, `#endif`,
//!   `#include` (quoted and angled, with the `-I` directories), and the
//!   ones that change nothing in the output (`#error`, `#warning`, `#line`,
//!   `#pragma`, line markers, the null directive);
//! - a line whose first token is `#` and that is no directive is dropped;
//!   a missing include target ends the whole run, keeping what came
//!   before it;
//! - macro expansion as GCC's cpplib does it, with argument pre-expansion,
//!   stringification, pasting, rescanning and painted names, and GCC's
//!   predefined macros (`data/cpp-predefined.h`);
//! - output spacing as GCC prints it: a space where the source had
//!   whitespace, and where two tokens would otherwise read as one at a
//!   macro boundary;
//! - the output layout of each mode ([`Layout`]).
//!
//! Every output line keeps where its first token was written, so entries
//! can be traced back to a file and line through includes and macros.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::lex::{self, Comment, Kind, Lexeme, Lexer, Punct, Source};
use crate::rootfs::{FileKind, RootFs};

/// GCC's predefined macros (GCC 15, x86-64, C), as `cpp -dM -E` lists them.
const PREDEFINED: &str = include_str!("../../../../data/cpp-predefined.h");

/// The deepest include nesting GCC allows.
const MAX_INCLUDE_DEPTH: usize = 200;
/// Files a single run may open, counting repeats; a bound for include
/// loops that GCC would follow until it runs out of memory.
const MAX_FILES_OPENED: usize = 2000;
/// Tokens a single run may produce, a bound for runaway macro expansion.
const MAX_TOKENS: usize = 4_000_000;

/// How the output is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// `cpp -P`, as `xrdb` runs it for the i3 session: each logical line
    /// (after splicing and comment removal) gives one output line.
    Logical,
    /// `cpp` without `-P`, as `trawld` runs it for the sway session: text
    /// that comes from a later physical line than the text before it on
    /// its logical line starts an output line of its own.
    Physical,
}

/// How to preprocess one file.
#[derive(Debug, Clone)]
pub struct Options {
    /// The output layout.
    pub layout: Layout,
    /// The `-I` directories, as paths inside the root.
    pub include_dirs: Vec<String>,
    /// Macros defined before the file is read, besides GCC's own, as
    /// `(name, value)`.
    pub defines: Vec<(String, String)>,
    /// Whether the file reaches the preprocessor on standard input, as
    /// `trawld` passes it, so that `__FILE__` is `<stdin>`; `xrdb` names the
    /// file on the command line instead.
    pub stdin: bool,
}

/// A place in the input: a file of [`Output::files`] and a physical line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Loc {
    /// Index into [`Output::files`].
    pub file: usize,
    /// 1-based physical line.
    pub line: u32,
}

/// A location that is not in any file: GCC's own definitions.
const BUILTIN: usize = usize::MAX;

/// One output line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The text, without leading blanks or a line ending.
    pub text: Vec<u8>,
    /// Whether the preprocessor put blanks before the text.
    pub indented: bool,
    /// Where the first token was written; for a token a macro produced,
    /// where its text is in the macro's definition, or the macro call when
    /// the definition is GCC's own.
    pub origin: Loc,
    /// Where the line starts in the file being read: the first token's
    /// place, or the macro call that produced it.
    pub start: Loc,
    /// The macros whose expansion contributed to the line, in order.
    pub macros: Vec<String>,
}

/// A file the run read.
#[derive(Debug, Clone)]
pub struct File {
    /// Its path inside the root.
    pub path: String,
    /// Its contents.
    pub source: Rc<Source>,
    /// Its comments.
    pub comments: Vec<Comment>,
}

/// Something the run met that the checks report on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A line whose first token is `#` but that is no directive; the line
    /// was dropped.
    NotADirective(Loc),
    /// An `#include` and the file it led to.
    Include {
        /// The directive.
        at: Loc,
        /// The target as written.
        target: String,
        /// `<...>` rather than `"..."`.
        angled: bool,
        /// Index of the file it read, when it found one.
        found: Option<usize>,
    },
    /// In the physical layout, text that started a new output line
    /// although it belongs to the logical line before.
    Break {
        /// Where the moved text is.
        at: Loc,
        /// The physical line the output line before it came from.
        after: u32,
    },
}

/// What preprocessing one file gave.
#[derive(Debug, Clone)]
pub struct Output {
    /// The files read: the file itself first, then every included one.
    pub files: Vec<File>,
    /// The output lines that hold text.
    pub lines: Vec<Line>,
    /// What the checks may want to know about, in order.
    pub events: Vec<Event>,
    /// The directive that ended the run, when an include target was
    /// missing (or a limit was hit).
    pub fatal: Option<Loc>,
}

impl Output {
    /// The path of a location's file.
    pub fn path(&self, loc: Loc) -> &str {
        self.files.get(loc.file).map_or("", |f| f.path.as_str())
    }
}

/// Preprocesses the file at `path` (inside the root). `None` when it is
/// not a regular file that can be read.
pub fn preprocess(fs: &RootFs, path: &str, options: &Options) -> Option<Output> {
    let bytes = fs.read(path).ok().flatten()?;
    let mut engine = Engine::new(fs, options);
    engine.run(path, bytes);
    Some(engine.finish())
}

/// The file at `path` as `xrdb -nocpp` reads it, in the shape of a
/// preprocessor's output: one line per physical line that holds text, a
/// line ending in `\` continued on the next, nothing expanded or dropped.
/// `None` when it is not a regular file that can be read.
pub fn unprocessed(fs: &RootFs, path: &str) -> Option<Output> {
    let bytes = fs.read(path).ok().flatten()?;
    let mut lines: Vec<Line> = Vec::new();
    let mut continued = false;
    for (i, raw) in bytes.split(|&b| b == b'\n').enumerate() {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        let (raw, next) = match raw.strip_suffix(b"\\") {
            Some(rest) => (rest, true),
            None => (raw, false),
        };
        let loc = Loc {
            file: 0,
            line: i as u32 + 1,
        };
        match lines.last_mut() {
            Some(last) if continued => last.text.extend_from_slice(raw),
            _ => {
                let text = raw.trim_ascii_start();
                if !text.is_empty() || next {
                    lines.push(Line {
                        text: text.to_vec(),
                        indented: text.len() != raw.len(),
                        origin: loc,
                        start: loc,
                        macros: Vec::new(),
                    });
                }
            }
        }
        continued = next;
    }
    Some(Output {
        files: vec![File {
            path: path.to_owned(),
            source: Rc::new(Source::new(bytes)),
            comments: Vec::new(),
        }],
        lines,
        events: Vec::new(),
        fatal: None,
    })
}

/// Preprocesses text that is not read from a file, as if it were the file
/// `path`. Includes are looked up under the root.
pub fn preprocess_bytes(fs: &RootFs, path: &str, bytes: Vec<u8>, options: &Options) -> Output {
    let mut engine = Engine::new(fs, options);
    engine.run(path, bytes);
    engine.finish()
}

#[derive(Debug, Clone)]
struct Tok {
    kind: Kind,
    text: Rc<[u8]>,
    /// Whitespace came before it (GCC's `PREV_WHITE`).
    white: bool,
    /// First token of a logical line, straight from the lexer.
    bol: bool,
    /// A macro name that must not expand (painted).
    no_expand: bool,
    /// Where its text was written.
    spell: Loc,
    /// Where the outermost macro call that produced it is; its own place
    /// for text that no macro produced.
    point: Loc,
    /// In a definition: the parameter it names.
    param: Option<usize>,
    /// In a definition: the parameter is stringified (`#x`).
    stringify: bool,
    /// In a definition: `##` follows.
    paste_left: bool,
}

impl Tok {
    fn is(&self, punct: Punct) -> bool {
        self.kind == Kind::Punct(punct)
    }
}

#[derive(Debug, Clone)]
enum Item {
    Tok(Tok),
    /// GCC's padding token, carrying its source's `PREV_WHITE` (`None` for
    /// padding without a source).
    Pad(Option<bool>),
    /// End of the input, of a directive, or of an included file while
    /// arguments are collected.
    Eof,
    /// End of a macro argument being expanded.
    ArgEnd,
}

/// An include target that was found: the directive, the target as
/// written, whether it was angled, the path, the bytes and the name GCC
/// gives the file.
type PendingInclude = (Loc, String, bool, String, Vec<u8>, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Builtin {
    Line,
    File,
    BaseFile,
    FileName,
    IncludeLevel,
    Counter,
    Date,
    Time,
    Timestamp,
}

#[derive(Debug)]
struct Macro {
    function_like: bool,
    params: Vec<Rc<[u8]>>,
    variadic: bool,
    body: Vec<Tok>,
    builtin: Option<Builtin>,
}

#[derive(Debug)]
struct Context {
    items: Vec<Item>,
    pos: usize,
    /// The macro this is the expansion of; it is disabled while the
    /// context is open.
    macro_name: Option<Rc<[u8]>>,
}

#[derive(Debug)]
struct Cond {
    /// The enclosing text was skipped already.
    outer_skip: bool,
    /// A branch was taken.
    taken: bool,
    /// The current branch is being skipped.
    skipping: bool,
    /// `#else` was seen.
    seen_else: bool,
}

#[derive(Debug)]
struct Frame {
    file: usize,
    source: Rc<Source>,
    lexer: Lexer,
    conds: Vec<Cond>,
    /// The directory of the file, for quoted includes.
    dir: String,
    /// The name GCC gives the file in `__FILE__`.
    display: String,
    /// The current directive's line has been read to its end.
    line_done: bool,
    /// The file's comments are recorded (first time it is read).
    keep_comments: bool,
    /// What `#line` and line markers add to physical line numbers.
    line_delta: i64,
}

struct Engine<'a> {
    fs: &'a RootFs,
    options: &'a Options,
    files: Vec<File>,
    frames: Vec<Frame>,
    macros: HashMap<Rc<[u8]>, Rc<Macro>>,
    disabled: HashSet<Rc<[u8]>>,
    contexts: Vec<Context>,
    /// Lexer tokens put back, last on top.
    lookahead: Vec<Tok>,
    /// The last token came from the lexer (not from a context).
    from_lexer: bool,
    in_directive: bool,
    prevent_expansion: u32,
    /// 0, 1 while looking for a call's `(`, 2 while collecting arguments.
    parsing_args: u8,
    events: Vec<Event>,
    fatal: Option<Loc>,
    printer: Printer,
    expanded: Vec<Rc<[u8]>>,
    counter: u64,
    opened: usize,
    produced: usize,
    base_display: String,
}

impl<'a> Engine<'a> {
    fn new(fs: &'a RootFs, options: &'a Options) -> Self {
        let mut engine = Engine {
            fs,
            options,
            files: Vec::new(),
            frames: Vec::new(),
            macros: HashMap::new(),
            disabled: HashSet::new(),
            contexts: Vec::new(),
            lookahead: Vec::new(),
            from_lexer: false,
            in_directive: false,
            prevent_expansion: 0,
            parsing_args: 0,
            events: Vec::new(),
            fatal: None,
            printer: Printer::new(options.layout),
            expanded: Vec::new(),
            counter: 0,
            opened: 0,
            produced: 0,
            base_display: String::new(),
        };
        engine.predefine();
        engine
    }

    /// Defines GCC's macros, the builtins and the caller's defines.
    fn predefine(&mut self) {
        let mut prelude = PREDEFINED.as_bytes().to_vec();
        for (name, value) in &self.options.defines {
            prelude.extend_from_slice(format!("#define {name} {value}\n").as_bytes());
        }
        let source = Rc::new(Source::new(prelude));
        self.frames.push(Frame {
            file: BUILTIN,
            source,
            lexer: Lexer::new(),
            conds: Vec::new(),
            dir: String::new(),
            display: "<built-in>".into(),
            line_done: false,
            keep_comments: false,
            line_delta: 0,
        });
        while let Item::Tok(_) = self.lex_token() {}
        self.frames.clear();
        self.events.clear();
        for (name, builtin) in [
            ("__LINE__", Builtin::Line),
            ("__FILE__", Builtin::File),
            ("__BASE_FILE__", Builtin::BaseFile),
            ("__FILE_NAME__", Builtin::FileName),
            ("__INCLUDE_LEVEL__", Builtin::IncludeLevel),
            ("__COUNTER__", Builtin::Counter),
            ("__DATE__", Builtin::Date),
            ("__TIME__", Builtin::Time),
            ("__TIMESTAMP__", Builtin::Timestamp),
        ] {
            self.macros.insert(
                Rc::from(name.as_bytes()),
                Rc::new(Macro {
                    function_like: false,
                    params: Vec::new(),
                    variadic: false,
                    body: Vec::new(),
                    builtin: Some(builtin),
                }),
            );
        }
    }

    fn run(&mut self, path: &str, bytes: Vec<u8>) {
        self.base_display = if self.options.stdin {
            "<stdin>".into()
        } else {
            path.to_owned()
        };
        let display = self.base_display.clone();
        self.push_file(path, bytes, display);
        loop {
            let item = self.get_token();
            for name in self.expanded.drain(..) {
                self.printer
                    .note_macro(String::from_utf8_lossy(&name).into_owned());
            }
            match item {
                // Outside directives and argument lists the end of input is
                // the end of the last file.
                Item::Eof => break,
                Item::ArgEnd => {}
                Item::Pad(source) => self.printer.padding(source),
                Item::Tok(tok) => {
                    self.produced += 1;
                    if self.produced > MAX_TOKENS {
                        self.stop(tok.point);
                        break;
                    }
                    if let Some(event) = self.printer.token(&tok) {
                        self.events.push(event);
                    }
                }
            }
        }
    }

    fn finish(mut self) -> Output {
        while let Some(frame) = self.frames.pop() {
            self.close_frame(frame);
        }
        Output {
            files: self.files,
            lines: self.printer.finish(),
            events: self.events,
            fatal: self.fatal,
        }
    }

    fn push_file(&mut self, path: &str, bytes: Vec<u8>, display: String) -> usize {
        self.opened += 1;
        let existing = self.files.iter().position(|f| f.path == path);
        let (file, source, keep_comments) = match existing {
            Some(index) => (index, self.files[index].source.clone(), false),
            None => {
                let source = Rc::new(Source::new(bytes));
                self.files.push(File {
                    path: path.to_owned(),
                    source: source.clone(),
                    comments: Vec::new(),
                });
                (self.files.len() - 1, source, true)
            }
        };
        let dir = match path.rsplit_once('/') {
            Some(("", _)) => "/".to_owned(),
            Some((dir, _)) => dir.to_owned(),
            None => "/".to_owned(),
        };
        self.frames.push(Frame {
            file,
            source,
            lexer: Lexer::new(),
            conds: Vec::new(),
            dir,
            display,
            line_done: false,
            keep_comments,
            line_delta: 0,
        });
        file
    }

    fn close_frame(&mut self, frame: Frame) {
        if frame.keep_comments && frame.file != BUILTIN {
            self.files[frame.file].comments = frame.lexer.comments;
        }
    }

    /// Ends the run at `at`: what was produced so far stays.
    fn stop(&mut self, at: Loc) {
        if self.fatal.is_none() {
            self.fatal = Some(at);
        }
        while let Some(frame) = self.frames.pop() {
            self.close_frame(frame);
        }
        self.contexts.clear();
        self.lookahead.clear();
    }

    fn skipping(&self) -> bool {
        self.frames
            .last()
            .and_then(|f| f.conds.last())
            .is_some_and(|c| c.skipping)
    }

    fn make_tok(&self, frame: &Frame, lexeme: &Lexeme) -> Tok {
        let loc = Loc {
            file: frame.file,
            line: frame.source.line_of(lexeme.span.start),
        };
        Tok {
            kind: lexeme.kind,
            text: Rc::from(&frame.source.text[lexeme.span.clone()]),
            white: lexeme.white,
            bol: lexeme.bol,
            no_expand: false,
            spell: loc,
            point: loc,
            param: None,
            stringify: false,
            paste_left: false,
        }
    }

    /// The next token of the current directive's line, unexpanded.
    fn directive_token(&mut self) -> Option<Tok> {
        let frame = self.frames.last_mut()?;
        if frame.line_done {
            return None;
        }
        let source = frame.source.clone();
        match frame.lexer.next(&source, true) {
            Some(lexeme) => {
                let frame = self.frames.last()?;
                Some(self.make_tok(frame, &lexeme))
            }
            None => {
                frame.line_done = true;
                None
            }
        }
    }

    /// Reads the rest of the current directive's line.
    fn finish_directive_line(&mut self) {
        while self.directive_token().is_some() {}
    }

    /// The next token from the files, with directives handled, skipped
    /// text passed over and line changes reported to the printer.
    fn lex_token(&mut self) -> Item {
        loop {
            let tok = if let Some(tok) = self.lookahead.pop() {
                tok
            } else {
                let Some(frame) = self.frames.last_mut() else {
                    return Item::Eof;
                };
                if self.in_directive {
                    if frame.line_done {
                        return Item::Eof;
                    }
                    let source = frame.source.clone();
                    match frame.lexer.next(&source, true) {
                        Some(lexeme) => {
                            let frame = self.frames.last().unwrap();
                            self.make_tok(frame, &lexeme)
                        }
                        None => {
                            frame.line_done = true;
                            return Item::Eof;
                        }
                    }
                } else {
                    let source = frame.source.clone();
                    match frame.lexer.next(&source, false) {
                        Some(lexeme) => {
                            let frame = self.frames.last().unwrap();
                            self.make_tok(frame, &lexeme)
                        }
                        None => {
                            // End of a file. Arguments never run past it.
                            if self.parsing_args > 0 || self.frames.len() == 1 {
                                if self.frames.len() == 1 && self.parsing_args == 0 {
                                    let frame = self.frames.pop().unwrap();
                                    self.close_frame(frame);
                                }
                                return Item::Eof;
                            }
                            let frame = self.frames.pop().unwrap();
                            self.close_frame(frame);
                            continue;
                        }
                    }
                }
            };
            self.from_lexer = true;
            if tok.bol && !self.in_directive {
                if tok.is(Punct::Hash) && self.parsing_args != 1 {
                    self.directive(&tok);
                    continue;
                }
                if self.skipping() {
                    self.skip_line();
                    continue;
                }
                if self.parsing_args == 0 {
                    self.printer.line_change(&tok);
                }
            }
            return Item::Tok(tok);
        }
    }

    fn skip_line(&mut self) {
        if let Some(frame) = self.frames.last_mut() {
            let source = frame.source.clone();
            frame.lexer.quiet = true;
            frame.lexer.skip_line(&source);
            frame.lexer.quiet = false;
        }
    }

    /// The next token after macro expansion.
    fn get_token(&mut self) -> Item {
        loop {
            let item = match self.contexts.last_mut() {
                Some(ctx) if ctx.pos < ctx.items.len() => {
                    let item = ctx.items[ctx.pos].clone();
                    ctx.pos += 1;
                    self.from_lexer = false;
                    item
                }
                Some(_) => {
                    let ctx = self.contexts.pop().unwrap();
                    if let Some(name) = ctx.macro_name {
                        self.disabled.remove(&name);
                    }
                    if self.in_directive {
                        continue;
                    }
                    return Item::Pad(None);
                }
                None => self.lex_token(),
            };
            let Item::Tok(mut tok) = item else {
                return item;
            };
            if tok.kind != Kind::Name || tok.no_expand {
                return Item::Tok(tok);
            }
            let Some(m) = self.macros.get(&tok.text).cloned() else {
                return Item::Tok(tok);
            };
            if self.disabled.contains(&tok.text) {
                tok.no_expand = true;
                if !self.from_lexer {
                    if let Some(ctx) = self.contexts.last_mut() {
                        ctx.items[ctx.pos - 1] = Item::Tok(tok.clone());
                    }
                }
                return Item::Tok(tok);
            }
            if self.prevent_expansion > 0 {
                return Item::Tok(tok);
            }
            let outermost = self.contexts.is_empty();
            if self.enter_macro(&m, &tok) {
                if self.in_directive {
                    continue;
                }
                if outermost {
                    self.expanded.push(tok.text.clone());
                }
                return Item::Pad(Some(tok.white));
            }
            return Item::Tok(tok);
        }
    }

    /// Puts the token just read back.
    fn back_up(&mut self, item: Item) {
        if self.from_lexer {
            if let Item::Tok(tok) = item {
                self.lookahead.push(tok);
            }
        } else if let Some(ctx) = self.contexts.last_mut() {
            ctx.pos -= 1;
            ctx.items[ctx.pos] = item;
        }
    }

    fn push_context(&mut self, items: Vec<Item>, macro_name: Option<Rc<[u8]>>) {
        if let Some(name) = &macro_name {
            self.disabled.insert(name.clone());
        }
        self.contexts.push(Context {
            items,
            pos: 0,
            macro_name,
        });
    }

    /// Starts the expansion of `m` called by `name`. False when it does
    /// not expand: a function-like macro without arguments, or a call
    /// with the wrong arguments.
    fn enter_macro(&mut self, m: &Rc<Macro>, name: &Tok) -> bool {
        if let Some(builtin) = m.builtin {
            let tok = self.builtin(builtin, name);
            self.push_context(vec![Item::Tok(tok)], None);
            return true;
        }
        let items = if m.function_like {
            self.prevent_expansion += 1;
            self.parsing_args = 1;
            let args = self.funlike_invocation(m);
            self.parsing_args = 0;
            self.prevent_expansion -= 1;
            let Some(mut args) = args else {
                return false;
            };
            if m.params.is_empty() {
                self.body_items(m, name)
            } else {
                self.replace_args(m, &mut args, name)
            }
        } else {
            self.body_items(m, name)
        };
        self.push_context(items, Some(name.text.clone()));
        true
    }

    /// The tokens of a definition as an expansion at `name`.
    fn body_items(&self, m: &Macro, name: &Tok) -> Vec<Item> {
        let tokens: Vec<Tok> = m
            .body
            .iter()
            .map(|t| {
                let mut t = t.clone();
                t.point = name.point;
                t.bol = false;
                t
            })
            .collect();
        paste_all(tokens.into_iter().map(Item::Tok).collect())
    }

    /// Looks for the `(` of a call and collects the arguments.
    fn funlike_invocation(&mut self, m: &Macro) -> Option<Vec<Vec<Item>>> {
        let mut padding: Option<Option<bool>> = None;
        let item = loop {
            match self.get_token() {
                Item::Pad(source) => {
                    let replace = match padding {
                        None | Some(None) => true,
                        Some(Some(white)) => !white && source.is_none(),
                    };
                    if replace {
                        padding = Some(source);
                    }
                }
                other => break other,
            }
        };
        if let Item::Tok(tok) = &item {
            if tok.is(Punct::OpenParen) {
                self.parsing_args = 2;
                return self.collect_args(m);
            }
        }
        match item {
            Item::Eof => {}
            other => self.back_up(other),
        }
        if let Some(source) = padding {
            self.push_context(vec![Item::Pad(source)], None);
        }
        None
    }

    fn collect_args(&mut self, m: &Macro) -> Option<Vec<Vec<Item>>> {
        let mut args: Vec<Vec<Item>> = Vec::new();
        let mut current: Vec<Item> = Vec::new();
        let mut depth = 0u32;
        let end = loop {
            let item = self.get_token();
            match &item {
                Item::Pad(_) => {
                    if !current.is_empty() {
                        current.push(item);
                    }
                }
                Item::Tok(tok) => {
                    if tok.is(Punct::OpenParen) {
                        depth += 1;
                    } else if tok.is(Punct::CloseParen) {
                        if depth == 0 {
                            args.push(trim_padding(std::mem::take(&mut current)));
                            break item;
                        }
                        depth -= 1;
                    } else if tok.is(Punct::Comma)
                        && depth == 0
                        && !(m.variadic && args.len() + 1 == m.params.len())
                    {
                        args.push(trim_padding(std::mem::take(&mut current)));
                        continue;
                    }
                    current.push(item);
                }
                Item::Eof | Item::ArgEnd => {
                    args.push(trim_padding(std::mem::take(&mut current)));
                    break item;
                }
            }
        };
        if matches!(end, Item::Eof | Item::ArgEnd) {
            if matches!(end, Item::ArgEnd) {
                self.back_up(end);
            }
            return None;
        }
        if args.len() == 1 && m.params.is_empty() && args[0].is_empty() {
            args.clear();
        }
        if args.len() + 1 == m.params.len() && m.variadic {
            args.push(Vec::new());
        }
        (args.len() == m.params.len()).then_some(args)
    }

    /// Expands one argument completely, as GCC does before substituting it.
    fn expand_arg(&mut self, raw: &[Item]) -> Vec<Item> {
        let mut items = raw.to_vec();
        items.push(Item::ArgEnd);
        let depth = self.contexts.len();
        self.contexts.push(Context {
            items,
            pos: 0,
            macro_name: None,
        });
        let mut out = Vec::new();
        loop {
            match self.get_token() {
                Item::ArgEnd => break,
                Item::Eof => break,
                item => out.push(item),
            }
        }
        // The argument's context is on top again once its end is read.
        while self.contexts.len() > depth {
            let ctx = self.contexts.pop().unwrap();
            if let Some(name) = ctx.macro_name {
                self.disabled.remove(&name);
            }
        }
        out
    }

    fn replace_args(&mut self, m: &Macro, args: &mut [Vec<Item>], name: &Tok) -> Vec<Item> {
        let mut expanded: Vec<Option<Vec<Item>>> = vec![None; args.len()];
        let mut out = Vec::new();
        for (index, src) in m.body.iter().enumerate() {
            let Some(param) = src.param else {
                let mut t = src.clone();
                t.point = name.point;
                t.bol = false;
                out.push(Item::Tok(t));
                continue;
            };
            let after_paste = index > 0 && m.body[index - 1].paste_left;
            let from: Vec<Item> = if src.stringify {
                vec![Item::Tok(stringify(&args[param], src, name))]
            } else if src.paste_left || after_paste {
                args[param].clone()
            } else {
                if expanded[param].is_none() {
                    expanded[param] = Some(self.expand_arg(&args[param]));
                }
                expanded[param].clone().unwrap_or_default()
            };
            if !self.in_directive && index > 0 && !after_paste {
                out.push(Item::Pad(Some(src.white)));
            }
            let count = from.len();
            for (i, item) in from.into_iter().enumerate() {
                out.push(match item {
                    Item::Tok(mut t) => {
                        t.point = name.point;
                        t.bol = false;
                        t.paste_left = src.paste_left && i + 1 == count;
                        Item::Tok(t)
                    }
                    other => other,
                });
            }
            if !self.in_directive && !src.paste_left {
                out.push(Item::Pad(None));
            }
        }
        paste_all(out)
    }

    fn builtin(&mut self, builtin: Builtin, name: &Tok) -> Tok {
        let file_display = self
            .frames
            .last()
            .map(|f| f.display.clone())
            .unwrap_or_default();
        let delta = self.frames.last().map_or(0, |f| f.line_delta);
        let (kind, text) = match builtin {
            Builtin::Line => (
                Kind::Number,
                (i64::from(name.point.line) + delta).to_string(),
            ),
            Builtin::File => (Kind::Str, quote(&file_display)),
            Builtin::BaseFile => (Kind::Str, quote(&self.base_display)),
            Builtin::FileName => (
                Kind::Str,
                quote(file_display.rsplit('/').next().unwrap_or_default()),
            ),
            Builtin::IncludeLevel => (
                Kind::Number,
                self.frames.len().saturating_sub(1).to_string(),
            ),
            Builtin::Counter => {
                self.counter += 1;
                (Kind::Number, (self.counter - 1).to_string())
            }
            // The time of a login the doctor did not see; GCC writes these
            // when it has no time to give.
            Builtin::Date => (Kind::Str, "\"??? ?? ????\"".into()),
            Builtin::Time => (Kind::Str, "\"??:??:??\"".into()),
            Builtin::Timestamp => (Kind::Str, "\"??? ??? ?? ??:??:?? ????\"".into()),
        };
        Tok {
            kind,
            text: Rc::from(text.as_bytes()),
            white: false,
            bol: false,
            no_expand: false,
            spell: Loc {
                file: BUILTIN,
                line: 0,
            },
            point: name.point,
            param: None,
            stringify: false,
            paste_left: false,
        }
    }

    /// Handles the directive whose `#` is `hash`.
    fn directive(&mut self, hash: &Tok) {
        self.in_directive = true;
        let depth = self.contexts.len();
        if let Some(frame) = self.frames.last_mut() {
            frame.line_done = false;
        }
        let mut include = None;
        let skipping = self.skipping();
        let name = self.directive_token();
        let word = name
            .as_ref()
            .filter(|t| t.kind == Kind::Name)
            .map(|t| t.text.to_vec());
        let at = hash.spell;
        match word.as_deref() {
            Some(b"ifdef") | Some(b"ifndef") => {
                let defined = self
                    .directive_token()
                    .filter(|t| t.kind == Kind::Name)
                    .is_some_and(|t| self.macros.contains_key(&t.text));
                let wanted = word.as_deref() == Some(b"ifdef");
                self.push_cond(skipping, defined == wanted);
            }
            Some(b"if") => {
                let value = !skipping && self.eval_condition();
                self.push_cond(skipping, value);
            }
            Some(b"elif") | Some(b"elifdef") | Some(b"elifndef") => {
                let decide = self
                    .frames
                    .last()
                    .and_then(|f| f.conds.last())
                    .is_some_and(|c| !c.outer_skip && !c.taken);
                let value = decide
                    && match word.as_deref() {
                        Some(b"elif") => self.eval_condition(),
                        Some(kind) => {
                            let defined = self
                                .directive_token()
                                .filter(|t| t.kind == Kind::Name)
                                .is_some_and(|t| self.macros.contains_key(&t.text));
                            defined == (kind == b"elifdef")
                        }
                        None => false,
                    };
                if let Some(cond) = self.frames.last_mut().and_then(|f| f.conds.last_mut()) {
                    cond.skipping = cond.outer_skip || cond.taken || !value;
                    cond.taken |= value;
                }
            }
            Some(b"else") => {
                if let Some(cond) = self.frames.last_mut().and_then(|f| f.conds.last_mut()) {
                    if !cond.seen_else {
                        cond.seen_else = true;
                        cond.skipping = cond.outer_skip || cond.taken;
                        cond.taken = true;
                    }
                }
            }
            Some(b"endif") => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.conds.pop();
                }
            }
            _ if skipping => {}
            Some(b"define") => self.define(),
            Some(b"undef") => {
                if let Some(t) = self.directive_token().filter(|t| t.kind == Kind::Name) {
                    self.macros.remove(&t.text);
                }
            }
            Some(b"include") | Some(b"include_next") | Some(b"import") => {
                include = self.include(at);
            }
            Some(b"line") => {
                if let Some(number) = self.directive_token() {
                    self.renumber(at, &number);
                }
            }
            Some(
                b"error" | b"warning" | b"pragma" | b"ident" | b"sccs" | b"assert" | b"unassert"
                | b"embed",
            ) => {}
            // A line marker, `# 33 "file"`, renumbers the lines after it
            // (for `__LINE__`); it writes nothing.
            None if name.as_ref().is_some_and(|t| {
                t.kind == Kind::Number && t.text.iter().all(u8::is_ascii_digit)
            }) =>
            {
                if let Some(number) = &name {
                    self.renumber(at, number);
                }
            }
            // The null directive.
            None if name.is_none() => {}
            _ => self.events.push(Event::NotADirective(at)),
        }
        self.finish_directive_line();
        self.in_directive = false;
        // Expansions inside the directive (`#if`) leave nothing behind.
        while self.contexts.len() > depth {
            if let Some(name) = self.contexts.pop().and_then(|c| c.macro_name) {
                self.disabled.remove(&name);
            }
        }
        if let Some((at, target, angled, path, bytes, display)) = include {
            let index = self.push_file(&path, bytes, display);
            self.events.push(Event::Include {
                at,
                target,
                angled,
                found: Some(index),
            });
        }
    }

    /// `#line N` or a line marker at `at`: the next line is line N.
    fn renumber(&mut self, at: Loc, number: &Tok) {
        let Some(n) = std::str::from_utf8(&number.text)
            .ok()
            .and_then(|t| t.parse::<i64>().ok())
        else {
            return;
        };
        if let Some(frame) = self.frames.last_mut() {
            frame.line_delta = n - (i64::from(at.line) + 1);
        }
    }

    fn push_cond(&mut self, outer_skip: bool, value: bool) {
        if let Some(frame) = self.frames.last_mut() {
            frame.conds.push(Cond {
                outer_skip,
                taken: value,
                skipping: outer_skip || !value,
                seen_else: false,
            });
        }
    }

    /// Reads a `#define` from the rest of the line.
    fn define(&mut self) {
        let Some(name) = self.directive_token() else {
            return;
        };
        if name.kind != Kind::Name || &*name.text == b"defined" {
            return;
        }
        let mut params: Vec<Rc<[u8]>> = Vec::new();
        let mut variadic = false;
        let mut function_like = false;
        let mut first = self.directive_token();
        if let Some(t) = &first {
            // A function-like macro has `(` right after its name.
            if t.is(Punct::OpenParen) && !t.white {
                function_like = true;
                let mut expect_name = true;
                loop {
                    let Some(t) = self.directive_token() else {
                        return;
                    };
                    match t.kind {
                        Kind::Punct(Punct::CloseParen) if !expect_name || params.is_empty() => {
                            break;
                        }
                        Kind::Name if expect_name && !variadic => {
                            params.push(t.text.clone());
                            expect_name = false;
                        }
                        Kind::Punct(Punct::Plain) if &*t.text == b"..." && !variadic => {
                            if expect_name {
                                params.push(Rc::from(&b"__VA_ARGS__"[..]));
                            }
                            variadic = true;
                            expect_name = false;
                        }
                        Kind::Punct(Punct::Comma) if !expect_name && !variadic => {
                            expect_name = true;
                        }
                        _ => return,
                    }
                }
                first = self.directive_token();
            }
        }
        let mut body: Vec<Tok> = Vec::new();
        let mut next = first;
        while let Some(mut t) = next {
            next = self.directive_token();
            if function_like && t.kind == Kind::Name {
                t.param = params.iter().position(|p| *p == t.text);
            }
            body.push(t);
        }
        let mut tokens: Vec<Tok> = Vec::new();
        let mut i = 0;
        while i < body.len() {
            let t = body[i].clone();
            if t.is(Punct::Paste) {
                match tokens.last_mut() {
                    Some(last) if i + 1 < body.len() => last.paste_left = true,
                    _ => return,
                }
                i += 1;
                continue;
            }
            if function_like && t.is(Punct::Hash) {
                match body.get(i + 1) {
                    Some(arg) if arg.param.is_some() => {
                        let mut arg = arg.clone();
                        arg.stringify = true;
                        arg.white = t.white;
                        tokens.push(arg);
                        i += 2;
                        continue;
                    }
                    _ => return,
                }
            }
            tokens.push(t);
            i += 1;
        }
        if let Some(first) = tokens.first_mut() {
            first.white = false;
        }
        self.macros.insert(
            name.text.clone(),
            Rc::new(Macro {
                function_like,
                params,
                variadic,
                body: tokens,
                builtin: None,
            }),
        );
    }

    /// Resolves an `#include`: the file to read next, or `None` (with the
    /// run stopped when the target is missing).
    fn include(&mut self, at: Loc) -> Option<PendingInclude> {
        let operand = {
            let frame = self.frames.last()?;
            frame
                .lexer
                .peek_include_operand(&frame.source)
                .map(|(open, range)| (open, frame.source.text[range].to_vec()))
        };
        self.finish_directive_line();
        let (open, target) = operand?;
        let target = String::from_utf8_lossy(&target).into_owned();
        let angled = open == b'<';
        if target.is_empty() {
            return None;
        }
        if self.frames.len() >= MAX_INCLUDE_DEPTH || self.opened >= MAX_FILES_OPENED {
            self.events.push(Event::Include {
                at,
                target,
                angled,
                found: None,
            });
            if self.opened >= MAX_FILES_OPENED {
                self.stop(at);
            }
            return None;
        }
        let frame = self.frames.last()?;
        let mut candidates: Vec<(String, String)> = Vec::new();
        if target.starts_with('/') {
            candidates.push((target.clone(), target.clone()));
        } else {
            if !angled {
                let display = if self.options.stdin && self.frames.len() == 1 {
                    target.clone()
                } else {
                    format!(
                        "{}/{target}",
                        frame.display.rsplit_once('/').map_or(".", |p| p.0)
                    )
                };
                candidates.push((format!("{}/{target}", frame.dir), display));
            }
            for dir in &self.options.include_dirs {
                let joined = format!("{dir}/{target}");
                candidates.push((joined.clone(), joined));
            }
        }
        let found = candidates.into_iter().find_map(|(path, display)| {
            let normal = normalize(&path)?;
            (self.fs.kind(&normal).ok()? == FileKind::File).then_some((normal, display))
        });
        let bytes = found
            .as_ref()
            .and_then(|(path, _)| self.fs.read(path).ok().flatten());
        match (found, bytes) {
            (Some((path, display)), Some(bytes)) => {
                Some((at, target, angled, path, bytes, display))
            }
            _ => {
                self.events.push(Event::Include {
                    at,
                    target,
                    angled,
                    found: None,
                });
                self.stop(at);
                None
            }
        }
    }

    /// Evaluates the rest of an `#if` or `#elif` line.
    fn eval_condition(&mut self) -> bool {
        let mut values: Vec<Tok> = Vec::new();
        loop {
            match self.get_token() {
                Item::Tok(t) if t.kind == Kind::Name && &*t.text == b"defined" => {
                    self.prevent_expansion += 1;
                    let mut next = self.next_real();
                    let paren = next.as_ref().is_some_and(|t| t.is(Punct::OpenParen));
                    if paren {
                        next = self.next_real();
                    }
                    let defined = next
                        .as_ref()
                        .is_some_and(|t| t.kind == Kind::Name && self.macros.contains_key(&t.text));
                    if paren {
                        self.next_real();
                    }
                    self.prevent_expansion -= 1;
                    values.push(number_tok(i128::from(defined)));
                }
                Item::Tok(t) => values.push(t),
                Item::Pad(_) => {}
                Item::Eof | Item::ArgEnd => break,
            }
        }
        let mut parser = ExprParser {
            tokens: &values,
            pos: 0,
        };
        let value = parser.ternary();
        value.is_some_and(|v| v != 0) && parser.pos == values.len()
    }

    fn next_real(&mut self) -> Option<Tok> {
        loop {
            match self.get_token() {
                Item::Tok(t) => return Some(t),
                Item::Pad(_) => {}
                Item::Eof | Item::ArgEnd => return None,
            }
        }
    }
}

/// How GCC picks the token whose whitespace decides the spacing after a
/// run of padding: the first padding's source, unless it had no
/// whitespace and a padding without source follows.
fn pad_source(current: Option<bool>, pad: Option<bool>) -> Option<bool> {
    match current {
        None => pad,
        Some(false) if pad.is_none() => None,
        kept => kept,
    }
}

/// Drops padding at the end of an argument.
fn trim_padding(mut items: Vec<Item>) -> Vec<Item> {
    while matches!(items.last(), Some(Item::Pad(_))) {
        items.pop();
    }
    items
}

/// Turns the arguments' tokens into a string literal, as `#` does.
fn stringify(arg: &[Item], src: &Tok, name: &Tok) -> Tok {
    let mut text = vec![b'"'];
    // GCC's `source`: no token, or one that had whitespace before it or not.
    let mut source: Option<bool> = None;
    let mut backslashes = 0usize;
    for item in arg {
        match item {
            Item::Pad(pad) => source = pad_source(source, *pad),
            Item::Tok(t) => {
                if text.len() > 1 && source.unwrap_or(t.white) {
                    text.push(b' ');
                }
                source = None;
                if matches!(t.kind, Kind::Str | Kind::Char | Kind::Prefixed) {
                    for &b in t.text.iter() {
                        if b == b'"' || b == b'\\' {
                            text.push(b'\\');
                        }
                        text.push(b);
                    }
                } else {
                    text.extend_from_slice(&t.text);
                }
                backslashes = if t.kind == Kind::Other && t.text.first() == Some(&b'\\') {
                    backslashes + 1
                } else {
                    0
                };
            }
            Item::Eof | Item::ArgEnd => {}
        }
    }
    if backslashes % 2 == 1 {
        text.pop();
    }
    text.push(b'"');
    Tok {
        kind: Kind::Str,
        text: Rc::from(text),
        white: false,
        bol: false,
        no_expand: false,
        spell: src.spell,
        point: name.point,
        param: None,
        stringify: false,
        paste_left: false,
    }
}

/// Carries out `##`: each token marked `paste_left` is joined with the
/// next one, when the two make one token.
fn paste_all(items: Vec<Item>) -> Vec<Item> {
    if !items
        .iter()
        .any(|i| matches!(i, Item::Tok(t) if t.paste_left))
    {
        return items;
    }
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut iter = items.into_iter().peekable();
    while let Some(item) = iter.next() {
        let Item::Tok(mut lhs) = item else {
            out.push(item);
            continue;
        };
        while lhs.paste_left {
            // Padding without a source sits between the operands.
            while matches!(iter.peek(), Some(Item::Pad(None))) {
                iter.next();
            }
            let Some(Item::Tok(rhs)) = iter.next() else {
                lhs.paste_left = false;
                break;
            };
            let mut joined = lhs.text.to_vec();
            joined.extend_from_slice(&rhs.text);
            let source = Source::new(joined.clone());
            let mut lexer = Lexer::new();
            let first = lexer.next(&source, true);
            let single = lexer.next(&source, true).is_none();
            match first {
                Some(lexeme) if single && lexeme.span == (0..joined.len()) => {
                    lhs.kind = lexeme.kind;
                    lhs.text = Rc::from(joined);
                    lhs.paste_left = rhs.paste_left;
                    lhs.no_expand = false;
                }
                _ => {
                    lhs.paste_left = false;
                    out.push(Item::Tok(lhs));
                    lhs = rhs;
                }
            }
        }
        out.push(Item::Tok(lhs));
    }
    out
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn number_tok(value: i128) -> Tok {
    Tok {
        kind: Kind::Number,
        text: Rc::from(value.to_string().as_bytes()),
        white: false,
        bol: false,
        no_expand: false,
        spell: Loc {
            file: BUILTIN,
            line: 0,
        },
        point: Loc {
            file: BUILTIN,
            line: 0,
        },
        param: None,
        stringify: false,
        paste_left: false,
    }
}

/// Lexically normalizes an absolute path: `.` and empty components go,
/// `..` removes the component before it and stops at the root. `None` for
/// a relative path.
pub fn normalize(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// `#if` expressions: integers, `defined`, the C operators.
struct ExprParser<'t> {
    tokens: &'t [Tok],
    pos: usize,
}

impl ExprParser<'_> {
    fn peek(&self) -> Option<&[u8]> {
        self.tokens.get(self.pos).map(|t| &*t.text)
    }

    fn eat(&mut self, op: &[u8]) -> bool {
        if self.peek() == Some(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn ternary(&mut self) -> Option<i128> {
        let cond = self.binary(0)?;
        if self.eat(b"?") {
            let a = self.ternary()?;
            if !self.eat(b":") {
                return None;
            }
            let b = self.ternary()?;
            return Some(if cond != 0 { a } else { b });
        }
        Some(cond)
    }

    fn binary(&mut self, min: u8) -> Option<i128> {
        const OPS: &[(&[u8], u8)] = &[
            (b"||", 1),
            (b"&&", 2),
            (b"|", 3),
            (b"^", 4),
            (b"&", 5),
            (b"==", 6),
            (b"!=", 6),
            (b"<", 7),
            (b">", 7),
            (b"<=", 7),
            (b">=", 7),
            (b"<<", 8),
            (b">>", 8),
            (b"+", 9),
            (b"-", 9),
            (b"*", 10),
            (b"/", 10),
            (b"%", 10),
        ];
        let mut lhs = self.unary()?;
        while let Some(op) = self.peek() {
            let Some(&(op, prec)) = OPS.iter().find(|(o, _)| *o == op) else {
                break;
            };
            // Operators of equal precedence group to the left.
            if prec <= min {
                break;
            }
            self.pos += 1;
            let rhs = self.binary(prec)?;
            lhs = match op {
                b"||" => i128::from(lhs != 0 || rhs != 0),
                b"&&" => i128::from(lhs != 0 && rhs != 0),
                b"|" => lhs | rhs,
                b"^" => lhs ^ rhs,
                b"&" => lhs & rhs,
                b"==" => i128::from(lhs == rhs),
                b"!=" => i128::from(lhs != rhs),
                b"<" => i128::from(lhs < rhs),
                b">" => i128::from(lhs > rhs),
                b"<=" => i128::from(lhs <= rhs),
                b">=" => i128::from(lhs >= rhs),
                b"<<" => lhs.checked_shl(u32::try_from(rhs).ok()?).unwrap_or(0),
                b">>" => lhs.checked_shr(u32::try_from(rhs).ok()?).unwrap_or(0),
                b"+" => lhs.wrapping_add(rhs),
                b"-" => lhs.wrapping_sub(rhs),
                b"*" => lhs.wrapping_mul(rhs),
                // GCC reports a division by zero and goes on with the left
                // operand.
                b"/" if rhs == 0 => lhs,
                b"/" => lhs.wrapping_div(rhs),
                _ if rhs == 0 => lhs,
                _ => lhs.wrapping_rem(rhs),
            };
        }
        Some(lhs)
    }

    fn unary(&mut self) -> Option<i128> {
        if self.eat(b"!") {
            return Some(i128::from(self.unary()? == 0));
        }
        if self.eat(b"-") {
            return Some(self.unary()?.wrapping_neg());
        }
        if self.eat(b"+") {
            return self.unary();
        }
        if self.eat(b"~") {
            return Some(!self.unary()?);
        }
        if self.eat(b"(") {
            let value = self.ternary()?;
            return self.eat(b")").then_some(value);
        }
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        match tok.kind {
            Kind::Number => parse_int(&tok.text),
            Kind::Char => {
                let inner = tok.text.get(1..tok.text.len() - 1)?;
                Some(i128::from(*inner.last()?))
            }
            Kind::Name => Some(i128::from(&*tok.text == b"true")),
            _ => None,
        }
    }
}

fn parse_int(text: &[u8]) -> Option<i128> {
    let digits: Vec<u8> = text
        .iter()
        .copied()
        .filter(|&b| b != b'\'')
        .collect::<Vec<u8>>();
    let mut end = digits.len();
    while end > 0 && matches!(digits[end - 1], b'u' | b'U' | b'l' | b'L') {
        end -= 1;
    }
    let body = std::str::from_utf8(&digits[..end]).ok()?;
    let (radix, rest) = if let Some(hex) = body.strip_prefix("0x").or(body.strip_prefix("0X")) {
        (16, hex)
    } else if let Some(bin) = body.strip_prefix("0b").or(body.strip_prefix("0B")) {
        (2, bin)
    } else if body.len() > 1 && body.starts_with('0') {
        (8, &body[1..])
    } else {
        (10, body)
    };
    i128::from_str_radix(rest, radix).ok()
}

/// Writes tokens the way GCC's `scan_translation_unit` prints them.
struct Printer {
    layout: Layout,
    lines: Vec<Line>,
    current: Option<Line>,
    /// The token printed last on the line (kind and text).
    prev: Option<(Kind, Rc<[u8]>)>,
    /// GCC's `print.source`: no token, or whether the token had whitespace
    /// before it.
    source: Option<bool>,
    avoid_paste: bool,
    /// The physical line the current output line follows.
    src_line: u32,
}

impl Printer {
    fn new(layout: Layout) -> Self {
        Printer {
            layout,
            lines: Vec::new(),
            current: None,
            prev: None,
            source: None,
            avoid_paste: false,
            src_line: 0,
        }
    }

    fn flush(&mut self) {
        if let Some(line) = self.current.take() {
            if !line.text.is_empty() {
                self.lines.push(line);
            }
        }
    }

    fn start(&mut self, line: u32) {
        self.flush();
        self.current = Some(Line {
            text: Vec::new(),
            indented: false,
            origin: Loc { file: 0, line: 0 },
            start: Loc { file: 0, line: 0 },
            macros: Vec::new(),
        });
        self.prev = None;
        self.source = None;
        self.src_line = line;
    }

    /// The lexer started a logical line with `tok`.
    fn line_change(&mut self, tok: &Tok) {
        self.start(tok.spell.line);
    }

    fn note_macro(&mut self, name: String) {
        if let Some(line) = self.current.as_mut() {
            if !line.macros.contains(&name) {
                line.macros.push(name);
            }
        }
    }

    fn padding(&mut self, source: Option<bool>) {
        self.avoid_paste = true;
        self.source = pad_source(self.source, source);
    }

    fn token(&mut self, tok: &Tok) -> Option<Event> {
        let mut event = None;
        let line = tok.point.line;
        let physical = self.layout == Layout::Physical;
        let space = if self.avoid_paste {
            if physical && line != self.src_line && self.current.is_some() {
                event = Some(self.break_line(tok));
                true
            } else {
                self.source.unwrap_or(tok.white)
                    || self.prev.as_ref().is_some_and(|(kind, text)| {
                        lex::avoid_paste(*kind, text, tok.kind, &tok.text)
                    })
                    || (self.prev.is_none() && tok.is(Punct::Hash))
            }
        } else if tok.white {
            if physical && line != self.src_line && self.current.is_some() {
                event = Some(self.break_line(tok));
            }
            true
        } else {
            false
        };
        self.avoid_paste = false;
        self.source = None;
        if self.current.is_none() {
            self.start(line);
        }
        let current = self.current.as_mut().unwrap();
        if current.text.is_empty() {
            current.indented |= space;
            current.origin = if tok.spell.file == BUILTIN {
                tok.point
            } else {
                tok.spell
            };
            current.start = tok.point;
        } else if space {
            current.text.push(b' ');
        }
        current.text.extend_from_slice(&tok.text);
        self.prev = Some((tok.kind, tok.text.clone()));
        event
    }

    fn break_line(&mut self, tok: &Tok) -> Event {
        let after = self.src_line;
        self.start(tok.point.line);
        Event::Break {
            at: tok.point,
            after,
        }
    }

    fn finish(mut self) -> Vec<Line> {
        self.flush();
        self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn run(tree: &TempTree, path: &str, layout: Layout) -> Output {
        let fs = RootFs::new(tree.root()).unwrap();
        let options = Options {
            layout,
            include_dirs: vec!["/inc".into()],
            defines: Vec::new(),
            stdin: layout == Layout::Physical,
        };
        preprocess(&fs, path, &options).unwrap()
    }

    fn text(out: &Output) -> Vec<String> {
        out.lines
            .iter()
            .map(|l| String::from_utf8_lossy(&l.text).into_owned())
            .collect()
    }

    fn both(input: &str) -> (Vec<String>, Vec<String>) {
        let tree = TempTree::new();
        tree.file("/f", input);
        (
            text(&run(&tree, "/f", Layout::Logical)),
            text(&run(&tree, "/f", Layout::Physical)),
        )
    }

    #[test]
    fn division_by_zero_in_if_gives_the_left_side_as_gcc_does() {
        // GCC reports `division by zero in #if` and goes on with the left
        // operand, for `/` and `%` alike; a skipped operand is not judged.
        let (i3, _) = both(
            "#if 1 / 0\nwm.a: 1\n#endif\n#if 1 % 0\nwm.b: 1\n#endif\n#if 0 / 0\nwm.c: 1\n#endif\n#if (1 / 0) || 0\nwm.d: 1\n#endif\n#if 0 && (1 / 0)\nwm.e: 1\n#endif\n#if 7 / 2 == 3 && 7 % 2 == 1\nwm.f: 1\n#endif\n",
        );
        assert_eq!(i3, ["wm.a: 1", "wm.b: 1", "wm.d: 1", "wm.f: 1"]);
    }

    #[test]
    fn spacing_follows_gcc() {
        let (i3, _) = both(
            "#define F(a,b) a-b\nx: F(1,2) F( x , y )\nwm.s: a  b\t\tc\nwm.v: a/**/b\n#define C #123456\n#define Q(x) #x\n#define QQ(x) Q(x)\nwm.a: <C> QQ(C) Q(C)\n",
        );
        assert_eq!(
            i3,
            [
                "x: 1 -2 x-y",
                "wm.s: a b c",
                "wm.v: a b",
                "wm.a: <#123456> \"#123456\" \"C\""
            ]
        );
        let (i3, _) = both(
            "#define P +\n#define M -\n#define D .\nwm.a: P+ M- M> D5 1P x\n#define N 1\nwm.b: N.N N+N a.N\n",
        );
        assert_eq!(i3, ["wm.a: + + - - - > D5 1P x", "wm.b: 1 . 1 1 +1 a. 1"]);
    }

    #[test]
    fn predefined_names_and_keys() {
        let (i3, sway) = both(
            "wm.p: /usr/lib/linux/unix-term i386 x86_64 __linux__ __GNUC__\n#define bar 1\nwm.bar.font: x\n#undef bar\nwm.bar.size: y\n",
        );
        assert_eq!(
            i3,
            [
                "wm.p: /usr/lib/1/1 -term i386 x86_64 1 15",
                "wm. 1 .font: x",
                "wm.bar.size: y"
            ]
        );
        assert_eq!(i3, sway);
    }

    #[test]
    fn layouts_differ_after_splices_and_spanning_comments() {
        let (i3, sway) = both(
            "wm.a: x \\\n  y z\nwm.c: x /* a\nb */ y\n#define F(a,b) a-b\nwm.m: F(1,\n2) rest more\nwm.n: x\\\ny\n",
        );
        assert_eq!(
            i3,
            [
                "wm.a: x y z",
                "wm.c: x y",
                "wm.m: 1 -2 rest more",
                "wm.n: xy"
            ]
        );
        assert_eq!(
            sway,
            [
                "wm.a: x",
                "y z",
                "wm.c: x",
                "y",
                "wm.m: 1 -2",
                "rest more",
                "wm.n: xy"
            ]
        );
    }

    #[test]
    fn directives_errors_and_includes() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/x",
            "wm.a: 1\n# my settings\n#error stop\n#include \"d/y\"\n#include <z>\nwm.b: 2\n#include \"~/gone\"\nwm.c: 3\n",
        );
        tree.file("/home/user/d/y", "wm.y: from-y\n");
        tree.file("/inc/z", "wm.z: from-z\n");
        let out = run(&tree, "/home/user/x", Layout::Logical);
        assert_eq!(
            text(&out),
            ["wm.a: 1", "wm.y: from-y", "wm.z: from-z", "wm.b: 2"]
        );
        assert_eq!(out.fatal, Some(Loc { file: 0, line: 7 }));
        assert_eq!(out.files[1].path, "/home/user/d/y");
        assert_eq!(out.lines[1].origin, Loc { file: 1, line: 1 });
        assert!(
            out.events
                .contains(&Event::NotADirective(Loc { file: 0, line: 2 }))
        );
        assert!(matches!(
            out.events.last(),
            Some(Event::Include { target, found: None, .. }) if target == "~/gone"
        ));
    }

    #[test]
    fn conditionals_and_stringify() {
        let (i3, sway) = both(
            "#if 0\nwm.hidden: 1\n#else\nwm.shown: 1\n#endif\n#ifdef COLOR\nwm.color: 1\n#endif\n#if defined(unix) && 2 > 1\nwm.if: yes\n#endif\n#define Q(x) #x\nwm.q: Q(a\\b) Q(\"a\\b\") Q(  a   b  )\n",
        );
        assert_eq!(
            i3,
            [
                "wm.shown: 1",
                "wm.if: yes",
                "wm.q: \"a\\b\" \"\\\"a\\\\b\\\"\" \"a b\""
            ]
        );
        assert_eq!(i3, sway);
    }

    #[test]
    fn calls_without_arguments_and_painted_names() {
        let (i3, _) = both(
            "#define F(a) [a]\nwm.x: F + 1\nwm.y: F\n(2)\n#define f(x) x g\n#define g f\nwm.r: f(1)(2)\n#define G(a,b) a b\nwm.g: G(1) after\n",
        );
        // `g` is still a macro on the last line, so the key changes too.
        assert_eq!(
            i3,
            ["wm.x: F + 1", "wm.y: [2]", "wm.r: 1 f(2)", "wm.f: G after"]
        );
    }

    #[test]
    fn origins_follow_macros() {
        let tree = TempTree::new();
        tree.file("/f", "#define K wm.k\n\nK: 1\nunix: x\n");
        let out = run(&tree, "/f", Layout::Logical);
        assert_eq!(text(&out), ["wm.k: 1", "1: x"]);
        assert_eq!(out.lines[0].origin.line, 1);
        assert_eq!(out.lines[0].macros, ["K"]);
        assert_eq!(out.lines[1].origin.line, 4);
    }

    #[test]
    fn normalize_clamps_at_the_root() {
        assert_eq!(normalize("/a/./b/../c//").as_deref(), Some("/a/c"));
        assert_eq!(normalize("/../x").as_deref(), Some("/x"));
        assert_eq!(normalize("x"), None);
    }
}
