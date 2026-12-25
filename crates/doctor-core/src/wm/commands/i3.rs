//! i3's command parser (i3 4.25.1, `parser-specs/commands.spec`).
//!
//! The parser walks a table of states. In each state it tries the state's
//! tokens in order at the current position, after skipping blanks and
//! newlines:
//!
//! - a literal matches when the text starts with it, compared without
//!   case, so `splitt` reads as `split` followed by `t` and `exec_always x`
//!   as `exec` with the argument `_always x`;
//! - `number` is a decimal number as `strtol` reads it;
//! - `word` runs to a blank, `]`, `,` or `;`, `string` to `,` or `;`; both
//!   may be a double-quoted text instead, with `\"` and `\\` unescaped;
//! - `end` matches at the end of the text and at `,` or `;`, which it
//!   consumes.
//!
//! After a command the parser goes back to its first state, which reads
//! the next command even without a separator: `exec "a" kill` is two
//! commands. When no token matches, i3 refuses the text there.

use super::shell::ShellText;
use super::{Cause, Criterion, FieldCode, Refusal, Verdict, codes_in};

/// A token of the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// A literal, matched without case as a prefix.
    Lit(&'static str),
    /// A decimal number.
    Number,
    /// A word, or a quoted text.
    Word,
    /// The rest of the command, or a quoted text.
    Str,
    /// The end of the text, `,` or `;`.
    End,
}

use Token::{End, Lit, Number, Str, Word};

