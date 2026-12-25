//! The simple commands in an i3 compositor exec line.

use doctor_core::wm;

pub(crate) const INIT: &str = "/usr/share/regolith-compositor/init";

/// One word of a simple command: its text after quote removal, and as
/// written.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub(crate) text: String,
    pub(crate) raw: String,
}

impl Word {
    /// Whether this word is enclosed in single or double quotes.
    pub(crate) fn quoted(&self) -> bool {
        self.raw.len() >= 2
            && matches!(self.raw.as_bytes()[0], b'\'' | b'"')
            && self.raw.as_bytes().first() == self.raw.as_bytes().last()
    }
}

/// The simple commands of a command line, each a list of words, as `sh`
/// splits them at `;`, `&&`, `||`, `|` and `&`; `None` when a quote is
/// never closed, which `sh` refuses to run. Nothing is expanded.
pub(crate) fn simple_commands(line: &str) -> Option<Vec<Vec<Word>>> {
    command_words(line, false)
}

/// Shell commands with comment handling.
pub(crate) fn shell_commands(line: &str) -> Option<Vec<Vec<Word>>> {
    command_words(line, true)
}

fn command_words(line: &str, comments: bool) -> Option<Vec<Vec<Word>>> {
    let mut commands = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut word: Option<Word> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' if comments && word.is_none() => break,
            ' ' | '\t' | '\n' => words.extend(word.take()),
            ';' | '&' | '|' => {
                if c != ';' && chars.peek() == Some(&c) {
                    chars.next();
                }
                words.extend(word.take());
                commands.push(std::mem::take(&mut words));
            }
            '\\' => match chars.next() {
                // A line continuation: nothing at all.
                Some('\n') => {}
                Some(next) => {
                    let w = word.get_or_insert_with(Word::default);
                    w.text.push(next);
                    w.raw.push(c);
                    w.raw.push(next);
                }
                None => {
                    let w = word.get_or_insert_with(Word::default);
                    w.text.push(c);
                    w.raw.push(c);
                }
            },
            '\'' => {
                let w = word.get_or_insert_with(Word::default);
                w.raw.push(c);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        inner => {
                            w.text.push(inner);
                            w.raw.push(inner);
                        }
                    }
                }
                w.raw.push(c);
            }
            '"' => {
                let w = word.get_or_insert_with(Word::default);
                w.raw.push(c);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => {
                            w.raw.push('\\');
                            match chars.peek() {
                                Some(&n @ ('$' | '`' | '"' | '\\' | '\n')) => {
                                    chars.next();
                                    w.raw.push(n);
                                    if n != '\n' {
                                        w.text.push(n);
                                    }
                                }
                                _ => w.text.push('\\'),
                            }
                        }
                        inner => {
                            w.text.push(inner);
                            w.raw.push(inner);
                        }
                    }
                }
                w.raw.push(c);
            }
            _ => {
                let w = word.get_or_insert_with(Word::default);
                w.text.push(c);
                w.raw.push(c);
            }
        }
    }
    words.extend(word.take());
    commands.push(words);
    Some(commands)
}

/// Whether a word, as written, is a `NAME=value` assignment.
pub(crate) fn is_assignment(raw: &str) -> bool {
    let Some((name, _)) = raw.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Programs and arguments after the i3 prefix and leading assignments.
pub(crate) fn exec_programs(command: &str) -> Vec<(String, Vec<String>)> {
    exec_words(command)
        .into_iter()
        .map(|(program, args)| (program, args.into_iter().map(|word| word.text).collect()))
        .collect()
}

/// Like `exec_programs`, retaining the spelling of the argument words.
pub(crate) fn exec_words(command: &str) -> Vec<(String, Vec<Word>)> {
    let trimmed = command.trim_start();
    let rest = match trimmed.strip_prefix("--no-startup-id") {
        Some(rest) if rest.is_empty() || rest.starts_with([' ', '\t']) => rest,
        _ => trimmed,
    };
    simple_commands(rest)
        .into_iter()
        .flatten()
        .filter_map(|words| {
            let mut words = words.into_iter().skip_while(|w| is_assignment(&w.raw));
            let mut program = words.next()?;
            if wm::base_name(&program.text) == "env" {
                program = words.find(|w| !is_assignment(&w.raw))?;
            }
            Some((program.text, words.collect()))
        })
        .collect()
}
