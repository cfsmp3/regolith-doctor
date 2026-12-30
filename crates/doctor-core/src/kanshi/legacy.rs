//! The syntax of kanshi before 1.6, read the way its own tokenizer
//! (`parser.c` of kanshi 1.2 to 1.5) reads it.
//!
//! - Bytes are read one at a time; the end of the file, or a NUL byte,
//!   ends the input. The line counter advances on `\n`.
//! - `{` and `}` are tokens of their own and end a bare word; `\n` is a
//!   newline token; other blanks (`\t`, `\v`, `\f`, `\r`, space) are
//!   skipped.
//! - A token opening with `"` (from 1.3 also `'`) is a quoted string up to
//!   the next byte of the same mark: nothing is escaped, it may cross
//!   lines, and the input ending first refuses the file.
//! - `#` where a token starts drops the rest of the line (a newline
//!   token); inside a bare word it is data, as are quotes and
//!   backslashes.
//! - A token, or an `include` or `exec` line, longer than 1023 bytes is
//!   refused.
//!
//! The grammar: at the top level `profile [NAME] {`, a bare `{` (a
//! nameless profile) and `include` (one token, then the rest of the line,
//! byte for byte); in a profile `output` (a criterion, then key words up
//! to the end of the line) and `exec` (one token, then the rest of the
//! line). There are no output blocks, no global outputs, no aliases and
//! no duplicate check.
//!
//! Where a line reads otherwise in scfg, the line's two readings are
//! compared: a refusal of that line names both, and an accepted criterion
//! that differs is kept in [`Kanshi::differing`].

use super::*;

/// The longest token kanshi's 1024-byte buffer holds.
const MAX_TOKEN: usize = 1023;

/// One token.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// `{`.
    Open,
    /// `}`.
    Close,
    /// A line feed, or a comment up to its end.
    Newline,
    /// A bare or quoted word.
    Word(Vec<u8>),
    /// The end of the input.
    End,
}

/// Why a token cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LexError {
    /// A quoted string the input ends in.
    Unterminated,
    /// More than [`MAX_TOKEN`] bytes.
    TooLong,
}

impl LexError {
    fn message(self) -> &'static str {
        match self {
            LexError::Unterminated => "unterminated quoted string",
            LexError::TooLong => "string too long",
        }
    }
}

/// A token with where it starts.
struct Spanned {
    token: Token,
    /// The offset of its first byte.
    start: usize,
    /// The line it starts on.
    line: u32,
}

/// The tokenizer's position.
struct Lexer<'b> {
    bytes: &'b [u8],
    pos: usize,
    line: u32,
    /// Whether `'` quotes (1.3 and later).
    single: bool,
}

/// The bytes C's `isspace` accepts.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn push(word: &mut Vec<u8>, b: u8) -> Result<(), LexError> {
    if word.len() >= MAX_TOKEN {
        return Err(LexError::TooLong);
    }
    word.push(b);
    Ok(())
}