/// Every state with its tokens in order, each with the state that follows
/// it (after a command, `INITIAL` unless the grammar names another).
const GRAMMAR: &[(&str, &[(Token, &str)])] = &[
    (
        "INITIAL",
        &[
            (End, "INITIAL"),
            (Lit("["), "CRITERIA"),
            (Lit("move"), "MOVE"),
            (Lit("exec"), "EXEC"),
            (Lit("exit"), "INITIAL"),
            (Lit("restart"), "INITIAL"),
            (Lit("reload"), "INITIAL"),
            (Lit("shmlog"), "SHMLOG"),
            (Lit("debuglog"), "DEBUGLOG"),
            (Lit("border"), "BORDER"),
            (Lit("layout"), "LAYOUT"),
            (Lit("append_layout"), "APPEND_LAYOUT"),
            (Lit("workspace"), "WORKSPACE"),
            (Lit("focus"), "FOCUS"),
            (Lit("kill"), "KILL"),
            (Lit("open"), "INITIAL"),
            (Lit("fullscreen"), "FULLSCREEN"),
            (Lit("sticky"), "STICKY"),
            (Lit("split"), "SPLIT"),
            (Lit("floating"), "FLOATING"),
            (Lit("mark"), "MARK"),
            (Lit("unmark"), "UNMARK"),
            (Lit("resize"), "RESIZE"),
            (Lit("rename"), "RENAME"),
            (Lit("nop"), "NOP"),
            (Lit("scratchpad"), "SCRATCHPAD"),
            (Lit("swap"), "SWAP"),
            (Lit("title_format"), "TITLE_FORMAT"),
            (Lit("title_window_icon"), "TITLE_WINDOW_ICON"),
            (Lit("mode"), "MODE"),
            (Lit("bar"), "BAR"),
            (Lit("gaps"), "GAPS"),
        ],
    ),
    (
        "CRITERIA",
        &[
            (Lit("class"), "CRITERION"),
            (Lit("instance"), "CRITERION"),
            (Lit("window_role"), "CRITERION"),
            (Lit("con_id"), "CRITERION"),
            (Lit("id"), "CRITERION"),
            (Lit("window_type"), "CRITERION"),
            (Lit("con_mark"), "CRITERION"),
            (Lit("title"), "CRITERION"),
            (Lit("urgent"), "CRITERION"),
            (Lit("workspace"), "CRITERION"),
            (Lit("machine"), "CRITERION"),
            (Lit("floating_from"), "CRITERION_FROM"),
            (Lit("tiling_from"), "CRITERION_FROM"),
            (Lit("tiling"), "CRITERIA"),
            (Lit("floating"), "CRITERIA"),
            (Lit("all"), "CRITERIA"),
            (Lit("]"), "INITIAL"),
        ],
    ),
    ("CRITERION", &[(Lit("="), "CRITERION_STR")]),
    ("CRITERION_FROM", &[(Lit("="), "CRITERION_FROM_STR_START")]),
    (
        "CRITERION_FROM_STR_START",
        &[
            (Lit("\""), "CRITERION_FROM_STR"),
            (Lit("auto"), "CRITERIA"),
            (Lit("user"), "CRITERIA"),
        ],
    ),
    (
        "CRITERION_FROM_STR",
        &[
            (Lit("auto"), "CRITERION_FROM_STR_END"),
            (Lit("user"), "CRITERION_FROM_STR_END"),
        ],
    ),
    ("CRITERION_FROM_STR_END", &[(Lit("\""), "CRITERIA")]),
    ("CRITERION_STR", &[(Word, "CRITERIA")]),
    (
        "EXEC",
        &[(Lit("--no-startup-id"), "EXEC"), (Str, "INITIAL")],
    ),
    ("SHMLOG", &[(Str, "INITIAL")]),
    (
        "DEBUGLOG",
        &[
            (Lit("toggle"), "INITIAL"),
            (Lit("on"), "INITIAL"),
            (Lit("off"), "INITIAL"),
        ],
    ),
    (
        "BORDER",
        &[
            (Lit("normal"), "BORDER_WIDTH"),
            (Lit("pixel"), "BORDER_WIDTH"),
            (Lit("toggle"), "BORDER_WIDTH"),
            (Lit("none"), "INITIAL"),
            (Lit("1pixel"), "INITIAL"),
        ],
    ),
    ("BORDER_WIDTH", &[(End, "INITIAL"), (Number, "INITIAL")]),
    (
        "GAPS",
        &[
            (Lit("inner"), "GAPS_WITH_TYPE"),
            (Lit("outer"), "GAPS_WITH_TYPE"),
            (Lit("horizontal"), "GAPS_WITH_TYPE"),
            (Lit("vertical"), "GAPS_WITH_TYPE"),
            (Lit("top"), "GAPS_WITH_TYPE"),
            (Lit("right"), "GAPS_WITH_TYPE"),
            (Lit("bottom"), "GAPS_WITH_TYPE"),
            (Lit("left"), "GAPS_WITH_TYPE"),
        ],
    ),
    (
        "GAPS_WITH_TYPE",
        &[
            (Lit("current"), "GAPS_WITH_SCOPE"),
            (Lit("all"), "GAPS_WITH_SCOPE"),
        ],
    ),
    (
        "GAPS_WITH_SCOPE",
        &[
            (Lit("plus"), "GAPS_WITH_MODE"),
            (Lit("minus"), "GAPS_WITH_MODE"),
            (Lit("set"), "GAPS_WITH_MODE"),
            (Lit("toggle"), "GAPS_WITH_MODE"),
        ],
    ),
    ("GAPS_WITH_MODE", &[(Word, "GAPS_END")]),
    ("GAPS_END", &[(Lit("px"), "GAPS_END"), (End, "INITIAL")]),
    (
        "LAYOUT",
        &[
            (Lit("default"), "INITIAL"),
            (Lit("stacked"), "INITIAL"),
            (Lit("stacking"), "INITIAL"),
            (Lit("tabbed"), "INITIAL"),
            (Lit("splitv"), "INITIAL"),
            (Lit("splith"), "INITIAL"),
            (Lit("toggle"), "LAYOUT_TOGGLE"),
        ],
    ),
    ("LAYOUT_TOGGLE", &[(End, "INITIAL"), (Str, "INITIAL")]),
    ("APPEND_LAYOUT", &[(Str, "INITIAL")]),
    (
        "WORKSPACE",
        &[
            (Lit("--no-auto-back-and-forth"), "WORKSPACE"),
            (Lit("next_on_output"), "INITIAL"),
            (Lit("prev_on_output"), "INITIAL"),
            (Lit("next"), "INITIAL"),
            (Lit("prev"), "INITIAL"),
            (Lit("back_and_forth"), "INITIAL"),
            (Lit("number"), "WORKSPACE_NUMBER"),
            (Str, "INITIAL"),
        ],
    ),
    ("WORKSPACE_NUMBER", &[(Str, "INITIAL")]),
    (
        "FOCUS",
        &[
            (Lit("left"), "INITIAL"),
            (Lit("right"), "INITIAL"),
            (Lit("up"), "INITIAL"),
            (Lit("down"), "INITIAL"),
            (Lit("prev"), "FOCUS_AUTO"),
            (Lit("next"), "FOCUS_AUTO"),
            (Lit("output"), "FOCUS_OUTPUT"),
            (Lit("tiling"), "INITIAL"),
            (Lit("floating"), "INITIAL"),
            (Lit("mode_toggle"), "INITIAL"),
            (Lit("parent"), "INITIAL"),
            (Lit("child"), "INITIAL"),
            (Lit("workspace"), "INITIAL"),
            (End, "INITIAL"),
        ],
    ),
    (
        "FOCUS_AUTO",
        &[(Lit("sibling"), "INITIAL"), (End, "INITIAL")],
    ),
    ("FOCUS_OUTPUT", &[(Word, "FOCUS_OUTPUT"), (End, "INITIAL")]),
    (
        "KILL",
        &[
            (Lit("window"), "INITIAL"),
            (Lit("client"), "INITIAL"),
            (End, "INITIAL"),
        ],
    ),
    (
        "FULLSCREEN",
        &[
            (Lit("disable"), "INITIAL"),
            (Lit("enable"), "FULLSCREEN_MODE"),
            (Lit("toggle"), "FULLSCREEN_MODE"),
            (Lit(""), "FULLSCREEN_COMPAT"),
        ],
    ),
    (
        "FULLSCREEN_MODE",
        &[(Lit("global"), "INITIAL"), (End, "INITIAL")],
    ),
    (
        "FULLSCREEN_COMPAT",
        &[(Lit("global"), "INITIAL"), (End, "INITIAL")],
    ),
    (
        "STICKY",
        &[
            (Lit("enable"), "INITIAL"),
            (Lit("disable"), "INITIAL"),
            (Lit("toggle"), "INITIAL"),
        ],
    ),
    (
        "SPLIT",
        &[
            (Lit("horizontal"), "INITIAL"),
            (Lit("vertical"), "INITIAL"),
            (Lit("toggle"), "INITIAL"),
            (Lit("v"), "INITIAL"),
            (Lit("h"), "INITIAL"),
            (Lit("t"), "INITIAL"),
        ],
    ),
    (
        "FLOATING",
        &[
            (Lit("enable"), "INITIAL"),
            (Lit("disable"), "INITIAL"),
            (Lit("toggle"), "INITIAL"),
        ],
    ),
    (
        "MARK",
        &[
            (Lit("--add"), "MARK"),
            (Lit("--replace"), "MARK"),
            (Lit("--toggle"), "MARK"),
            (Str, "INITIAL"),
        ],
    ),
    ("UNMARK", &[(End, "INITIAL"), (Str, "INITIAL")]),
    (
        "RESIZE",
        &[
            (Lit("grow"), "RESIZE_DIRECTION"),
            (Lit("shrink"), "RESIZE_DIRECTION"),
            (Lit("set"), "RESIZE_SET"),
        ],
    ),
    (
        "RESIZE_DIRECTION",
        &[
            (Lit("up"), "RESIZE_PX"),
            (Lit("down"), "RESIZE_PX"),
            (Lit("left"), "RESIZE_PX"),
            (Lit("right"), "RESIZE_PX"),
            (Lit("width"), "RESIZE_PX"),
            (Lit("height"), "RESIZE_PX"),
        ],
    ),
    ("RESIZE_PX", &[(Number, "RESIZE_TILING"), (End, "INITIAL")]),
    (
        "RESIZE_TILING",
        &[
            (Lit("px"), "RESIZE_TILING"),
            (Lit("or"), "RESIZE_TILING_OR"),
            (End, "INITIAL"),
        ],
    ),
    ("RESIZE_TILING_OR", &[(Number, "RESIZE_TILING_FINAL")]),
    (
        "RESIZE_TILING_FINAL",
        &[(Lit("ppt"), "INITIAL"), (End, "INITIAL")],
    ),
    (
        "RESIZE_SET",
        &[
            (Lit("height"), "RESIZE_HEIGHT_GET_NUMBER"),
            (Lit("width"), "RESIZE_SET"),
            (Number, "RESIZE_WIDTH"),
        ],
    ),
    (
        "RESIZE_WIDTH",
        &[
            (Lit("px"), "RESIZE_WIDTH"),
            (Lit("ppt"), "RESIZE_WIDTH"),
            (End, "INITIAL"),
            (Lit("height"), "RESIZE_HEIGHT_GET_NUMBER"),
            (Number, "RESIZE_HEIGHT"),
        ],
    ),
    ("RESIZE_HEIGHT_GET_NUMBER", &[(Number, "RESIZE_HEIGHT")]),
    (
        "RESIZE_HEIGHT",
        &[
            (Lit("px"), "RESIZE_HEIGHT"),
            (Lit("ppt"), "RESIZE_HEIGHT"),
            (End, "INITIAL"),
        ],
    ),
    ("RENAME", &[(Lit("workspace"), "RENAME_WORKSPACE")]),
    (
        "RENAME_WORKSPACE",
        &[
            (Lit("to"), "RENAME_WORKSPACE_LIKELY_TO"),
            (Word, "RENAME_WORKSPACE_TO"),
        ],
    ),
    (
        "RENAME_WORKSPACE_LIKELY_TO",
        &[
            (Lit("to "), "RENAME_WORKSPACE_LIKELY_TO_NEW_NAME"),
            (Word, "INITIAL"),
        ],
    ),
    (
        "RENAME_WORKSPACE_LIKELY_TO_NEW_NAME",
        &[(Str, "INITIAL"), (End, "INITIAL")],
    ),
    (
        "RENAME_WORKSPACE_TO",
        &[(Lit("to"), "RENAME_WORKSPACE_TO_NEW_NAME")],
    ),
    ("RENAME_WORKSPACE_TO_NEW_NAME", &[(Str, "INITIAL")]),
    (
        "MOVE",
        &[
            (Lit("window"), "MOVE"),
            (Lit("container"), "MOVE"),
            (Lit("to"), "MOVE"),
            (Lit("--no-auto-back-and-forth"), "MOVE"),
            (Lit("workspace"), "MOVE_WORKSPACE"),
            (Lit("output"), "MOVE_TO_OUTPUT"),
            (Lit("mark"), "MOVE_TO_MARK"),
            (Lit("scratchpad"), "INITIAL"),
            (Lit("left"), "MOVE_DIRECTION"),
            (Lit("right"), "MOVE_DIRECTION"),
            (Lit("up"), "MOVE_DIRECTION"),
            (Lit("down"), "MOVE_DIRECTION"),
            (Lit("position"), "MOVE_TO_POSITION"),
            (Lit("absolute"), "MOVE_TO_ABSOLUTE_POSITION"),
        ],
    ),
    (
        "MOVE_DIRECTION",
        &[(Number, "MOVE_DIRECTION_NUMBER"), (End, "INITIAL")],
    ),
    (
        "MOVE_DIRECTION_NUMBER",
        &[
            (Lit("px"), "INITIAL"),
            (Lit("ppt"), "INITIAL"),
            (End, "INITIAL"),
        ],
    ),
    (
        "MOVE_WORKSPACE",
        &[
            (Lit("to "), "MOVE_WORKSPACE_TO_OUTPUT"),
            (Lit("next_on_output"), "INITIAL"),
            (Lit("prev_on_output"), "INITIAL"),
            (Lit("next"), "INITIAL"),
            (Lit("prev"), "INITIAL"),
            (Lit("current"), "INITIAL"),
            (Lit("back_and_forth"), "INITIAL"),
            (Lit("number"), "MOVE_WORKSPACE_NUMBER"),
            (Str, "INITIAL"),
        ],
    ),
    ("MOVE_WORKSPACE_NUMBER", &[(Str, "INITIAL")]),
    (
        "MOVE_TO_OUTPUT",
        &[(Word, "MOVE_TO_OUTPUT"), (End, "INITIAL")],
    ),
    ("MOVE_TO_MARK", &[(Str, "INITIAL")]),
    (
        "MOVE_WORKSPACE_TO_OUTPUT",
        &[(Lit("output"), "MOVE_WORKSPACE_TO_OUTPUT_WORD")],
    ),
    (
        "MOVE_WORKSPACE_TO_OUTPUT_WORD",
        &[(Word, "MOVE_WORKSPACE_TO_OUTPUT_WORD"), (End, "INITIAL")],
    ),
    (
        "MOVE_TO_ABSOLUTE_POSITION",
        &[(Lit("position"), "MOVE_TO_POSITION")],
    ),
    (
        "MOVE_TO_POSITION",
        &[
            (Lit("center"), "INITIAL"),
            (Lit("mouse"), "INITIAL"),
            (Lit("cursor"), "INITIAL"),
            (Lit("pointer"), "INITIAL"),
            (Number, "MOVE_TO_POSITION_X"),
        ],
    ),
    (
        "MOVE_TO_POSITION_X",
        &[
            (Lit("px"), "MOVE_TO_POSITION_X"),
            (Lit("ppt"), "MOVE_TO_POSITION_X"),
            (Number, "MOVE_TO_POSITION_Y"),
        ],
    ),
    (
        "MOVE_TO_POSITION_Y",
        &[
            (Lit("px"), "INITIAL"),
            (Lit("ppt"), "INITIAL"),
            (End, "INITIAL"),
        ],
    ),
    ("MODE", &[(Str, "INITIAL")]),
    ("NOP", &[(Str, "INITIAL"), (End, "INITIAL")]),
    ("SCRATCHPAD", &[(Lit("show"), "INITIAL")]),
    (
        "SWAP",
        &[
            (Lit("container"), "SWAP"),
            (Lit("with"), "SWAP"),
            (Lit("id"), "SWAP_ARGUMENT"),
            (Lit("con_id"), "SWAP_ARGUMENT"),
            (Lit("mark"), "SWAP_ARGUMENT"),
        ],
    ),
    ("SWAP_ARGUMENT", &[(Str, "INITIAL")]),
    ("TITLE_FORMAT", &[(Str, "INITIAL")]),
    (
        "TITLE_WINDOW_ICON",
        &[
            (Lit("padding"), "TITLE_WINDOW_ICON_PADDING"),
            (Lit("toggle"), "TITLE_WINDOW_ICON_PADDING"),
            (Lit("1"), "INITIAL"),
            (Lit("yes"), "INITIAL"),
            (Lit("true"), "INITIAL"),
            (Lit("on"), "INITIAL"),
            (Lit("enable"), "INITIAL"),
            (Lit("active"), "INITIAL"),
            (Lit("0"), "INITIAL"),
            (Lit("no"), "INITIAL"),
            (Lit("false"), "INITIAL"),
            (Lit("off"), "INITIAL"),
            (Lit("disable"), "INITIAL"),
            (Lit("inactive"), "INITIAL"),
        ],
    ),
    (
        "TITLE_WINDOW_ICON_PADDING",
        &[
            (End, "INITIAL"),
            (Lit("px"), "INITIAL"),
            (Number, "TITLE_WINDOW_ICON_PADDING"),
        ],
    ),
    (
        "BAR",
        &[
            (Lit("hidden_state"), "BAR_HIDDEN_STATE"),
            (Lit("mode"), "BAR_MODE"),
        ],
    ),
    (
        "BAR_HIDDEN_STATE",
        &[
            (Lit("hide"), "BAR_HIDDEN_STATE_ID"),
            (Lit("show"), "BAR_HIDDEN_STATE_ID"),
            (Lit("toggle"), "BAR_HIDDEN_STATE_ID"),
        ],
    ),
    (
        "BAR_HIDDEN_STATE_ID",
        &[(Word, "BAR_HIDDEN_STATE_ID"), (End, "INITIAL")],
    ),
    (
        "BAR_MODE",
        &[
            (Lit("dock"), "BAR_MODE_ID"),
            (Lit("hide"), "BAR_MODE_ID"),
            (Lit("invisible"), "BAR_MODE_ID"),
            (Lit("toggle"), "BAR_MODE_ID"),
        ],
    ),
    ("BAR_MODE_ID", &[(Word, "BAR_MODE_ID"), (End, "INITIAL")]),
];

