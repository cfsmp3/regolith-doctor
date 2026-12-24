//! SES-005: login scripts that abort the session.
//!
//! Each login file is parsed by the shell that reads it in that session
//! (Ubuntu with GDM):
//!
//! - the X11 session's display manager script is bash, and it reads
//!   `~/.profile`, `~/.xprofile` and `~/.xsessionrc`;
//! - the Wayland session comes up through the login shell: bash reads the
//!   first existing one of `~/.bash_profile`, `~/.bash_login` and
//!   `~/.profile`, dash (`/bin/sh`) reads `~/.profile`.
//!
//! On top of the parse, a static scan looks for a top-level `exit`, an
//! `exec` naming a program and `set -e`. A dash syntax error stops the
//! Wayland session, and so do `exit` and `exec` everywhere: errors. A bash
//! syntax error only skips the rest of the file, and `set -e` ends the
//! login only once some later command fails: warnings.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::session::{Inputs, SessionType};
use doctor_core::spawn::{self, Output, Program, RunError};
use doctor_core::{Context, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::LoginScripts;

/// Login shells that are bash.
const BASH_SHELLS: [&str; 2] = ["/bin/bash", "/usr/bin/bash"];

/// Login shells that are dash.
const DASH_SHELLS: [&str; 4] = ["/bin/sh", "/usr/bin/sh", "/bin/dash", "/usr/bin/dash"];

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
    let mut findings = Vec::new();
    for spec in inputs.sessions() {
        for (path, shell) in files(&inputs, spec.kind) {
            findings.extend(judge(
                &inputs,
                spec.session,
                spec.kind,
                &path,
                shell,
                parse_shell,
            )?);
        }
    }
    Ok(findings.into_iter().map(Proposal::manual).collect())
}

/// The login files a session reads, each with the shell that reads it.
fn files(inputs: &Inputs, kind: SessionType) -> Vec<(String, Program)> {
    let home = |rel: &str| inputs.in_home(rel);
    match kind {
        SessionType::X11 => [".profile", ".xprofile", ".xsessionrc"]
            .iter()
            .filter_map(|rel| home(rel))
            .map(|path| (path, Program::Bash))
            .collect(),
        SessionType::Wayland => {
            let shell = inputs.shell();
            if BASH_SHELLS.contains(&shell.as_str()) {
                [".bash_profile", ".bash_login", ".profile"]
                    .iter()
                    .filter_map(|rel| home(rel))
                    .find(|path| inputs.fs.exists(path).unwrap_or(false))
                    .map(|path| (path, Program::Bash))
                    .into_iter()
                    .collect()
            } else if DASH_SHELLS.contains(&shell.as_str()) {
                home(".profile")
                    .map(|path| (path, Program::Dash))
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            }
        }
    }
}

/// The findings for one file of one session.
fn judge(
    inputs: &Inputs,
    session: Session,
    kind: SessionType,
    path: &str,
    shell: Program,
    parse_shell: &ParseShell<'_>,
) -> Result<Vec<Finding>, RunError> {
    if inputs.fs.kind(path).ok() != Some(FileKind::File) {
        return Ok(Vec::new());
    }
    let Some(bytes) = inputs.fs.read(path).ok().flatten() else {
        return Ok(Vec::new());
    };
    let shell_name = if shell == Program::Dash {
        "dash"
    } else {
        "bash"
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
    if let Some(error) = syntax_error(&String::from_utf8_lossy(&output.stderr), path) {
        let line = error.line.min(last_line(&bytes));
        let (severity, effect) = if shell == Program::Dash {
            (Severity::Error, "no session comes up")
        } else {
            (Severity::Warning, "the rest of the file never runs")
        };
        findings.push(
            Finding::new(
                LoginScripts::ID,
                severity,
                format!("{path} does not parse with {shell_name}, which reads it in {where_}: {}; {effect}", error.text),
            )
            .with_sessions(&[session])
            .with_evidence(Evidence::file(path).at_line(line))
            .with_fix(FixClass::ReportOnly, "Correct the line the shell names; `bash -n` or `dash -n` on the file shows when it parses."),
        );
    }
    let mut seen = BTreeSet::new();
    for hit in scan(&String::from_utf8_lossy(&bytes)) {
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
        findings.push(
            Finding::new(LoginScripts::ID, severity, text)
                .with_sessions(&[session])
                .with_evidence(Evidence::file(path).at_line(hit.line))
                .with_fix(FixClass::ReportOnly, fix),
        );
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
}

/// A token of the shell's grammar, as far as the scan needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A word, quotes and substitutions kept as written.
    Word(String),
    /// A word that is the target of a redirection.
    Target,
    /// `;`, `&`, `&&`, `||`, `|`, `|&` or a newline: a command follows.
    Separator,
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
                out.push((Token::Separator, line));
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
                } else if rest.starts_with("&&") || rest.starts_with("||") || rest.starts_with("|&")
                {
                    (Token::Separator, 2)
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
}

/// The top-level `exit`, `exec <program>` and `set -e` commands of a
/// shell file, in order.
fn scan(text: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    walk(text, |word, rest, line| {
        if let Some(problem) = problem(word, rest) {
            hits.push(Hit { problem, line });
        }
    });
    hits
}

/// A top-level command's literal words and source line.
pub(crate) struct Command<'a> {
    pub words: Vec<&'a str>,
    pub line: u32,
}

pub(crate) fn commands(text: &str, mut visit: impl FnMut(Command<'_>)) {
    walk(text, |word, rest, line| {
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
            visit(Command { words, line });
        }
    });
}

fn walk(text: &str, mut visit: impl FnMut(&str, &[(Token, u32)], u32)) {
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
            Token::Separator => command_start = true,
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
                    "if" | "elif" | "while" | "until" | "then" | "else" | "do" | "!" => {}
                    "fi" | "done" => command_start = false,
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
                            visit(word, &tokens[at + 1..], *line);
                        }
                        command_start = false;
                    }
                }
            }
        }
        at += 1;
    }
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
}
