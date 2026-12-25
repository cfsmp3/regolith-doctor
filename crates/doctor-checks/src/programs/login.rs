//! SES-005: login scripts that abort the session.
//!
//! Each login file is parsed by the shell that reads it in that session
//! (Ubuntu with GDM):
//!
//! - the X11 session's display manager script is bash, and it reads
//!   `~/.profile`, `~/.xprofile` and `~/.xsessionrc`;
//! - the Wayland session comes up through the login shell: bash reads the
//!   first existing one of `~/.bash_profile`, `~/.bash_login` and
//!   `~/.profile`, dash (`/bin/sh`) reads `~/.profile`, and zsh, when it is
//!   listed in `/etc/shells`, reads `~/.zshenv`, `~/.zprofile` and
//!   `~/.zlogin`;
//! - on the Fedora family the X11 session also reads a zsh user's zsh
//!   files, because its Xsession runs the session through the login shell.
//!
//! The file sets are the console model's ([`crate::start::console`]).
//!
//! On top of the parse, a static scan looks for a top-level `exit`, an
//! `exec` naming a program and `set -e`. A dash syntax error stops the
//! Wayland session, and so do `exit` and `exec` everywhere: errors. A bash
//! or zsh syntax error only skips the rest of the file, and `set -e` ends
//! the login only once some later command fails: warnings. zsh ignores
//! `set -e` while it reads its startup files, so a zsh file draws no
//! `set -e` finding.
//!
//! An `exec` behind a guard the scan can decide (see [`Guard`]) is dropped
//! for a session where the guard is false in every display-manager login,
//! unless the `sddm` package is installed.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::session::{Inputs, SessionType};
use doctor_core::spawn::{self, Output, Program, RunError};
use doctor_core::{Context, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::LoginScripts;
use crate::start::console;

/// How a file is parsed: the shell and the file, as [`spawn::parse_shell`]
/// takes them.
type ParseShell<'a> = dyn Fn(Program, &str) -> Result<Output, RunError> + 'a;

pub(super) fn scripts(cx: &Context) -> Result<Vec<Proposal>, RunError> {
    scripts_with(cx, &spawn::parse_shell)
}

/// SES-005's proposals, parsing each file through `parse_shell`.
fn scripts_with(cx: &Context, parse_shell: &ParseShell<'_>) -> Result<Vec<Proposal>, RunError> {
    let Ok(inputs) = Inputs::read(cx) else {
        return Ok(Vec::new());
    };
    let trusted = console::guards_trusted(&inputs);
    let mut findings = Vec::new();
    for spec in inputs.sessions() {
        for (path, shell) in console::session_files(&inputs, spec.kind) {
            findings.extend(judge(
                &inputs,
                spec.session,
                spec.kind,
                &path,
                shell,
                trusted,
                parse_shell,
            )?);
        }
    }
    Ok(findings.into_iter().map(Proposal::manual).collect())
}

/// The findings for one file of one session. With `trusted`, an `exec`
/// whose guard is false in this session's display-manager login is passed
/// over.
fn judge(
    inputs: &Inputs,
    session: Session,
    kind: SessionType,
    path: &str,
    shell: Program,
    trusted: bool,
    parse_shell: &ParseShell<'_>,
) -> Result<Vec<Finding>, RunError> {
    if inputs.fs.kind(path).ok() != Some(FileKind::File) {
        return Ok(Vec::new());
    }
    let Some(bytes) = inputs.fs.read(path).ok().flatten() else {
        return Ok(Vec::new());
    };
    let shell_name = match shell {
        Program::Dash => "dash",
        Program::Zsh => "zsh",
        _ => "bash",
    };
    let where_ = match kind {
        SessionType::X11 => "the X11 session",
        SessionType::Wayland => "the Wayland session",
    };
    let mut findings = Vec::new();
    let output = match parse_shell(shell, path) {
        Ok(output) => output,
        // Without the shell that would read it, the file draws nothing.
        Err(RunError::Spawn { .. }) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let error = if shell == Program::Zsh {
        zsh_syntax_error(&stderr, path)
    } else {
        syntax_error(&stderr, path)
    };
    if let Some(error) = error {
        let line = error.line.min(last_line(&bytes));
        let (severity, effect) = if shell == Program::Dash {
            (Severity::Error, "no session comes up")
        } else {
            (Severity::Warning, "the rest of the file never runs")
        };
        let fix = if shell == Program::Zsh {
            "Correct the line the shell names; `zsh -n` on the file shows when it parses."
        } else {
            "Correct the line the shell names; `bash -n` or `dash -n` on the file shows when it parses."
        };
        findings.push(
            Finding::new(
                LoginScripts::ID,
                severity,
                format!("{path} does not parse with {shell_name}, which reads it in {where_}: {}; {effect}", error.text),
            )
            .with_sessions(&[session])
            .with_evidence(Evidence::file(path).at_line(line))
            .with_fix(FixClass::ReportOnly, fix),
        );
    }
    let mut seen = BTreeSet::new();
    for hit in scan(&String::from_utf8_lossy(&bytes)) {
        if hit.problem == Problem::Errexit && shell == Program::Zsh {
            // zsh does not honour errexit while it reads startup files.
            continue;
        }
        let guard = hit
            .guard
            .filter(|_| trusted && hit.problem == Problem::Exec);
        if guard.is_some_and(|guard| guard.fails_in(kind)) {
            // The display-manager login never runs this `exec`.
            continue;
        }
        if !seen.insert(hit.problem) {
            continue;
        }
        let (severity, text, fix) = match hit.problem {
            Problem::Exit => (
                Severity::Error,
                format!("{path} runs `exit` at its top level, which ends the login of {where_}"),
                "Remove the `exit`, or use `return` to stop reading the file.",
            ),
            Problem::Exec => (
                Severity::Error,
                format!(
                    "{path} runs `exec` with a program at its top level, which replaces {where_} with that program"
                ),
                "Remove the `exec`, or start the program without it.",
            ),
            Problem::Errexit => (
                Severity::Warning,
                format!(
                    "{path} turns on `set -e` at its top level: any later command that fails ends the login of {where_}"
                ),
                "Remove `set -e`, or turn it off again with `set +e` before the file ends.",
            ),
        };
        let mut finding = Finding::new(LoginScripts::ID, severity, text)
            .with_sessions(&[session])
            .with_evidence(Evidence::file(path).at_line(hit.line))
            .with_fix(FixClass::ReportOnly, fix);
        // A decided guard on its own `if` line is named after the `exec`.
        if let Some(condition) = hit
            .condition
            .filter(|&line| guard.is_some() && line != hit.line)
        {
            finding = finding.with_evidence(Evidence::file(path).at_line(condition));
        }
        findings.push(finding);
    }
    Ok(findings)
}

/// The number of the file's last line.
fn last_line(bytes: &[u8]) -> u32 {
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    let unterminated = usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
    u32::try_from(newlines + unterminated)
        .unwrap_or(u32::MAX)
        .max(1)
}

/// A syntax error a shell printed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyntaxError {
    line: u32,
    text: String,
}

/// The first syntax error in a shell's standard error: dash's
/// `<path>: <N>: Syntax error: <text>` or bash's
/// `<path>: line <N>: syntax error …`. An unreadable file is no syntax
/// error.
fn syntax_error(stderr: &str, path: &str) -> Option<SyntaxError> {
    let prefix = format!("{path}: ");
    stderr.lines().find_map(|line| {
        let rest = line.strip_prefix(&prefix)?;
        let rest = rest.strip_prefix("line ").unwrap_or(rest);
        let (number, text) = rest.split_once(": ")?;
        let number: u32 = number.parse().ok()?;
        text.to_ascii_lowercase()
            .starts_with("syntax error")
            .then(|| SyntaxError {
                line: number.max(1),
                text: text.to_owned(),
            })
    })
}

/// The first syntax error in zsh's standard error: `<path>:<N>: <text>`,
/// such as `parse error near ...` or `unmatched "`.
fn zsh_syntax_error(stderr: &str, path: &str) -> Option<SyntaxError> {
    let prefix = format!("{path}:");
    stderr.lines().find_map(|line| {
        let rest = line.strip_prefix(&prefix)?;
        let (number, text) = rest.split_once(": ")?;
        let number: u32 = number.parse().ok()?;
        Some(SyntaxError {
            line: number.max(1),
            text: text.to_owned(),
        })
    })
}

/// Whether a shell file assigns `name` anywhere: a word `name=…` or
/// `name+=…` where a command starts or among the arguments of `export`,
/// `typeset` and their kin, whether at the top level or in a block.
pub(crate) fn assigns(text: &str, name: &str) -> bool {
    let assignment = |word: &str, name: &str| {
        word.strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('=') || rest.starts_with("+="))
    };
    let any_assignment = |word: &str| {
        word.split_once('=').is_some_and(|(key, _)| {
            let key = key.strip_suffix('+').unwrap_or(key);
            !key.is_empty()
                && !key.starts_with(|c: char| c.is_ascii_digit())
                && key.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
    };
    let mut at_start = true;
    let mut declaring = false;
    for (token, _) in tokens(text) {
        let Token::Word(word) = token else {
            // A redirection target leaves the command where it was.
            if !matches!(token, Token::Target) {
                at_start = true;
                declaring = false;
            }
            continue;
        };
        if (at_start || declaring) && assignment(&word, name) {
            return true;
        }
        if at_start && !any_assignment(&word) {
            declaring = matches!(
                word.as_str(),
                "export" | "typeset" | "declare" | "readonly" | "local" | "integer"
            );
            at_start = matches!(
                word.as_str(),
                "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "time"
            );
        }
    }
    false
}

/// A problem the static scan finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Problem {
    Exit,
    Exec,
    Errexit,
}

/// A problem and the line its command stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hit {
    problem: Problem,
    line: u32,
    /// The command's guard, when the scan can decide it.
    guard: Option<Guard>,
    /// The line of the innermost `if` whose condition is part of the guard.
    condition: Option<u32>,
}