fn rules(state: &str) -> &'static [(Token, &'static str)] {
    GRAMMAR
        .iter()
        .find(|(name, _)| *name == state)
        .map(|(_, rules)| *rules)
        .expect("every state the grammar names is defined")
}

/// The initial command literals, excluding the criteria opener.
pub fn command_words() -> impl Iterator<Item = &'static str> {
    rules("INITIAL")
        .iter()
        .filter_map(|(token, _)| match token {
            Lit(word) if *word != "[" => Some(*word),
            _ => None,
        })
}

/// The leading configuration criteria, if the block has i3's syntax.
pub fn rule_criteria(text: &str) -> Option<Vec<Criterion<'_>>> {
    let bytes = text.strip_prefix('[')?.as_bytes();
    let mut at = 0;
    let mut criteria = Vec::new();
    loop {
        let rest = std::str::from_utf8(bytes.get(at..)?)
            .ok()?
            .trim_start_matches([' ', '\t', '\r', '\n']);
        at = bytes.len() - rest.len();
        if rest.starts_with(']') {
            return Some(criteria);
        }
        let start = at + 1;
        let (name, state) = rules("CRITERIA").iter().find_map(|(token, state)| {
            let Lit(name) = token else { return None };
            rest.as_bytes()
                .get(..name.len())
                .filter(|prefix| prefix.eq_ignore_ascii_case(name.as_bytes()))
                .map(|_| (*name, *state))
        })?;
        at += name.len();
        let value = if state == "CRITERIA" {
            None
        } else {
            skip_blanks(bytes, &mut at);
            if bytes.get(at) != Some(&b'=') {
                return None;
            }
            at += 1;
            skip_blanks(bytes, &mut at);
            let quoted = bytes.get(at) == Some(&b'"');
            let (value, _) = parse_string(bytes, &mut at, true)?;
            if quoted {
                if bytes.get(at) != Some(&b'"') {
                    return None;
                }
                at += 1;
            }
            let value = String::from_utf8(value).ok()?;
            if state == "CRITERION_FROM"
                && !["auto", "user"]
                    .iter()
                    .any(|word| value.eq_ignore_ascii_case(word))
            {
                return None;
            }
            Some(value)
        };
        criteria.push(Criterion {
            name,
            value,
            span: start..at + 1,
        });
    }
}