impl<'b> Lexer<'b> {
    fn new(bytes: &'b [u8], single: bool) -> Lexer<'b> {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Lexer {
            bytes: &bytes[..end],
            pos: 0,
            line: 1,
            single,
        }
    }

    /// The next byte; 0 at the end of the input.
    fn peek(&self) -> u8 {
        self.bytes.get(self.pos).copied().unwrap_or(0)
    }

    fn bump(&mut self) {
        if self.peek() == b'\n' {
            self.line += 1;
        }
        self.pos += 1;
    }

    /// Drops everything up to and including the end of the line.
    fn skip_line(&mut self) {
        loop {
            match self.peek() {
                0 => return,
                b'\n' => {
                    self.bump();
                    return;
                }
                _ => self.bump(),
            }
        }
    }

    fn next(&mut self) -> Result<Spanned, LexError> {
        loop {
            let (start, line) = (self.pos, self.line);
            let spanned = |token| Spanned { token, start, line };
            let token = match self.peek() {
                0 => Token::End,
                b'{' => {
                    self.bump();
                    Token::Open
                }
                b'}' => {
                    self.bump();
                    Token::Close
                }
                b'\n' => {
                    self.bump();
                    Token::Newline
                }
                b if is_space(b) => {
                    self.bump();
                    continue;
                }
                b'#' => {
                    self.skip_line();
                    Token::Newline
                }
                quote @ (b'"' | b'\'') if quote == b'"' || self.single => {
                    self.bump();
                    let mut word = Vec::new();
                    loop {
                        match self.peek() {
                            0 => return Err(LexError::Unterminated),
                            b if b == quote => {
                                self.bump();
                                break;
                            }
                            b => {
                                push(&mut word, b)?;
                                self.bump();
                            }
                        }
                    }
                    Token::Word(word)
                }
                first => {
                    let mut word = vec![first];
                    self.bump();
                    loop {
                        match self.peek() {
                            b if b == 0 || is_space(b) || b == b'{' || b == b'}' => break,
                            b => {
                                push(&mut word, b)?;
                                self.bump();
                            }
                        }
                    }
                    Token::Word(word)
                }
            };
            return Ok(spanned(token));
        }
    }

    /// Appends the rest of the line, byte for byte, up to the line feed.
    fn rest_of_line(&mut self, word: &mut Vec<u8>) -> Result<(), LexError> {
        loop {
            match self.peek() {
                0 | b'\n' => return Ok(()),
                b => {
                    push(word, b)?;
                    self.bump();
                }
            }
        }
    }
}

/// The words the legacy tokenizer makes of the line starting at `bytes`
/// (braces written as themselves); `None` when it cannot read them.
fn legacy_words(bytes: &[u8], single: bool) -> Option<Vec<Vec<u8>>> {
    let mut lexer = Lexer::new(bytes, single);
    let mut words = Vec::new();
    loop {
        match lexer.next().ok()?.token {
            Token::Word(word) => words.push(word),
            Token::Open => words.push(b"{".to_vec()),
            Token::Close => words.push(b"}".to_vec()),
            Token::Newline | Token::End => return Some(words),
        }
    }
}

/// The words scfg makes of the line starting at `bytes`: the directive's
/// name and parameters; `None` when the line is not one directive scfg
/// reads.
fn scfg_words(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| i + 1);
    let directives = scfg::parse(&bytes[..end]).ok()?;
    let [directive] = directives.as_slice() else {
        return None;
    };
    if !directive.children.is_empty() {
        return None;
    }
    let mut words = vec![directive.name.clone()];
    words.extend(directive.params.iter().cloned());
    Some(words)
}