/// A token of the shell's grammar, as far as the scan needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A word, quotes and substitutions kept as written.
    Word(String),
    /// A word that is the target of a redirection.
    Target,
    /// `&`, `|` or `|&`: a command follows.
    Separator,
    /// `;`: a command follows.
    Semi,
    /// `&&`: a command follows when the one before succeeded.
    And,
    /// `||`: a command follows when the one before failed.
    Or,
    /// A newline: a command follows.
    Newline,
    /// `;;`, `;&` or `;;&`, which end a `case` item.
    CaseEnd,
    /// `(`.
    Open,
    /// `)`.
    Close,
}

/// The tokens of a shell file with their lines; comments, here-document
/// bodies and the inside of quotes and substitutions are not tokens.
fn tokens(text: &str) -> Vec<(Token, u32)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut line = 1u32;
    let mut word = String::new();
    let mut word_line = 1u32;
    let mut target = false;
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut pending_heredoc: Option<bool> = None;
    let mut at = 0;

    macro_rules! end_word {
        () => {
            if !word.is_empty() {
                let w = std::mem::take(&mut word);
                let is_target = std::mem::take(&mut target);
                if let Some(strip) = pending_heredoc.take() {
                    heredocs.push((w.replace(['\'', '"', '\\'], ""), strip));
                    out.push((Token::Target, word_line));
                } else if is_target {
                    out.push((Token::Target, word_line));
                } else {
                    out.push((Token::Word(w), word_line));
                }
            }
        };
    }

    while at < chars.len() {
        let c = chars[at];
        if word.is_empty() {
            word_line = line;
        }
        match c {
            '\n' => {
                end_word!();
                out.push((Token::Newline, line));
                line += 1;
                at += 1;
                // Here-document bodies follow the line that opened them.
                for (delimiter, strip) in std::mem::take(&mut heredocs) {
                    while at < chars.len() {
                        let end = chars[at..]
                            .iter()
                            .position(|&c| c == '\n')
                            .map_or(chars.len(), |p| at + p);
                        let body: String = chars[at..end].iter().collect();
                        at = (end + 1).min(chars.len());
                        line += 1;
                        let body = if strip {
                            body.trim_start_matches('\t')
                        } else {
                            &body
                        };
                        if body == delimiter {
                            break;
                        }
                    }
                }
            }
            ' ' | '\t' | '\r' => {
                end_word!();
                at += 1;
            }
            '#' if word.is_empty() => {
                while at < chars.len() && chars[at] != '\n' {
                    at += 1;
                }
            }
            '\\' => {
                if chars.get(at + 1) == Some(&'\n') {
                    line += 1;
                    at += 2;
                } else {
                    word.push(c);
                    word.extend(chars.get(at + 1));
                    at += 2;
                }
            }
            '\'' => {
                let end = chars[at + 1..]
                    .iter()
                    .position(|&c| c == '\'')
                    .map_or(chars.len(), |p| at + 1 + p);
                line += count_newlines(&chars[at..end.min(chars.len())]);
                word.extend(&chars[at..(end + 1).min(chars.len())]);
                at = end + 1;
            }
            '"' | '`' => {
                let end = skip_quoted(&chars, at + 1, c);
                line += count_newlines(&chars[at..end.min(chars.len())]);
                word.extend(&chars[at..end.min(chars.len())]);
                at = end;
            }
            '$' if matches!(chars.get(at + 1), Some('(') | Some('{')) => {
                let (open, close) = if chars[at + 1] == '(' {
                    ('(', ')')
                } else {
                    ('{', '}')
                };
                let end = skip_balanced(&chars, at + 2, open, close);
                line += count_newlines(&chars[at..end.min(chars.len())]);
                word.extend(&chars[at..end.min(chars.len())]);
                at = end;
            }
            ';' | '&' | '|' => {
                end_word!();
                let rest: String = chars[at..chars.len().min(at + 3)].iter().collect();
                if rest.starts_with("&>") {
                    // bash's `&>file` and `&>>file` redirect both outputs.
                    at += if rest.starts_with("&>>") { 3 } else { 2 };
                    target = true;
                    continue;
                }
                let (token, len) = if rest.starts_with(";;&") {
                    (Token::CaseEnd, 3)
                } else if rest.starts_with(";;") || rest.starts_with(";&") {
                    (Token::CaseEnd, 2)
                } else if rest.starts_with("&&") {
                    (Token::And, 2)
                } else if rest.starts_with("||") {
                    (Token::Or, 2)
                } else if rest.starts_with("|&") {
                    (Token::Separator, 2)
                } else if c == ';' {
                    (Token::Semi, 1)
                } else {
                    (Token::Separator, 1)
                };
                at += len;
                out.push((token, line));
            }
            '(' => {
                end_word!();
                out.push((Token::Open, line));
                at += 1;
            }
            ')' => {
                end_word!();
                out.push((Token::Close, line));
                at += 1;
            }
            '<' | '>' => {
                // A word of digits right before is the descriptor number.
                if word.chars().all(|c| c.is_ascii_digit()) {
                    word.clear();
                } else {
                    end_word!();
                }
                let rest: String = chars[at..chars.len().min(at + 3)].iter().collect();
                if rest.starts_with("<<<") {
                    at += 3;
                    target = true;
                } else if rest.starts_with("<<-") {
                    at += 3;
                    pending_heredoc = Some(true);
                } else if rest.starts_with("<<") {
                    at += 2;
                    pending_heredoc = Some(false);
                } else {
                    at += 1;
                    if matches!(chars.get(at), Some('>') | Some('&') | Some('|'))
                        || (c == '<' && chars.get(at) == Some(&'>'))
                    {
                        at += 1;
                    }
                    target = true;
                }
            }
            _ => {
                word.push(c);
                at += 1;
            }
        }
    }
    end_word!();
    out
}