fn skip_blanks(bytes: &[u8], at: &mut usize) {
    while matches!(bytes.get(*at), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        *at += 1;
    }
}

fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// The end of a decimal number `strtol` reads at `at`, unless there is none
/// or it does not fit.
fn number(bytes: &[u8], at: usize) -> Option<usize> {
    let mut i = at;
    while i < bytes.len() && is_c_space(bytes[i]) {
        i += 1;
    }
    let negative = matches!(bytes.get(i), Some(b'-'));
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = i;
    let mut value: i128 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        value = (value * 10 + i128::from(bytes[i] - b'0')).min(i128::from(u64::MAX));
        i += 1;
    }
    if i == digits {
        return None;
    }
    let value = if negative { -value } else { value };
    if value > i128::from(i64::MAX) || value < i128::from(i64::MIN) {
        return None;
    }
    Some(i)
}

/// i3's `parse_string`: the text of a `word` or `string` at `*walk`, with
/// the offset of each of its bytes, or `None` when it is empty. As in i3,
/// an empty quoted text leaves `*walk` after its opening quote.
fn parse_string(bytes: &[u8], walk: &mut usize, as_word: bool) -> Option<(Vec<u8>, Vec<usize>)> {
    let mut beginning = *walk;
    if bytes.get(*walk) == Some(&b'"') {
        beginning += 1;
        *walk += 1;
        while *walk < bytes.len() && bytes[*walk] != b'"' {
            if bytes[*walk] == b'\\' && *walk + 1 < bytes.len() {
                *walk += 1;
            }
            *walk += 1;
        }
    } else if !as_word {
        while *walk < bytes.len() && !matches!(bytes[*walk], b';' | b',' | b'\r' | b'\n') {
            *walk += 1;
        }
    } else {
        while *walk < bytes.len()
            && !matches!(
                bytes[*walk],
                b' ' | b'\t' | b']' | b',' | b';' | b'\r' | b'\n'
            )
        {
            *walk += 1;
        }
    }
    if *walk == beginning {
        return None;
    }
    let mut text = Vec::with_capacity(*walk - beginning);
    let mut map = Vec::with_capacity(*walk - beginning);
    let mut i = beginning;
    while i < *walk {
        if bytes[i] == b'\\' && matches!(bytes.get(i + 1), Some(b'"' | b'\\')) {
            i += 1;
        }
        text.push(bytes[i]);
        map.push(i);
        i += 1;
    }
    Some((text, map))
}