impl Reader<'_> {
    /// Reads a file in the legacy syntax.
    pub(super) fn legacy(
        &mut self,
        path: &str,
        bytes: &[u8],
        depth: usize,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<Result<(), Problem>, FsError> {
        let mut lexer = Lexer::new(bytes, gate.level >= KanshiVersion::V1_3);
        loop {
            match lexer.peek() {
                0 => return Ok(Ok(())),
                b'#' => {
                    lexer.skip_line();
                    continue;
                }
                b if is_space(b) => {
                    lexer.bump();
                    continue;
                }
                _ => {}
            }
            let token = match lexer.next() {
                Ok(token) => token,
                Err(e) => return Ok(Err(Problem::on(lexer.line, e.message()))),
            };
            let result = match &token.token {
                Token::Open => self.legacy_profile(&mut lexer, path, None, token.line, gate, add),
                Token::Word(word) => match word.as_slice() {
                    b"profile" => self.legacy_profile(
                        &mut lexer,
                        path,
                        Some(token.line),
                        token.line,
                        gate,
                        add,
                    ),
                    b"include" => {
                        self.legacy_include(&mut lexer, path, bytes, &token, depth, gate)?
                    }
                    b"output" => Err(Problem::on(
                        token.line,
                        gate.directive("output", KanshiVersion::V1_7),
                    )),
                    name => Err(Problem::on(
                        token.line,
                        format!("unknown directive '{}'", lossy(name)),
                    )),
                },
                _ => Err(Problem::on(lexer.line, "unexpected '}'")),
            };
            if let Err(problem) = result {
                return Ok(Err(problem));
            }
        }
    }

    /// A profile, after its `profile` keyword (`keyword` is its line) or
    /// at its bare `{`; `line` is the line it starts on.
    fn legacy_profile(
        &mut self,
        lexer: &mut Lexer<'_>,
        path: &str,
        keyword: Option<u32>,
        line: u32,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<(), Problem> {
        let lex = |lexer: &mut Lexer<'_>| {
            lexer
                .next()
                .map_err(|e| Problem::on(lexer.line, e.message()))
        };
        let mut name = None;
        if keyword.is_some() {
            match lex(lexer)?.token {
                Token::Open => {}
                Token::Word(word) => {
                    name = Some(word);
                    if lex(lexer)?.token != Token::Open {
                        return Err(Problem::on(
                            lexer.line,
                            "a profile's '{' must follow its name on the same line",
                        ));
                    }
                }
                _ => {
                    return Err(Problem::on(
                        lexer.line,
                        "a profile needs '{' or a name on its line",
                    ));
                }
            }
        }
        let name = self.profile_name(name.as_deref());
        let place = self.next_place();
        let mut outputs = Vec::new();
        let mut scales = Vec::new();
        loop {
            let token = lex(lexer)?;
            match &token.token {
                Token::Close => {
                    add.profiles.push((
                        place,
                        Profile {
                            path: path.to_owned(),
                            line,
                            name,
                            outputs,
                            scales,
                        },
                    ));
                    return Ok(());
                }
                Token::Newline => {}
                Token::Open => {
                    return Err(Problem::on(
                        lexer.line,
                        format!("unexpected '{{' in profile '{name}'"),
                    ));
                }
                Token::End => {
                    return Err(Problem::on(
                        lexer.line,
                        format!("profile '{name}' is never closed with '}}'"),
                    ));
                }
                Token::Word(word) => match word.as_slice() {
                    b"output" => {
                        let (output, written_scales) =
                            self.legacy_output(lexer, path, &token, &name, gate, add)?;
                        outputs.push(output);
                        scales.extend(written_scales);
                    }
                    b"exec" => legacy_exec(lexer, token.line)?,
                    b"...output" => {
                        return Err(Problem::on(
                            token.line,
                            gate.directive("...output", KanshiVersion::V1_9),
                        ));
                    }
                    other => {
                        return Err(Problem::on(
                            token.line,
                            format!("unknown directive '{}' in profile '{name}'", lossy(other)),
                        ));
                    }
                },
            }
        }
    }

    /// An `output` line in a profile, as the profile keeps it.
    fn legacy_output(
        &mut self,
        lexer: &mut Lexer<'_>,
        path: &str,
        keyword: &Spanned,
        profile: &str,
        gate: Gate<'_>,
        add: &mut Additions,
    ) -> Result<(ProfileOutput, Vec<String>), Problem> {
        let line = keyword.line;
        let (whole, single) = (lexer.bytes, lexer.single);
        let readings = || {
            let legacy = legacy_words(&whole[keyword.start..], single)?;
            let scfg = scfg_words(&whole[keyword.start..])?;
            Some((legacy, scfg))
        };
        let (criterion, output) = match legacy_output_words(lexer, gate) {
            Ok(read) => read,
            Err(reason) => {
                let message = match readings() {
                    Some((legacy, scfg)) if legacy != scfg => format!(
                        "{reason}: the installed kanshi {} reads {} here, kanshi 1.6 and later read {}",
                        gate.shown,
                        quote_words(&legacy),
                        quote_words(&scfg)
                    ),
                    _ => reason,
                };
                return Err(Problem::on(line, message));
            }
        };
        if let Some((_, scfg)) = readings() {
            if let Some(read) = scfg
                .get(1)
                .filter(|read| c_str(read) != criterion.as_slice())
            {
                add.differing.push(Differing {
                    path: path.to_owned(),
                    line,
                    profile: profile.to_owned(),
                    legacy: lossy(&criterion),
                    scfg: lossy(read),
                });
            }
        }
        add.criteria.push(Criterion {
            path: path.to_owned(),
            line,
            name: lossy(&criterion),
            profile: Some(profile.to_owned()),
        });
        Ok((
            ProfileOutput {
                path: path.to_owned(),
                line,
                criterion: lossy(&criterion),
                flexible: false,
                settings: output.settings,
                mode: output.mode,
                transform: output.transform,
                scale: output.scales.last().cloned(),
            },
            output.scales,
        ))
    }

    /// An `include` line at the top level.
    fn legacy_include(
        &mut self,
        lexer: &mut Lexer<'_>,
        path: &str,
        bytes: &[u8],
        keyword: &Spanned,
        depth: usize,
        gate: Gate<'_>,
    ) -> Result<Result<(), Problem>, FsError> {
        let line = keyword.line;
        let word = match lexer.next() {
            Ok(Spanned {
                token: Token::Word(mut word),
                ..
            }) => match lexer.rest_of_line(&mut word) {
                Ok(()) => word,
                Err(e) => return Ok(Err(Problem::on(line, e.message()))),
            },
            Ok(_) => return Ok(Err(Problem::on(line, "include needs a path"))),
            Err(e) => return Ok(Err(Problem::on(line, e.message()))),
        };
        if word.is_empty() {
            return Ok(Ok(()));
        }
        let problem = match self.include_word(path, line, &word, depth)? {
            Ok(()) => return Ok(Ok(())),
            Err(problem) => problem,
        };
        let scfg = scfg_words(&bytes[keyword.start..])
            .filter(|words| words.len() == 2)
            .map(|mut words| words.remove(1));
        let message = match scfg {
            Some(scfg) if scfg != word => format!(
                "{}: the installed kanshi {} reads {} here, kanshi 1.6 and later read {}",
                problem.message,
                gate.shown,
                quote_words(&[&word]),
                quote_words(&[&scfg])
            ),
            _ => problem.message,
        };
        Ok(Err(Problem::on(line, message)))
    }
}