fn count_newlines(chars: &[char]) -> u32 {
    chars.iter().filter(|&&c| c == '\n').count() as u32
}

/// The index after the closing `quote` of a `"…"` or `` `…` `` string
/// whose body starts at `at`.
fn skip_quoted(chars: &[char], mut at: usize, quote: char) -> usize {
    while at < chars.len() {
        match chars[at] {
            '\\' => at += 2,
            '$' if quote == '"' && chars.get(at + 1) == Some(&'(') => {
                at = skip_balanced(chars, at + 2, '(', ')');
            }
            c if c == quote => return at + 1,
            _ => at += 1,
        }
    }
    chars.len()
}

/// The index after the `close` that balances an `open` already read, the
/// body starting at `at`; quotes inside are skipped.
fn skip_balanced(chars: &[char], mut at: usize, open: char, close: char) -> usize {
    let mut depth = 1;
    while at < chars.len() {
        match chars[at] {
            '\\' => at += 2,
            '\'' => {
                at = chars[at + 1..]
                    .iter()
                    .position(|&c| c == '\'')
                    .map_or(chars.len(), |p| at + 2 + p);
            }
            '"' | '`' => at = skip_quoted(chars, at + 1, chars[at]),
            c if c == open => {
                depth += 1;
                at += 1;
            }
            c if c == close => {
                depth -= 1;
                at += 1;
                if depth == 0 {
                    return at;
                }
            }
            _ => at += 1,
        }
    }
    chars.len()
}

/// What an open construct is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    /// `( … )`.
    Subshell,
    /// A function's `{ … }` or `( … )` body.
    Function,
    /// A `{ … }` group, which stays at the top level.
    Group,
    /// `case … esac`; `true` while a pattern is being read.
    Case(bool),
    /// A parenthesised word list, such as an array's `(a b)`.
    List,
    /// `if … fi`: where the current condition starts (`usize::MAX` once an
    /// `elif` or `else` began), the guard its `then` body runs under when
    /// the condition is decidable, and the line of the `if`.
    If {
        condition: usize,
        body: Option<Guard>,
        line: u32,
    },
}

/// The top-level `exit`, `exec <program>` and `set -e` commands of a
/// shell file, in order.
fn scan(text: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    walk(text, |word, rest, line, decided| {
        if let Some(problem) = problem(word, rest) {
            hits.push(Hit {
                problem,
                line,
                guard: decided.map(|(guard, _)| guard),
                condition: decided.and_then(|(_, condition)| condition),
            });
        }
    });
    hits
}

/// A top-level command's literal words and source line, with its guard
/// when the scan can decide it and the line of the innermost `if` whose
/// condition is part of that guard.
pub(crate) struct Command<'a> {
    pub words: Vec<&'a str>,
    pub line: u32,
    pub guard: Option<Guard>,
    pub condition: Option<u32>,
}