/// The word at `at` for a message: up to a blank, `,` or `;`.
fn word_at(command: &str, at: usize) -> String {
    let bytes = command.as_bytes();
    let mut end = at;
    while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t' | b',' | b';' | b'\r' | b'\n') {
        end += 1;
    }
    String::from_utf8_lossy(&bytes[at..end]).into_owned()
}

/// Judges a command as i3 4.25.1's parser reads it.
pub fn judge(command: &str) -> Verdict {
    let bytes = command.as_bytes();
    let mut state = "INITIAL";
    let mut walk = 0;
    let mut piece = 0;
    let mut command_at = 0;
    // The command word of the command being read, as written.
    let mut word = String::new();
    // The `exec` texts, with their pieces.
    let mut execs: Vec<(ShellText, usize)> = Vec::new();
    // Set right after a quoted `exec` argument, until the next token.
    let mut after_quoted_exec = false;
    while walk <= bytes.len() {
        while walk < bytes.len() && matches!(bytes[walk], b' ' | b'\t' | b'\r' | b'\n') {
            walk += 1;
        }
        let mut handled = false;
        for &(token, next) in rules(state) {
            let quoted_exec = state == "EXEC" && token == Str && bytes.get(walk) == Some(&b'"');
            match token {
                Lit(literal) => {
                    let matches = bytes
                        .get(walk..walk + literal.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(literal.as_bytes()));
                    if !matches {
                        continue;
                    }
                    if state == "INITIAL" {
                        word = command[walk..walk + literal.len()].to_owned();
                        command_at = walk;
                    }
                    walk += literal.len();
                }
                Number => {
                    let Some(end) = number(bytes, walk) else {
                        continue;
                    };
                    walk = end;
                }
                Word | Str => {
                    let Some((text, map)) = parse_string(bytes, &mut walk, token == Word) else {
                        continue;
                    };
                    if state == "EXEC" {
                        execs.push((
                            ShellText {
                                text: String::from_utf8_lossy(&text).into_owned(),
                                map,
                            },
                            piece,
                        ));
                    }
                    if bytes.get(walk) == Some(&b'"') {
                        walk += 1;
                    }
                }
                End => {
                    if walk < bytes.len() && !matches!(bytes[walk], b',' | b';') {
                        continue;
                    }
                    if walk < bytes.len() {
                        piece += 1;
                    }
                    walk += 1;
                }
            }
            after_quoted_exec = quoted_exec;
            state = next;
            handled = true;
            break;
        }
        if handled {
            continue;
        }
        let unfinished = walk >= bytes.len() || matches!(bytes[walk], b',' | b';');
        let cause = if unfinished && state != "INITIAL" {
            Cause::Unfinished(word)
        } else {
            Cause::StopsAt(word_at(command, walk))
        };
        let codes = if after_quoted_exec {
            codes_after(command, walk, piece)
        } else {
            Vec::new()
        };
        return Verdict::Refused(Refusal {
            at: walk.min(bytes.len()),
            command_at: if state == "INITIAL" && !after_quoted_exec {
                walk.min(bytes.len())
            } else {
                command_at
            },
            piece,
            cause,
            codes,
        });
    }
    Verdict::Accepted(
        execs
            .iter()
            .flat_map(|(text, piece)| codes_in(text, *piece))
            .collect(),
    )
}