/// The rest of an `output` line, after `output`: its criterion and the
/// parameters it sets, in order, once every key word up to the end of the
/// line has been checked.
fn legacy_output_words(lexer: &mut Lexer<'_>, gate: Gate<'_>) -> Result<(Vec<u8>, Output), String> {
    let lex = |lexer: &mut Lexer<'_>| {
        lexer
            .next()
            .map(|t| t.token)
            .map_err(|e| e.message().to_owned())
    };
    let Token::Word(criterion) = lex(lexer)? else {
        return Err("output needs a criterion".into());
    };
    let shown = lossy(&criterion);
    let mut key: Option<Vec<u8>> = None;
    let mut output = Output::default();
    loop {
        let word = match lex(lexer)? {
            Token::Newline => return Ok((criterion, output)),
            Token::Word(word) => word,
            Token::Open | Token::Close => {
                return Err(format!("unexpected brace in profile output '{shown}'"));
            }
            Token::End => return Err(format!("the file ends in profile output '{shown}'")),
        };
        let Some(name) = key.take() else {
            match word.as_slice() {
                b"enable" => output.settings.push(Setting::Enable),
                b"disable" => output.settings.push(Setting::Disable),
                b"mode" | b"position" | b"scale" | b"transform" => key = Some(word),
                b"adaptive_sync" if gate.level >= KanshiVersion::V1_4 => key = Some(word),
                b"adaptive_sync" => {
                    return Err(gate.parameter("adaptive_sync", KanshiVersion::V1_4));
                }
                b"alias" => return Err(gate.parameter("alias", KanshiVersion::V1_7)),
                other => {
                    return Err(format!(
                        "unknown directive '{}' in profile output '{shown}'",
                        lossy(other)
                    ));
                }
            }
            continue;
        };
        let (valid, setting) = match name.as_slice() {
            b"mode" if word == b"--custom" => {
                if gate.level < KanshiVersion::V1_5 {
                    return Err(gate.parameter("mode --custom", KanshiVersion::V1_5));
                }
                key = Some(name);
                continue;
            }
            b"mode" if word == b"preferred" => {
                return Err(gate.parameter("mode preferred", KanshiVersion::V1_9));
            }
            b"mode" => (is_mode(&word), Setting::Mode),
            b"position" => (is_position(&word), Setting::Position),
            b"scale" => (is_float(&word), Setting::Scale),
            b"transform" => (is_transform(&word), Setting::Transform),
            _ => (is_switch(&word), Setting::AdaptiveSync),
        };
        if !valid {
            return Err(format!("invalid {} '{}'", lossy(&name), lossy(&word)));
        }
        output.settings.push(setting);
        match setting {
            Setting::Scale => output.scales.push(lossy(&word)),
            Setting::Mode => output.mode = Some(lossy(&word)),
            Setting::Transform => output.transform = Some(lossy(&word)),
            _ => {}
        }
    }
}