pub(crate) fn commands(text: &str, mut visit: impl FnMut(Command<'_>)) {
    walk(text, |word, rest, line, decided| {
        if !matches!(rest, [(Token::Open, _), (Token::Close, _), ..]) {
            let mut words = vec![word];
            words.extend(
                rest.iter()
                    .map_while(|(token, _)| match token {
                        Token::Word(word) => Some(Some(word.as_str())),
                        Token::Target => Some(None),
                        _ => None,
                    })
                    .flatten(),
            );
            visit(Command {
                words,
                line,
                guard: decided.map(|(guard, _)| guard),
                condition: decided.and_then(|(_, condition)| condition),
            });
        }
    });
}

/// A guard the scan decided, with the line of the innermost `if` whose
/// condition is part of it.
type Decided = Option<(Guard, Option<u32>)>;

fn walk(text: &str, mut visit: impl FnMut(&str, &[(Token, u32)], u32, Decided)) {
    let tokens = tokens(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut command_start = true;
    // A function header was read; its body comes next.
    let mut function_next = false;
    let mut at = 0;
    while at < tokens.len() {
        let (token, line) = &tokens[at];
        let nested = stack
            .iter()
            .any(|f| matches!(f, Frame::Subshell | Frame::Function));
        match token {
            Token::Separator | Token::Semi | Token::And | Token::Or | Token::Newline => {
                command_start = true;
            }
            Token::CaseEnd => {
                if let Some(Frame::Case(pattern)) = stack.last_mut() {
                    // The next word is a pattern.
                    *pattern = true;
                }
                command_start = false;
            }
            Token::Open => {
                if matches!(stack.last(), Some(Frame::Case(true))) {
                    // A pattern's optional opening parenthesis.
                } else if command_start {
                    // A command starts right after the `(`, though inside a
                    // subshell or a function body, so never at the top level.
                    stack.push(if std::mem::take(&mut function_next) {
                        Frame::Function
                    } else {
                        Frame::Subshell
                    });
                } else if matches!(tokens.get(at + 1), Some((Token::Close, _))) {
                    // `name ()`: a function header.
                    function_next = true;
                    command_start = true;
                    at += 1;
                } else {
                    stack.push(Frame::List);
                }
            }
            Token::Close => {
                command_start = false;
                match stack.last_mut() {
                    Some(Frame::Case(pattern)) => {
                        // The item's first command follows the pattern.
                        command_start = std::mem::take(pattern);
                    }
                    Some(Frame::Subshell | Frame::Function | Frame::List) => {
                        stack.pop();
                    }
                    _ => {}
                }
            }
            Token::Word(_) if stack.last() == Some(&Frame::List) => {}
            Token::Target => command_start = false,
            Token::Word(word) => {
                if let Some(Frame::Case(true)) = stack.last() {
                    if word == "esac" {
                        stack.pop();
                        command_start = false;
                    }
                    at += 1;
                    continue;
                }
                if !command_start {
                    if word == "in" {
                        if let Some(Frame::Case(pattern)) = stack.last_mut() {
                            *pattern = true;
                        }
                    }
                    at += 1;
                    continue;
                }
                match word.as_str() {
                    // Reserved words that take a command next.
                    "if" => stack.push(Frame::If {
                        condition: at + 1,
                        body: None,
                        line: *line,
                    }),
                    "elif" | "else" => {
                        if let Some(Frame::If {
                            condition, body, ..
                        }) = stack.last_mut()
                        {
                            *condition = usize::MAX;
                            *body = None;
                        }
                    }
                    "then" => {
                        if let Some(Frame::If {
                            condition, body, ..
                        }) = stack.last_mut()
                        {
                            *body = tokens.get(*condition..at).and_then(predicate);
                        }
                    }
                    "fi" => {
                        if matches!(stack.last(), Some(Frame::If { .. })) {
                            stack.pop();
                        }
                        command_start = false;
                    }
                    "while" | "until" | "do" | "!" => {}
                    "done" => command_start = false,
                    "{" => {
                        stack.push(if std::mem::take(&mut function_next) {
                            Frame::Function
                        } else {
                            Frame::Group
                        });
                        command_start = true;
                    }
                    "}" => {
                        if matches!(stack.last(), Some(Frame::Group | Frame::Function)) {
                            stack.pop();
                        }
                        command_start = false;
                    }
                    "case" => {
                        stack.push(Frame::Case(false));
                        command_start = false;
                    }
                    "esac" => {
                        if matches!(stack.last(), Some(Frame::Case(_))) {
                            stack.pop();
                        }
                        command_start = false;
                    }
                    "function" => {
                        function_next = true;
                        // The name, and `()` when written.
                        at += 1;
                        if matches!(tokens.get(at + 1), Some((Token::Open, _)))
                            && matches!(tokens.get(at + 2), Some((Token::Close, _)))
                        {
                            at += 2;
                        }
                        command_start = true;
                    }
                    _ => {
                        if !nested {
                            visit(
                                word,
                                &tokens[at + 1..],
                                *line,
                                command_guard(&tokens, at, &stack),
                            );
                        }
                        command_start = false;
                    }
                }
            }
        }
        at += 1;
    }
}

/// A guard's truth value in each display-manager session, at the moment the
/// login files run there: `tty` prints `not a tty`, `XDG_VTNR` is never
/// `1`, standard input is not a terminal, `WAYLAND_DISPLAY` is unset and
/// `DISPLAY` is set in the X11 session only (GDM and LightDM).
///
/// The scan decides exactly these guards: one test in the `[ … ]`,
/// `[[ … ]]` or `test …` form joined to the command with `&&`, or the
/// condition of an `if … then` whose body holds the command, and `&&`
/// conjunctions of such tests. The tests are `"$(tty)"` or `` `tty` ``
/// compared with `=` or `==` to `/dev/ttyN`; `$XDG_VTNR` or `"$XDG_VTNR"`
/// compared with `=`, `==` or `-eq` to `1`; `-t 0`; `-z` or `-n` on
/// `"$DISPLAY"` and `"$WAYLAND_DISPLAY"`; and the `!` negation of one of
/// these. Anything else, including any `||` or pipeline in the command
/// list, leaves the guard undecided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guard {
    x11: bool,
    wayland: bool,
}

impl Guard {
    fn both(value: bool) -> Self {
        Self {
            x11: value,
            wayland: value,
        }
    }

    fn and(self, next: Self) -> Self {
        Self {
            x11: self.x11 && next.x11,
            wayland: self.wayland && next.wayland,
        }
    }

    fn not(self) -> Self {
        Self {
            x11: !self.x11,
            wayland: !self.wayland,
        }
    }

    /// Whether the guard is false in that session's display-manager login.
    pub(crate) fn fails_in(self, kind: SessionType) -> bool {
        !match kind {
            SessionType::X11 => self.x11,
            SessionType::Wayland => self.wayland,
        }
    }
}

/// The guard of the command whose first word is `tokens[at]`, inside the
/// open constructs `stack`, when the scan can decide it.
fn command_guard(tokens: &[(Token, u32)], at: usize, stack: &[Frame]) -> Decided {
    // Where a command list ends: a `;`, a newline that does not continue an
    // `&&` or `||`, a case item, a parenthesis or a reserved word that
    // starts a body.
    let boundary = |(index, (token, _)): (usize, &(Token, u32))| match token {
        Token::Newline => !tokens[..index]
            .iter()
            .rev()
            .find(|(token, _)| *token != Token::Newline)
            .is_some_and(|(token, _)| matches!(token, Token::And | Token::Or)),
        Token::Semi | Token::CaseEnd | Token::Open | Token::Close => true,
        Token::Word(word) => matches!(word.as_str(), "then" | "else" | "do" | "{"),
        _ => false,
    };
    let begin = tokens[..at]
        .iter()
        .enumerate()
        .rposition(boundary)
        .map_or(0, |index| index + 1);
    let end = tokens
        .iter()
        .enumerate()
        .skip(at + 1)
        .find(|&(index, token)| boundary((index, token)))
        .map_or(tokens.len(), |(index, _)| index);
    if tokens[begin..end]
        .iter()
        .any(|(token, _)| matches!(token, Token::Or | Token::Separator))
    {
        return None;
    }
    let mut guard: Option<Guard> = None;
    let mut condition = None;
    for frame in stack {
        if let Frame::If { body, line, .. } = frame {
            let body = (*body)?;
            guard = Some(guard.map_or(body, |g| g.and(body)));
            condition = Some(*line);
        }
    }
    let before = &tokens[begin..at];
    if let Some((index, (Token::And, _))) = before
        .iter()
        .enumerate()
        .rfind(|&(_, (token, _))| *token != Token::Newline)
    {
        let part = predicate(&before[..index])?;
        guard = Some(guard.map_or(part, |g| g.and(part)));
    }
    guard.map(|guard| (guard, condition))
}

/// The guard of a condition: `&&`-joined tests, each decidable.
fn predicate(tokens: &[(Token, u32)]) -> Option<Guard> {
    let mut end = tokens.len();
    while end > 0 && matches!(tokens[end - 1].0, Token::Semi | Token::Newline) {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    tokens[..end]
        .split(|(token, _)| *token == Token::And)
        .try_fold(Guard::both(true), |result, test| {
            let words: Vec<_> = test
                .iter()
                .filter(|(token, _)| *token != Token::Newline)
                .map(|(token, _)| match token {
                    Token::Word(word) => Some(word.as_str()),
                    _ => None,
                })
                .collect::<Option<_>>()?;
            Some(result.and(test_guard(&words)?))
        })
}

/// A word without one pair of surrounding quotes.
fn unquoted(word: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|&quote| {
            word.strip_prefix(quote)
                .and_then(|inner| inner.strip_suffix(quote))
        })
        .unwrap_or(word)
}

/// One decidable test, with an optional `!` before or inside it.
fn test_guard(words: &[&str]) -> Option<Guard> {
    let (outer, words) = words
        .strip_prefix(&["!"])
        .map_or((false, words), |w| (true, w));
    let words = match words {
        ["[", rest @ .., "]"] | ["[[", rest @ .., "]]"] | ["test", rest @ ..] => rest,
        _ => return None,
    };
    let (inner, words) = words
        .strip_prefix(&["!"])
        .map_or((false, words), |w| (true, w));
    let tty = |word: &str| {
        unquoted(word)
            .strip_prefix("/dev/tty")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let result = match words {
        ["-t", "0"] => Guard::both(false),
        [op @ ("-z" | "-n"), "\"$DISPLAY\""] => Guard {
            x11: *op == "-n",
            wayland: *op == "-z",
        },
        [op @ ("-z" | "-n"), "\"$WAYLAND_DISPLAY\""] => Guard::both(*op == "-z"),
        ["\"$XDG_VTNR\"" | "$XDG_VTNR", "=" | "==" | "-eq", one] if unquoted(one) == "1" => {
            Guard::both(false)
        }
        ["\"$(tty)\"" | "`tty`" | "\"`tty`\"", "=" | "==", device] if tty(device) => {
            Guard::both(false)
        }
        _ => return None,
    };
    Some(if outer ^ inner { result.not() } else { result })
}

/// Whether a command whose first word is `word`, followed by `rest`, is a
/// problem: `exit`, `exec` with a word that is no redirection, or `set`
/// with `-e` (alone or in a flag group) or `-o errexit`.
fn problem(word: &str, rest: &[(Token, u32)]) -> Option<Problem> {
    let args = rest
        .iter()
        .take_while(|(t, _)| matches!(t, Token::Word(_) | Token::Target));
    match word {
        "exit" => Some(Problem::Exit),
        "exec" => args
            .clone()
            .any(|(t, _)| matches!(t, Token::Word(_)))
            .then_some(Problem::Exec),
        "set" => {
            let words: Vec<&str> = args
                .filter_map(|(t, _)| match t {
                    Token::Word(w) => Some(w.as_str()),
                    _ => None,
                })
                .take_while(|w| *w != "--")
                .collect();
            let flag = words.iter().any(|w| {
                w.strip_prefix('-').is_some_and(|flags| {
                    !flags.starts_with('-')
                        && flags.chars().all(|c| c.is_ascii_alphabetic())
                        && flags.contains('e')
                })
            });
            let option = words
                .windows(2)
                .any(|pair| pair[0] == "-o" && pair[1] == "errexit");
            (flag || option).then_some(Problem::Errexit)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(Problem, u32)> {
        scan(text)
            .into_iter()
            .map(|h| (h.problem, h.line))
            .collect()
    }

    fn first_exec_guard(text: &str) -> Option<(Guard, Option<u32>)> {
        scan(text)
            .into_iter()
            .find(|hit| hit.problem == Problem::Exec)
            .and_then(|hit| hit.guard.map(|guard| (guard, hit.condition)))
    }

    const CONSOLE_GUARD: Guard = Guard {
        x11: false,
        wayland: false,
    };

    #[test]
    fn decided_guards_match_only_supported_shell_tests() {
        for text in [
            "[ \"\x24(tty)\" = /dev/tty6 ] && exec sway\n",
            "[[ \x60tty\x60 == \"/dev/tty5\" ]] && exec sway\n",
            "test \"\x60tty\x60\" = /dev/tty12 && exec sway\n",
            "[ \"\x24XDG_VTNR\" = 1 ] && exec sway\n",
            "[ \x24XDG_VTNR -eq 1 ] && exec sway\n",
            "[[ \x24XDG_VTNR == \"1\" ]] && exec sway\n",
            "[ -t 0 ] && exec sway\n",
            "[ -n \"\x24WAYLAND_DISPLAY\" ] && exec sway\n",
            "! [ -z \"\x24WAYLAND_DISPLAY\" ] && exec sway\n",
            "[ ! -z \"\x24WAYLAND_DISPLAY\" ] && exec sway\n",
            "[ -z \"\x24WAYLAND_DISPLAY\" ] && [ -t 0 ] &&\n  exec sway\n",
        ] {
            assert_eq!(
                first_exec_guard(text),
                Some((CONSOLE_GUARD, None)),
                "{text}"
            );
        }
        assert_eq!(
            first_exec_guard("[ -z \"\x24DISPLAY\" ] && exec sway\n"),
            Some((
                Guard {
                    x11: false,
                    wayland: true
                },
                None
            ))
        );
        assert_eq!(
            first_exec_guard("[ -n \"\x24DISPLAY\" ] && exec sway\n").map(|(g, _)| g),
            Some(Guard {
                x11: true,
                wayland: false
            })
        );
        assert_eq!(
            first_exec_guard("[ -z \"\x24WAYLAND_DISPLAY\" ] && exec sway\n").map(|(g, _)| g),
            Some(Guard::both(true))
        );
        assert_eq!(
            first_exec_guard("if [ \"\x24(tty)\" = /dev/tty6 ]; then\n  exec sway\nfi\n"),
            Some((CONSOLE_GUARD, Some(1)))
        );
        assert_eq!(
            first_exec_guard(
                "if [ -t 0 ]\nthen\n  if [ -n \"\x24DISPLAY\" ]; then\n    exec sway\n  fi\nfi\n"
            ),
            Some((CONSOLE_GUARD, Some(3)))
        );
        for text in [
            "exec sway\n",
            "[ -x /usr/bin/sway ] && exec sway\n",
            "[ \"\x24(tty)\" = /dev/tty6 ] || exec sway\n",
            "[ \"\x24(tty)\" = /dev/tty6 ] && true && exec sway\n",
            "[ \"\x24(tty)\" != /dev/tty6 ] && exec sway\n",
            "[ \"\x24XDG_VTNR\" = 2 ] && exec sway\n",
            "[ -z \x24DISPLAY ] && exec sway\n",
            "true | [ -t 0 ] && exec sway\n",
            "if [ -t 0 ]; then :; else\n  exec sway\nfi\n",
            "if [ -t 0 ] || true; then\n  exec sway\nfi\n",
        ] {
            assert_eq!(first_exec_guard(text), None, "{text}");
        }
    }

    #[test]
    fn zsh_diagnostics_belong_to_the_requested_file() {
        let error = zsh_syntax_error(
            "/home/u/.zprofile:6: parse error near \x60done'\n",
            "/home/u/.zprofile",
        )
        .unwrap();
        assert_eq!(
            (error.line, error.text.as_str()),
            (6, "parse error near \x60done'")
        );
        assert!(
            zsh_syntax_error("/home/v/.zprofile:6: parse error\n", "/home/u/.zprofile").is_none()
        );
        assert!(zsh_syntax_error("", "/home/u/.zprofile").is_none());
    }

    #[test]
    fn zsh_directory_changes_require_a_shell_assignment() {
        for text in [
            "ZDOTDIR=/opt/site-zsh\n",
            "export ZDOTDIR=/opt/site-zsh\n",
            "typeset -x ZDOTDIR=/opt/site-zsh\n",
            "if true; then ZDOTDIR+=/local-zsh; fi\n",
            "A=1 ZDOTDIR=/opt/site-zsh zsh\n",
        ] {
            assert!(assigns(text, "ZDOTDIR"), "{text}");
        }
        for text in [
            "echo ZDOTDIR=/opt/site-zsh\n",
            "# ZDOTDIR=/opt/site-zsh\n",
            "ZDOTDIR_BACKUP=/opt/archived-zsh\n",
            "'ZDOTDIR=/opt/site-zsh'\n",
        ] {
            assert!(!assigns(text, "ZDOTDIR"), "{text}");
        }
    }

    #[test]
    fn top_level_commands_are_found() {
        assert_eq!(found("exit\n"), [(Problem::Exit, 1)]);
        assert_eq!(
            found("a=1\n[ -x /usr/bin/zsh ] && exec /usr/bin/zsh\n"),
            [(Problem::Exec, 2)]
        );
        assert_eq!(
            found("if true; then\n  exec fish\nfi\n"),
            [(Problem::Exec, 2)]
        );
        assert_eq!(
            found("set -e\nset -eu\nset -o errexit\n"),
            [
                (Problem::Errexit, 1),
                (Problem::Errexit, 2),
                (Problem::Errexit, 3)
            ]
        );
        assert_eq!(found("{ exit 1; }\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("for x in a; do exit; done\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("true || exit 3\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("sleep 1 & exit\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("true |& exit\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("if exit; then :; fi\n"), [(Problem::Exit, 1)]);
        assert_eq!(
            found("if false; then :; elif exec zsh; then :; fi\n"),
            [(Problem::Exec, 1)]
        );
        assert_eq!(found("while exit; do :; done\n"), [(Problem::Exit, 1)]);
        assert_eq!(found("until set -e; do :; done\n"), [(Problem::Errexit, 1)]);
        assert_eq!(found("! exit 2\n"), [(Problem::Exit, 1)]);
    }

    #[test]
    fn nested_quoted_and_redirect_only_commands_are_not() {
        let quiet = [
            "f() {\n  exit 1\n}\n",
            "function g {\n  exec zsh\n}\n",
            "h() (\n  exit\n)\n",
            "( exit 1 )\n",
            "x=$(exit 1)\n",
            "x=`exit 1`\n",
            "echo 'exit'\necho \"exec zsh\"\n",
            "cat <<EOF\nexit\nexec zsh\nEOF\n",
            "cat <<-'X'\n\texit\n\tX\n",
            "exec >/tmp/log 2>&1\n",
            "exec 3< /etc/passwd\n",
            "echo exit\n",
            "set +e\nset -x\nset -- -e\n",
            "# exit\n",
            "return\n",
            "case $1 in\n  exit|exec) true ;;\nesac\nexit_code=1\n",
            "arr=(exit exec)\n",
            "exec &>/tmp/log\n",
            "echo if exit\n",
        ];
        for text in quiet {
            assert_eq!(found(text), [], "{text:?}");
        }
    }

    #[test]
    fn quoting_substitutions_and_odd_tokens_are_read_as_the_shell_reads_them() {
        let cases: [(&str, &[(Problem, u32)]); 24] = [
            // A backslash-newline continues the line; any other backslash
            // escapes the next character.
            ("echo a \\\nb\nexit\n", &[(Problem::Exit, 3)]),
            ("echo \\$x; exit\n", &[(Problem::Exit, 1)]),
            // `${…}` and `$(…)` are words, whatever is inside.
            ("x=${A:-exit}; exit\n", &[(Problem::Exit, 1)]),
            ("x=$(echo ')'); exit\n", &[(Problem::Exit, 1)]),
            ("x=$(echo \")\" \\)); exit\n", &[(Problem::Exit, 1)]),
            ("x=$( (exit) ); exit\n", &[(Problem::Exit, 1)]),
            ("x=$(echo\n", &[]),
            // Double quotes keep escapes and command substitutions.
            ("echo \"a\\\"b\"; exit\n", &[(Problem::Exit, 1)]),
            ("echo \"$(exit)\"; exit\n", &[(Problem::Exit, 1)]),
            ("echo \"unterminated\nexit\n", &[]),
            // `;;&` ends a case item too; a stray `;;` or `)` is no command.
            (
                "case x in\n  a) true ;;&\n  b) true ;;\nesac\nexit\n",
                &[(Problem::Exit, 5)],
            ),
            (";;\nexit\n", &[(Problem::Exit, 2)]),
            (")\nexit\n", &[(Problem::Exit, 2)]),
            ("}\nexit\n", &[(Problem::Exit, 2)]),
            ("esac\nexit\n", &[(Problem::Exit, 2)]),
            // An item whose last command has no `;;` before `esac`.
            ("case x in y) true\nesac\nexit\n", &[(Problem::Exit, 3)]),
            // `function name ()` and its body.
            ("function f () { exit; }\nexit\n", &[(Problem::Exit, 2)]),
            // bash's `&>` and `&>>` redirect, with or without a space.
            ("exec&>/tmp/log\n", &[]),
            ("exec &>>/tmp/log\n", &[]),
            // A redirection among `set`'s words is no flag.
            ("set -e 2>/dev/null\n", &[(Problem::Errexit, 1)]),
            ("set 2>/dev/null -u\n", &[]),
            ("exec 2>/dev/null zsh\n", &[(Problem::Exec, 1)]),
            // A redirection right after a word, and a here-string.
            ("echo x>/dev/null; exit\n", &[(Problem::Exit, 1)]),
            ("cat <<<exit; exit\n", &[(Problem::Exit, 1)]),
        ];
        for (text, expected) in cases {
            assert_eq!(found(text), expected, "{text:?}");
        }
    }

    #[test]
    fn case_items() {
        assert_eq!(
            found("case x in\n  y) true ;;\nesac\nexit\n"),
            [(Problem::Exit, 4)]
        );
        assert_eq!(
            found("case x in\n  (y)\n    exit ;;\nesac\n"),
            [(Problem::Exit, 3)]
        );
        assert_eq!(
            found("case $1 in\n  a) exit ;;\n  b|c) true; exec zsh ;;\nesac\n"),
            [(Problem::Exit, 2), (Problem::Exec, 3)]
        );
        assert_eq!(
            found("case x in (y) set -e ;; esac\n"),
            [(Problem::Errexit, 1)]
        );
    }

    #[test]
    fn shell_messages() {
        assert_eq!(
            syntax_error(
                "/h/.profile: 3: Syntax error: \"fi\" unexpected\n",
                "/h/.profile"
            ),
            Some(SyntaxError {
                line: 3,
                text: "Syntax error: \"fi\" unexpected".into()
            })
        );
        assert_eq!(
            syntax_error(
                "/h/.profile: line 2: syntax error near unexpected token `fi'\n/h/.profile: line 2: `fi'\n",
                "/h/.profile"
            ),
            Some(SyntaxError {
                line: 2,
                text: "syntax error near unexpected token `fi'".into()
            })
        );
        assert_eq!(
            syntax_error(
                "/h/.profile: 0: cannot open /h/.profile: Permission denied\n",
                "/h/.profile"
            ),
            None
        );
        assert_eq!(last_line(b"a\nb\n"), 2);
        assert_eq!(last_line(b"a\nb"), 2);
        assert_eq!(last_line(b""), 1);
    }

    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    const STATUS: &str = "\
Package: regolith-session-flashback
Status: install ok installed
Architecture: all
Version: 1

Package: regolith-session-sway
Status: install ok installed
Architecture: all
Version: 1
";

    /// Both sessions and the user `u` with the login shell `shell`.
    fn tree(shell: &str) -> TempTree {
        let t = TempTree::new();
        t.file("/var/lib/dpkg/status", STATUS).file(
            "/etc/passwd",
            format!("root:x:0:0::/root:/bin/bash\nu:x:1000:1000::/home/u:{shell}\n"),
        );
        t
    }

    fn cx(t: &TempTree) -> Context {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(PathBuf::from("/home/u"));
        cx
    }

    /// A shell's run with exit status 0 and `stderr`.
    fn ran(stderr: &str) -> Result<Output, RunError> {
        Ok(Output {
            status: Some(0),
            timed_out: false,
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
            private: PathBuf::new(),
        })
    }

    /// Each finding as its severity, sessions, line and message.
    fn summary(proposals: &[Proposal]) -> Vec<(Severity, Vec<Session>, Option<u32>, String)> {
        proposals
            .iter()
            .map(|p| {
                let f = &p.finding;
                assert_eq!(f.id, LoginScripts::ID);
                assert_eq!(f.evidence.len(), 1);
                assert_eq!(f.fixes[0].class, FixClass::ReportOnly);
                (
                    f.severity,
                    f.sessions.clone(),
                    f.evidence[0].line,
                    f.message.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn each_session_parses_its_files_with_its_shell() {
        let t = tree("/bin/sh");
        t.file(
            "/home/u/.profile",
            "set -e\nexec zsh\nexit\nexit 1\nif true; then\n",
        )
        .file("/home/u/.xprofile", "export A=1\n")
        .dir("/home/u/.xsessionrc");
        // A file the doctor cannot read is not judged.
        std::fs::set_permissions(
            t.path("/home/u/.xprofile"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let parsed = RefCell::new(Vec::new());
        let parse = |shell: Program, path: &str| {
            parsed.borrow_mut().push((shell, path.to_owned()));
            match shell {
                Program::Dash => ran(
                    "/home/u/.profile: 9: Syntax error: end of file unexpected (expecting \"fi\")\n",
                ),
                _ => ran("/home/u/.profile: line 6: syntax error: unexpected end of file\n"),
            }
        };
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        // The X11 session's bash reads `.profile` (`.xprofile` is
        // unreadable and `.xsessionrc` no file), the Wayland session's dash
        // `.profile`.
        assert_eq!(
            parsed.into_inner(),
            [
                (Program::Bash, "/home/u/.profile".to_owned()),
                (Program::Dash, "/home/u/.profile".to_owned()),
            ]
        );
        let x11 = "the X11 session";
        let wayland = "the Wayland session";
        let mut expected = Vec::new();
        for (session, where_, syntax) in [
            (
                Session::I3,
                x11,
                (Severity::Warning, "/home/u/.profile does not parse with bash, which reads it in the X11 session: syntax error: unexpected end of file; the rest of the file never runs".to_owned()),
            ),
            (
                Session::Sway,
                wayland,
                (Severity::Error, "/home/u/.profile does not parse with dash, which reads it in the Wayland session: Syntax error: end of file unexpected (expecting \"fi\"); no session comes up".to_owned()),
            ),
        ] {
            // The shell's line, past the end of the file, is the last line.
            expected.push((syntax.0, vec![session], Some(5), syntax.1));
            expected.push((
                Severity::Warning,
                vec![session],
                Some(1),
                format!("/home/u/.profile turns on `set -e` at its top level: any later command that fails ends the login of {where_}"),
            ));
            expected.push((
                Severity::Error,
                vec![session],
                Some(2),
                format!("/home/u/.profile runs `exec` with a program at its top level, which replaces {where_} with that program"),
            ));
            // Two `exit`s are one finding, at the first.
            expected.push((
                Severity::Error,
                vec![session],
                Some(3),
                format!("/home/u/.profile runs `exit` at its top level, which ends the login of {where_}"),
            ));
        }
        assert_eq!(summary(&proposals), expected);
    }

    #[test]
    fn a_bash_login_reads_the_first_file_there_and_other_shells_none() {
        let t = tree("/usr/bin/bash");
        t.file("/home/u/.bash_login", "exit\n")
            .file("/home/u/.profile", "exit\n");
        let parsed = RefCell::new(Vec::new());
        let parse = |shell: Program, path: &str| {
            parsed.borrow_mut().push((shell, path.to_owned()));
            ran("")
        };
        scripts_with(&cx(&t), &parse).unwrap();
        assert!(
            parsed
                .borrow()
                .contains(&(Program::Bash, "/home/u/.bash_login".to_owned())),
            "{parsed:?}"
        );
        assert_eq!(
            parsed
                .borrow()
                .iter()
                .filter(|(_, p)| p == "/home/u/.profile")
                .count(),
            1,
            "only the X11 session reads .profile"
        );
        let t = tree("/usr/bin/zsh");
        t.file("/home/u/.profile", "exit\n");
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        // zsh reads none of them for the Wayland session.
        assert_eq!(
            summary(&proposals)
                .iter()
                .map(|(_, sessions, _, _)| sessions.clone())
                .collect::<Vec<_>>(),
            [vec![Session::I3]]
        );
    }

    #[test]
    fn a_shell_that_cannot_start_draws_nothing_and_no_private_directory_is_an_error() {
        let t = tree("/bin/dash");
        t.file("/home/u/.profile", "exit\n");
        let missing = |_: Program, _: &str| {
            Err(RunError::Spawn {
                program: "/usr/bin/dash".to_owned(),
                error: std::io::Error::other("not found"),
            })
        };
        assert!(scripts_with(&cx(&t), &missing).unwrap().is_empty());
        let no_tmp = |_: Program, _: &str| Err(RunError::NoTmp(std::io::Error::other("full")));
        assert!(matches!(
            scripts_with(&cx(&t), &no_tmp),
            Err(RunError::NoTmp(_))
        ));
        // A passwd that cannot be read leaves the check without inputs, and
        // a tree without sessions asks nothing.
        std::fs::set_permissions(
            t.path("/etc/passwd"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        assert!(scripts_with(&cx(&t), &no_tmp).unwrap().is_empty());
        assert!(
            scripts(&Context::new(RootFs::new(TempTree::new().root()).unwrap()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn console_guards_leave_the_next_exec_for_each_display_session() {
        let t = tree("/bin/bash");
        let profile = "/home/u/.profile";
        let parse = |_: Program, _: &str| ran("");
        for script in [
            "[ \"\x24(tty)\" = /dev/tty8 ] && exec startx\n",
            "[ \"\x60tty\x60\" = /dev/tty8 ] && exec startx\n",
            "test \"\x24XDG_VTNR\" -eq 1 && exec startx\n",
        ] {
            t.file(profile, script);
            assert!(
                scripts_with(&cx(&t), &parse).unwrap().is_empty(),
                "{script}"
            );
        }

        for (script, sessions, line) in [
            (
                "if [ -t 0 ]; then\n    exec sway\nfi\nexec i3\n",
                &[Session::I3, Session::Sway][..],
                4,
            ),
            (
                "[ -z \"\x24DISPLAY\" ] && exec sway\n",
                &[Session::Sway][..],
                1,
            ),
            (
                "[ ! -t 0 ] && exec sway\n",
                &[Session::I3, Session::Sway],
                1,
            ),
            (
                "[ -f /etc/console-login ] && exec sway\n",
                &[Session::I3, Session::Sway],
                1,
            ),
            ("[ -t 0 ] || exec sway\n", &[Session::I3, Session::Sway], 1),
        ] {
            t.file(profile, script);
            let proposals = scripts_with(&cx(&t), &parse).unwrap();
            let observed: Vec<_> = summary(&proposals)
                .into_iter()
                .map(|(severity, sessions, line, _)| (severity, sessions, line))
                .collect();
            let expected: Vec<_> = sessions
                .iter()
                .map(|&session| (Severity::Error, vec![session], Some(line)))
                .collect();
            assert_eq!(observed, expected, "{script}");
        }

        t.file(
            profile,
            "if [ -n \"\x24DISPLAY\" ]; then\n    exec i3\nfi\n",
        );
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.sessions, [Session::I3]);
        assert_eq!(
            proposals[0].finding.evidence,
            [
                Evidence::file(profile).at_line(2),
                Evidence::file(profile).at_line(1)
            ]
        );

        t.file(
            "/var/lib/dpkg/status",
            format!("{STATUS}\nPackage: sddm\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n"),
        )
        .file(profile, "[ -t 0 ] && exec startx\n");
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        assert_eq!(proposals.len(), 2);
        for (proposal, session) in proposals.iter().zip([Session::I3, Session::Sway]) {
            assert_eq!(proposal.finding.sessions, [session]);
            assert_eq!(proposal.finding.severity, Severity::Error);
            assert_eq!(
                proposal.finding.evidence,
                [Evidence::file(profile).at_line(1)]
            );
        }
    }

    #[test]
    fn commands_preserve_words_at_each_kind_of_separator() {
        let script = "echo before; exec one && exec two || exec three\n\
                      echo next | exec four |& exec five & exec six\n\
                      if [ -t 0 ]; then\n  exec seven\nfi\n";
        let mut execs = Vec::new();
        commands(script, |command| {
            if let ["exec", name] = command.words.as_slice() {
                execs.push((
                    name.to_string(),
                    command.line,
                    command.guard,
                    command.condition,
                ));
            }
        });
        assert_eq!(
            execs,
            [
                ("one".to_owned(), 1, None, None),
                ("two".to_owned(), 1, None, None),
                ("three".to_owned(), 1, None, None),
                ("four".to_owned(), 2, None, None),
                ("five".to_owned(), 2, None, None),
                ("six".to_owned(), 2, None, None),
                ("seven".to_owned(), 4, Some(CONSOLE_GUARD), Some(3)),
            ]
        );
    }

    #[test]
    fn zsh_login_findings_follow_the_files_each_session_reads() {
        let t = tree("/usr/bin/zsh");
        let profile = "/home/u/.zprofile";
        let environment = "/home/u/.zshenv";
        let xsession = "/home/u/.xsessionrc";
        t.file(profile, "set -e\nexit 7\n")
            .file("/etc/shells", "/bin/bash\n/usr/bin/zsh\n")
            .dir("/etc/X11/Xsession.d");
        let parse = |shell, path: &str| {
            assert_eq!(
                shell,
                if path == xsession {
                    Program::Bash
                } else {
                    Program::Zsh
                }
            );
            ran("")
        };
        assert!(scripts_with(&cx(&t), &parse).unwrap().is_empty());

        t.file(
            "/var/lib/dpkg/status",
            format!("{STATUS}\nPackage: zsh\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n"),
        );
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.sessions, [Session::Sway]);
        assert_eq!(proposals[0].finding.severity, Severity::Error);
        assert_eq!(
            proposals[0].finding.evidence,
            [Evidence::file(profile).at_line(2)]
        );

        t.file(
            environment,
            "ZDOTDIR=/home/u/.config/shell\nif true; then\n",
        );
        assert!(scripts_with(&cx(&t), &parse).unwrap().is_empty());
        let proposals = scripts_with(&cx(&t), &|shell, path| {
            assert_eq!((shell, path), (Program::Zsh, environment));
            ran("/home/u/.zshenv:3: parse error near end of file\n")
        })
        .unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.sessions, [Session::Sway]);
        assert_eq!(proposals[0].finding.severity, Severity::Warning);
        assert_eq!(
            proposals[0].finding.evidence,
            [Evidence::file(environment).at_line(2)]
        );
        assert!(
            proposals[0]
                .finding
                .message
                .contains("the rest of the file never runs")
        );

        t.file(environment, "# login environment\n")
            .file(profile, "set -e\n")
            .file(xsession, "set -e\n");
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.sessions, [Session::I3]);
        assert_eq!(proposals[0].finding.severity, Severity::Warning);
        assert_eq!(
            proposals[0].finding.evidence,
            [Evidence::file(xsession).at_line(1)]
        );

        std::fs::remove_file(t.path(xsession)).unwrap();
        t.file(profile, "# interactive setup\nexit 7\n")
            .file("/etc/shells", "/bin/bash\n");
        assert!(scripts_with(&cx(&t), &parse).unwrap().is_empty());
        std::fs::remove_dir(t.path("/etc/X11/Xsession.d")).unwrap();
        t.file("/etc/X11/xinit/xinitrc-common", "");
        let proposals = scripts_with(&cx(&t), &parse).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.sessions, [Session::I3]);
        assert_eq!(proposals[0].finding.severity, Severity::Error);
        assert_eq!(
            proposals[0].finding.evidence,
            [Evidence::file(profile).at_line(2)]
        );
    }
}