/// The field codes standing at `at` and after it, separated by blanks, up
/// to the first word that is not one or the end of the command.
fn codes_after(command: &str, mut at: usize, piece: usize) -> Vec<FieldCode> {
    let bytes = command.as_bytes();
    let mut codes = Vec::new();
    loop {
        let word = word_at(command, at);
        if !super::shell::is_field_code(&word) {
            break;
        }
        codes.push(FieldCode {
            code: word.clone(),
            range: at..at + word.len(),
            piece,
        });
        at += word.len();
        while at < bytes.len() && matches!(bytes[at], b' ' | b'\t') {
            at += 1;
        }
        if at >= bytes.len() {
            break;
        }
    }
    codes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_criteria_preserve_spans_and_enforce_from_values() {
        let block =
            r#"[ ClAsS = "Café \"Notes\"" floating_from = AUTO tiling_from="user" all] exec notes"#;
        let fields: Vec<_> = rule_criteria(block)
            .unwrap()
            .into_iter()
            .map(|item| (item.name, item.value, &block[item.span]))
            .collect();
        assert_eq!(
            fields,
            [
                (
                    "class",
                    Some("Café \"Notes\"".into()),
                    r#"ClAsS = "Café \"Notes\"""#
                ),
                ("floating_from", Some("AUTO".into()), "floating_from = AUTO"),
                ("tiling_from", Some("user".into()), r#"tiling_from="user""#),
                ("all", None, "all"),
            ]
        );
        for bad in [
            "title",
            "[title  notes]",
            r#"[title="notes]"#,
            "[floating_from=keyboard]",
            "[unsupported=notes]",
        ] {
            assert!(rule_criteria(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn refusal_offsets_distinguish_unknown_commands_and_trailing_exec_words() {
        for (input, tail, stopped) in [
            ("nop,  flotating enable", "flotating enable", "flotating"),
            (
                r#"nop;  exec "paperwork" %f"#,
                r#"exec "paperwork" %f"#,
                "%f",
            ),
        ] {
            let Verdict::Refused(refusal) = judge(input) else {
                panic!("accepted {input}");
            };
            assert_eq!(&input[refusal.command_at..], tail);
            assert!(input[refusal.at..].starts_with(stopped));
        }
        let words: Vec<_> = command_words().collect();
        assert!(words.contains(&"floating"));
        assert!(words.contains(&"exec"));
        assert!(!words.contains(&"["));
        assert!(!words.contains(&"include"));
    }

    #[test]
    fn every_state_the_grammar_names_exists() {
        for (_, rules) in GRAMMAR {
            for (_, next) in *rules {
                assert!(GRAMMAR.iter().any(|(name, _)| name == next), "{next}");
            }
        }
    }

    #[test]
    fn numbers_read_like_strtol() {
        assert_eq!(number(b"10px", 0), Some(2));
        assert_eq!(number(b"-3", 0), Some(2));
        assert_eq!(number(b"ten", 0), None);
        assert_eq!(number(b"99999999999999999999", 0), None);
    }

    #[test]
    fn strings_unescape_quotes_and_backslashes() {
        let mut walk = 0;
        let (text, map) = parse_string(br#""a \" b" c"#, &mut walk, false).unwrap();
        assert_eq!((text.as_slice(), walk), (&b"a \" b"[..], 7));
        assert_eq!(map, [1, 2, 4, 5, 6]);
        let mut walk = 0;
        assert_eq!(parse_string(br#""" x"#, &mut walk, false), None);
        assert_eq!(walk, 1);
    }
}