/// An `exec` line in a profile, at `line`.
fn legacy_exec(lexer: &mut Lexer<'_>, line: u32) -> Result<(), Problem> {
    let mut command = match lexer.next() {
        Ok(Spanned {
            token: Token::Word(word),
            ..
        }) => word,
        Ok(_) => return Err(Problem::on(line, "exec needs a command")),
        Err(e) => return Err(Problem::on(line, e.message())),
    };
    lexer
        .rest_of_line(&mut command)
        .map_err(|e| Problem::on(line, e.message()))?;
    if command.is_empty() {
        return Err(Problem::on(line, "exec needs a command"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &[u8], single: bool) -> Vec<Token> {
        let mut lexer = Lexer::new(text, single);
        let mut out = Vec::new();
        loop {
            let token = lexer.next().unwrap().token;
            if token == Token::End {
                return out;
            }
            out.push(token);
        }
    }

    fn word(text: &str) -> Token {
        Token::Word(text.as_bytes().to_vec())
    }

    #[test]
    fn tokens_quotes_comments_and_braces() {
        assert_eq!(
            tokens(b"a{b}\"c d\"e # f\n'g h'", false),
            [
                word("a"),
                Token::Open,
                word("b"),
                Token::Close,
                word("c d"),
                word("e"),
                Token::Newline,
                word("'g"),
                word("h'"),
            ]
        );
        assert_eq!(
            tokens(b"'g h' \"a'b\" a\"b'c\\d x#y\r\n\0z", true),
            [
                word("g h"),
                word("a'b"),
                word("a\"b'c\\d"),
                word("x#y"),
                Token::Newline,
            ]
        );
        assert_eq!(tokens(b"\"a\nb\"", false), [word("a\nb")]);
    }

    #[test]
    fn lexing_errors_and_lines() {
        let mut lexer = Lexer::new(b"\"abc", false);
        assert_eq!(lexer.next().err(), Some(LexError::Unterminated));
        let long = vec![b'x'; MAX_TOKEN + 1];
        assert_eq!(
            Lexer::new(&long, false).next().err(),
            Some(LexError::TooLong)
        );
        let quoted = [b"\"".as_slice(), &long, b"\""].concat();
        assert_eq!(
            Lexer::new(&quoted, false).next().err(),
            Some(LexError::TooLong)
        );
        assert_eq!(
            tokens(&long[..MAX_TOKEN], false),
            [Token::Word(long[..MAX_TOKEN].to_vec())]
        );
        let mut lexer = Lexer::new(b"a\n# c\nb", false);
        let lines: Vec<u32> = std::iter::from_fn(|| match lexer.next().unwrap() {
            Spanned {
                token: Token::End, ..
            } => None,
            spanned => Some(spanned.line),
        })
        .collect();
        assert_eq!(lines, [1, 1, 2, 3]);
        let mut word = b"x".to_vec();
        let mut lexer = Lexer::new(&long, false);
        assert_eq!(lexer.rest_of_line(&mut word), Err(LexError::TooLong));
        assert_eq!(LexError::TooLong.message(), "string too long");
    }

    #[test]
    fn an_exec_command_over_the_limit_is_refused_at_the_directive() {
        let command = format!("notify-send {}\n", "x".repeat(MAX_TOKEN));
        let mut lexer = Lexer::new(command.as_bytes(), false);
        let problem = legacy_exec(&mut lexer, 3).unwrap_err();
        assert_eq!(problem.line, Some(3));
        assert_eq!(problem.message, "string too long");
    }

    #[test]
    fn readings_of_a_line() {
        assert_eq!(
            legacy_words(b"output 'a b' {}\nnext", false),
            Some(vec![
                b"output".to_vec(),
                b"'a".to_vec(),
                b"b'".to_vec(),
                b"{".to_vec(),
                b"}".to_vec(),
            ])
        );
        assert_eq!(legacy_words(b"output \"a", false), None);
        assert_eq!(
            scfg_words(b"output 'a b' x\nnext"),
            Some(vec![b"output".to_vec(), b"a b".to_vec(), b"x".to_vec()])
        );
        assert_eq!(scfg_words(b"output \"a\n"), None);
        assert_eq!(scfg_words(b"output a {\n}\n"), None);
        assert_eq!(scfg_words(b"\n"), None);
        assert_eq!(scfg_words(b"output a {b }\n"), None);
        assert_eq!(
            quote_words(&[b"a\\\"b".as_slice(), b"c"]),
            r#""a\\\"b" "c""#
        );
    }
}
