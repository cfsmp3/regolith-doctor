//! sway 1.11's command lists, judged by their words.
//!
//! - The list is cut at every `;` and `,` outside quotes (a backslash
//!   keeps the next character); empty pieces are skipped.
//! - A piece may start with criteria only at the start of the list or
//!   after a `;`: after a `,` the bracket is part of the command word,
//!   which sway does not know. Criteria must be ones sway's reader takes:
//!   known attributes, values where one is needed, numbers where a number
//!   is needed, a closing bracket, and not empty. Regular expressions are
//!   not compiled.
//! - Each piece is split into words as sway splits them; the command word
//!   must be one sway takes at run time, compared without case. Words only
//!   the configuration reader takes, such as `include`, are unknown.
//! - The commands in [`JUDGED`] are checked word by word as their handlers
//!   check them, assuming every window, workspace, output, mark and
//!   scratchpad entry the command needs exists; any other command only has
//!   to exist.
//!
//! sway stops at the first refused piece: the pieces before it have run,
//! the rest never do, and nothing is shown.

use super::shell::ShellText;
use super::{
    Cause, Criterion, FieldCode, Refusal, URGENCY_WORDS, Verdict, codes_in,
    invalid_criterion_pattern, is_window_type,
};

/// The commands sway takes at run time: the runtime-only handlers and the
/// handlers it takes both in the configuration and at run time.
pub const RUNTIME_COMMANDS: [&str; 82] = [
    "allow_tearing",
    "assign",
    "bar",
    "bindcode",
    "bindgesture",
    "bindswitch",
    "bindsym",
    "border",
    "client.background",
    "client.focused",
    "client.focused_inactive",
    "client.focused_tab_title",
    "client.placeholder",
    "client.unfocused",
    "client.urgent",
    "create_output",
    "default_border",
    "default_floating_border",
    "exec",
    "exec_always",
    "exit",
    "floating",
    "floating_maximum_size",
    "floating_minimum_size",
    "floating_modifier",
    "focus",
    "focus_follows_mouse",
    "focus_on_window_activation",
    "focus_wrapping",
    "font",
    "for_window",
    "force_display_urgency_hint",
    "force_focus_wrapping",
    "fullscreen",
    "gaps",
    "hide_edge_borders",
    "inhibit_idle",
    "input",
    "kill",
    "layout",
    "mark",
    "max_render_time",
    "mode",
    "mouse_warping",
    "move",
    "new_float",
    "new_window",
    "no_focus",
    "nop",
    "opacity",
    "output",
    "popup_during_fullscreen",
    "reload",
    "rename",
    "resize",
    "scratchpad",
    "seat",
    "set",
    "shortcuts_inhibitor",
    "show_marks",
    "smart_borders",
    "smart_gaps",
    "split",
    "splith",
    "splitt",
    "splitv",
    "sticky",
    "swap",
    "tiling_drag",
    "tiling_drag_threshold",
    "title_align",
    "title_format",
    "titlebar_border_thickness",
    "titlebar_padding",
    "unbindcode",
    "unbindgesture",
    "unbindswitch",
    "unbindsym",
    "unmark",
    "urgent",
    "workspace",
    "workspace_auto_back_and_forth",
];

/// The commands whose words are checked as their handlers check them.
pub const JUDGED: [&str; 29] = [
    "nop",
    "reload",
    "exit",
    "kill",
    "exec",
    "exec_always",
    "focus",
    "move",
    "workspace",
    "swap",
    "resize",
    "gaps",
    "layout",
    "splith",
    "splitv",
    "splitt",
    "split",
    "floating",
    "fullscreen",
    "sticky",
    "border",
    "opacity",
    "urgent",
    "title_format",
    "mode",
    "mark",
    "unmark",
    "rename",
    "scratchpad",
];

/// What sway's `mode` command takes after a mode name.
const MODE_SUBCOMMANDS: [&str; 9] = [
    "bindcode",
    "bindgesture",
    "bindswitch",
    "bindsym",
    "set",
    "unbindcode",
    "unbindgesture",
    "unbindswitch",
    "unbindsym",
];

fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// sway's `argsep` on `bytes` from `start` with the delimiters `;` and
/// `,`: the piece, where the next search starts (none at the end of the
/// text) and the delimiter last met (`0` at the end of the text). A
/// delimiter at the very start of the search is skipped.
fn argsep(bytes: &[u8], mut start: usize) -> (std::ops::Range<usize>, Option<usize>, u8) {
    let mut end = start;
    let mut in_string = false;
    let mut in_char = false;
    let mut escaped = false;
    loop {
        let Some(interesting) =
            (end..bytes.len()).find(|&i| matches!(bytes[i], b';' | b',' | b'"' | b'\'' | b'\\'))
        else {
            return (start..bytes.len(), None, 0);
        };
        if escaped && interesting != end {
            escaped = false;
        }
        match bytes[interesting] {
            b'"' if !in_char && !escaped => {
                in_string = !in_string;
                end = interesting + 1;
            }
            b'\'' if !in_string && !escaped => {
                in_char = !in_char;
                end = interesting + 1;
            }
            b'\\' => {
                escaped = !escaped;
                end = interesting + 1;
            }
            delimiter if !in_string && !in_char && !escaped && matches!(delimiter, b';' | b',') => {
                if interesting > start {
                    return (start..interesting, Some(interesting + 1), delimiter);
                }
                start += 1;
                end = start;
            }
            _ => end += 1,
        }
    }
}

/// The nonempty pieces of a sway command chain, in execution order.
pub fn command_parts(command: &str) -> impl Iterator<Item = &str> {
    let mut start = Some(0);
    std::iter::from_fn(move || {
        let (range, next, _) = argsep(command.as_bytes(), start?);
        start = next;
        Some(command[range].trim())
    })
    .filter(|part| !part.is_empty())
}

/// sway's `split_args`: the words of a command, each as written (quotes
/// and backslashes kept). Blanks inside quotes or brackets do not split.
fn split_args(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut args = Vec::new();
    let mut in_token = false;
    let mut in_string = false;
    let mut in_char = false;
    let mut in_brackets = false;
    let mut escaped = false;
    let mut start = 0;
    let mut end = 0;
    while start < bytes.len() {
        if !in_token {
            while end < bytes.len() && is_c_space(bytes[end]) {
                end += 1;
            }
            start = end;
            in_token = true;
        }
        let c = bytes.get(end).copied().unwrap_or(0);
        if c == b'"' && !in_char && !escaped {
            in_string = !in_string;
        } else if c == b'\'' && !in_string && !escaped {
            in_char = !in_char;
        } else if c == b'[' && !in_string && !in_char && !in_brackets && !escaped {
            in_brackets = true;
        } else if c == b']' && !in_string && !in_char && in_brackets && !escaped {
            in_brackets = false;
        } else if c == b'\\' {
            escaped = !escaped;
        } else if c == 0 || (!in_string && !in_char && !in_brackets && !escaped && is_c_space(c)) {
            if end > start {
                args.push(start..end);
            }
            in_token = false;
            escaped = false;
            continue;
        }
        if c != b'\\' {
            escaped = false;
        }
        end += 1;
    }
    args
}

/// sway's `strip_quotes`: every quote that is not escaped and not inside
/// quotes of the other kind removed, with the offset of each byte kept.
fn strip_quotes(text: &[u8], offsets: &[usize]) -> (Vec<u8>, Vec<usize>) {
    let mut in_str = false;
    let mut in_chr = false;
    let mut escaped = false;
    let mut out = Vec::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (i, &c) in text.iter().enumerate() {
        if c == b'\'' && !in_str && !escaped {
            in_chr = !in_chr;
            continue;
        }
        if c == b'"' && !in_chr && !escaped {
            in_str = !in_str;
            continue;
        }
        if c == b'\\' {
            escaped = !escaped;
        } else {
            escaped = false;
        }
        out.push(c);
        map.push(offsets[i]);
    }
    (out, map)
}

/// One word of a piece, with the offset of each byte in the command.
#[derive(Debug, Clone)]
struct Arg {
    text: String,
    map: Vec<usize>,
}

impl Arg {
    fn eq(&self, word: &str) -> bool {
        self.text == word
    }

    fn eq_ci(&self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }
}

/// `strtol` in base 10: the end of the number, which is the start when
/// there is none.
fn strtol_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_c_space(bytes[i]) {
        i += 1;
    }
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits { 0 } else { i }
}

/// What follows a number `strtol` reads in `text`.
fn after_number(text: &str) -> &str {
    &text[strtol_end(text)..]
}

/// Whether `strtof` reads all of `text`.
fn whole_float(text: &str) -> bool {
    let t = text.trim_start_matches(|c: char| c.is_ascii() && is_c_space(c as u8));
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    if t.is_empty() {
        // strtof reads nothing and stops at the end: nothing is left over.
        return text.is_empty();
    }
    let lower = t.to_ascii_lowercase();
    if ["inf", "infinity", "nan"].contains(&lower.as_str()) {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("nan(") {
        return rest.strip_suffix(')').is_some_and(|inner| {
            inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
    }
    let bytes = lower.as_bytes();
    let (hex, mut i) = if lower.starts_with("0x") {
        (true, 2)
    } else {
        (false, 0)
    };
    let digit = |b: u8| {
        if hex {
            b.is_ascii_hexdigit()
        } else {
            b.is_ascii_digit()
        }
    };
    let mut mantissa = 0;
    while i < bytes.len() && digit(bytes[i]) {
        i += 1;
        mantissa += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && digit(bytes[i]) {
            i += 1;
            mantissa += 1;
        }
    }
    if mantissa == 0 {
        return false;
    }
    let exponent = if hex { b'p' } else { b'e' };
    if i < bytes.len() && bytes[i] == exponent {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > start {
            i = j;
        }
    }
    i == bytes.len()
}

/// `parse_movement_amount`: how many words an amount takes, or `None` when
/// its unit is invalid.
fn movement_amount(args: &[Arg]) -> Option<usize> {
    let first = &args[0].text;
    let rest = after_number(first);
    if !rest.is_empty() {
        return movement_unit(rest).then_some(1);
    }
    if args.len() == 1 || !movement_unit(&args[1].text) {
        return Some(1);
    }
    Some(2)
}

fn movement_unit(unit: &str) -> bool {
    ["px", "ppt", "default"]
        .iter()
        .any(|u| unit.eq_ignore_ascii_case(u))
}

fn expected(name: &str, kind: &str, wanted: usize, got: usize) -> String {
    format!(
        "Invalid {name} command (expected {kind}{wanted} argument{}, got {got})",
        if wanted == 1 { "" } else { "s" }
    )
}

fn at_least(name: &str, args: &[Arg], wanted: usize) -> Result<(), String> {
    if args.len() < wanted {
        return Err(expected(name, "at least ", wanted, args.len()));
    }
    Ok(())
}

fn exactly(name: &str, args: &[Arg], wanted: usize) -> Result<(), String> {
    if args.len() != wanted {
        return Err(expected(name, "", wanted, args.len()));
    }
    Ok(())
}

fn at_most(name: &str, args: &[Arg], wanted: usize) -> Result<(), String> {
    if args.len() > wanted {
        return Err(expected(name, "at most ", wanted, args.len()));
    }
    Ok(())
}

const SPECIAL_WORKSPACES: [&str; 7] = [
    "next",
    "prev",
    "next_on_output",
    "prev_on_output",
    "back_and_forth",
    "current",
    "number",
];

fn is_direction(word: &Arg) -> bool {
    ["left", "right", "up", "down"]
        .iter()
        .any(|d| word.eq_ci(d))
}

fn starts_with_digit(word: &Arg) -> bool {
    word.text.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

fn joined(args: &[Arg]) -> String {
    args.iter()
        .map(|a| a.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn focus(args: &[Arg]) -> Result<(), String> {
    let Some(first) = args.first() else {
        return Ok(());
    };
    if ["floating", "tiling", "mode_toggle"]
        .iter()
        .any(|w| first.eq(w))
    {
        return Ok(());
    }
    if first.eq("output") {
        if args.len() == 1 {
            return Err("Expected 'focus output <direction|name>'.".to_owned());
        }
        // An output name depends on the outputs connected.
        return Ok(());
    }
    if first.eq_ci("parent")
        || first.eq_ci("child")
        || is_direction(first)
        || first.eq_ci("next")
        || first.eq_ci("prev")
    {
        return Ok(());
    }
    Err(
        "Expected 'focus <direction|next|prev|parent|child|mode_toggle|floating|tiling>' or 'focus output <direction|name>'"
            .to_owned(),
    )
}

const MOVE_SYNTAX: &str = "Expected 'move <left|right|up|down> <[px] px>' or 'move [--no-auto-back-and-forth] <container|window> [to] workspace <name>' or 'move <container|window|workspace> [to] output <name|direction>' or 'move <container|window> [to] mark <mark>'";

fn move_position(args: &[Arg]) -> Result<(), String> {
    const SYNTAX: &str = "Expected 'move [absolute] position <x> [px] <y> [px]' or 'move [absolute] position center' or 'move position cursor|mouse|pointer'";
    let mut args = args;
    let absolute = args.first().is_some_and(|a| a.eq("absolute"));
    if absolute {
        args = &args[1..];
    }
    if args.is_empty() {
        return Err(SYNTAX.to_owned());
    }
    if args[0].eq("position") {
        args = &args[1..];
    }
    let Some(first) = args.first() else {
        return Err(SYNTAX.to_owned());
    };
    if first.eq("cursor") || first.eq("mouse") || first.eq("pointer") {
        return if absolute {
            Err(SYNTAX.to_owned())
        } else {
            Ok(())
        };
    }
    if first.eq("center") || args.len() < 2 {
        // Too few words is a plain failure, not a refusal.
        return Ok(());
    }
    let Some(used) = movement_amount(args) else {
        return Err("Invalid x position specified".to_owned());
    };
    let args = &args[used..];
    if args.is_empty() {
        return Ok(());
    }
    let used = movement_amount(args);
    if args.len() > used.unwrap_or(1) {
        return Err(SYNTAX.to_owned());
    }
    if used.is_none() {
        return Err("Invalid y position specified".to_owned());
    }
    Ok(())
}

fn move_command(args: &[Arg]) -> Result<(), String> {
    at_least("move", args, 1)?;
    if is_direction(&args[0]) {
        // A distance sway cannot read is a plain failure.
        return Ok(());
    }
    if args[0].eq_ci("workspace")
        && args.len() >= 2
        && (args[1].eq_ci("to") || args[1].eq_ci("output"))
    {
        let mut rest = &args[2..];
        if rest.is_empty() {
            return Err(expected("move workspace", "at least ", 1, 0));
        }
        if rest[0].eq_ci("output") {
            rest = &rest[1..];
        }
        if rest.is_empty() {
            return Err("Expected 'move workspace to [output] <output>'".to_owned());
        }
        return Ok(());
    }
    let mut rest = args;
    let no_auto = rest[0].eq_ci("--no-auto-back-and-forth");
    if no_auto {
        rest = &rest[1..];
    }
    if rest
        .first()
        .is_some_and(|a| a.eq_ci("window") || a.eq_ci("container"))
    {
        rest = &rest[1..];
    }
    if rest.first().is_some_and(|a| a.eq_ci("to")) {
        rest = &rest[1..];
    }
    let Some(first) = rest.first() else {
        return Err(MOVE_SYNTAX.to_owned());
    };
    if no_auto && !first.eq_ci("workspace") {
        return Err(MOVE_SYNTAX.to_owned());
    }
    if first.eq_ci("workspace") || first.eq_ci("output") || first.eq_ci("mark") {
        at_least("move container/window", rest, 2)?;
        if first.eq_ci("workspace") && rest[1].eq_ci("number") {
            if rest.len() < 3 {
                return Err(MOVE_SYNTAX.to_owned());
            }
            if !starts_with_digit(&rest[2]) {
                return Err(format!("Invalid workspace number '{}'", rest[2].text));
            }
        }
        return Ok(());
    }
    if first.eq_ci("scratchpad") {
        return Ok(());
    }
    if first.eq_ci("position")
        || (rest.len() > 1 && first.eq_ci("absolute") && rest[1].eq_ci("position"))
    {
        return move_position(rest);
    }
    Err(MOVE_SYNTAX.to_owned())
}

fn workspace(args: &[Arg]) -> Result<(), String> {
    at_least("workspace", args, 1)?;
    let output = args.iter().position(|a| a.eq_ci("output"));
    let gaps = args.iter().position(|a| a.eq_ci("gaps"));
    if output == Some(0) {
        return Err("Expected 'workspace <name> output <output>'".to_owned());
    }
    if let Some(at) = output {
        return at_least("workspace", args, at + 2);
    }
    if let Some(at) = gaps {
        const GAPS: &str = "Expected 'workspace <name> gaps inner|outer|horizontal|vertical|top|right|bottom|left <px>'";
        if at == 0 {
            return Err(GAPS.to_owned());
        }
        exactly("workspace", args, at + 3)?;
        if !after_number(&args[at + 2].text).is_empty() {
            // A failure, not a refusal.
            return Ok(());
        }
        let side = &args[at + 1];
        if ![
            "inner",
            "outer",
            "horizontal",
            "vertical",
            "top",
            "right",
            "bottom",
            "left",
        ]
        .iter()
        .any(|s| side.eq_ci(s))
        {
            return Err(GAPS.to_owned());
        }
        return Ok(());
    }
    let mut rest = args;
    while rest[0].eq_ci("--no-auto-back-and-forth") {
        rest = &rest[1..];
        at_least("workspace", rest, 1)?;
    }
    if rest[0].eq_ci("number") {
        if rest.len() < 2 {
            return Err("Expected workspace number".to_owned());
        }
        if !starts_with_digit(&rest[1]) {
            return Err(format!("Invalid workspace number '{}'", rest[1].text));
        }
    }
    Ok(())
}

fn swap(args: &[Arg]) -> Result<(), String> {
    const SYNTAX: &str = "Expected 'swap container with id|con_id|mark <arg>'";
    at_least("swap", args, 4)?;
    if !args[0].eq_ci("container") || !args[1].eq_ci("with") {
        return Err(SYNTAX.to_owned());
    }
    if !["id", "con_id", "mark"].iter().any(|k| args[2].eq_ci(k)) {
        return Err(SYNTAX.to_owned());
    }
    Ok(())
}

fn resize(args: &[Arg]) -> Result<(), String> {
    at_least("resize", args, 2)?;
    if args[0].eq_ci("set") {
        return resize_set(&args[1..]);
    }
    if args[0].eq_ci("grow") || args[0].eq_ci("shrink") {
        return resize_adjust(&args[1..]);
    }
    Err(
        "Expected 'resize <shrink|grow> <width|height|up|down|left|right> [<amount>] [px|ppt]'"
            .to_owned(),
    )
}

fn resize_set(args: &[Arg]) -> Result<(), String> {
    const USAGE: &str = "Expected 'resize set [width] <width> [px|ppt]' or 'resize set height <height> [px|ppt]' or 'resize set [width] <width> [px|ppt] [height] <height> [px|ppt]'";
    at_least("resize", args, 1)?;
    let mut args = args;
    if args.len() >= 2 && args[0].eq("width") && !args[1].eq("height") {
        args = &args[1..];
    }
    if !args[0].eq("height") {
        let used = movement_amount(args).ok_or(USAGE)?;
        args = &args[used..];
    }
    if !args.is_empty() {
        if args.len() >= 2 && args[0].eq("height") {
            args = &args[1..];
        }
        let used = movement_amount(args);
        if args.len() > used.unwrap_or(1) || used.is_none() {
            return Err(USAGE.to_owned());
        }
    }
    Ok(())
}

fn resize_adjust(args: &[Arg]) -> Result<(), String> {
    const USAGE: &str =
        "Expected 'resize grow|shrink <direction> [<amount> px|ppt [or <amount> px|ppt]]'";
    let axis = [
        "width",
        "horizontal",
        "height",
        "vertical",
        "up",
        "down",
        "left",
        "right",
    ];
    if !axis.iter().any(|a| args[0].eq_ci(a)) {
        return Err(USAGE.to_owned());
    }
    let mut args = &args[1..];
    if !args.is_empty() {
        let used = movement_amount(args).ok_or(USAGE)?;
        args = &args[used..];
    }
    if !args.is_empty() {
        if !args[0].eq("or") {
            return Err(USAGE.to_owned());
        }
        args = &args[1..];
    }
    if !args.is_empty() {
        let used = movement_amount(args);
        if args.len() > used.unwrap_or(1) || used.is_none() {
            return Err(USAGE.to_owned());
        }
    }
    Ok(())
}

fn gaps(args: &[Arg]) -> Result<(), String> {
    const RUNTIME: &str = "'gaps inner|outer|horizontal|vertical|top|right|bottom|left current|all set|plus|minus|toggle <px>'";
    const DEFAULTS: &str = "'gaps inner|outer|horizontal|vertical|top|right|bottom|left <px>'";
    const SIDES: [&str; 8] = [
        "inner",
        "outer",
        "horizontal",
        "vertical",
        "top",
        "right",
        "bottom",
        "left",
    ];
    at_least("gaps", args, 2)?;
    let amount_ok = |a: &Arg| {
        let rest = after_number(&a.text);
        rest.is_empty() || rest.eq_ignore_ascii_case("px")
    };
    match args.len() {
        2 => {
            exactly("gaps", args, 2)?;
            if !amount_ok(&args[1]) || !SIDES.iter().any(|s| args[0].eq_ci(s)) {
                return Err(format!("Expected {DEFAULTS}"));
            }
            Ok(())
        }
        4 => {
            let wanted = format!("Expected {RUNTIME}");
            if !SIDES.iter().any(|s| args[0].eq_ci(s))
                || !(args[1].eq_ci("current") || args[1].eq_ci("all"))
                || !["set", "plus", "minus", "toggle"]
                    .iter()
                    .any(|o| args[2].eq_ci(o))
                || !amount_ok(&args[3])
            {
                return Err(wanted);
            }
            Ok(())
        }
        _ => Err(format!("Expected {RUNTIME} or {DEFAULTS}")),
    }
}

fn layout(args: &[Arg]) -> Result<(), String> {
    const SYNTAX: &str = "Expected 'layout default|tabbed|stacking|splitv|splith' or 'layout toggle [split|all]' or 'layout toggle [split|tabbed|stacking|splitv|splith] [split|tabbed|stacking|splitv|splith]...'";
    at_least("layout", args, 1)?;
    let named = |a: &Arg| {
        ["splith", "splitv", "tabbed", "stacking"]
            .iter()
            .any(|l| a.eq_ci(l))
    };
    // `default` takes the remembered split layout, which depends on the
    // container: never a refusal of the words.
    if named(&args[0]) || args[0].eq_ci("default") {
        return Ok(());
    }
    if args[0].eq_ci("toggle") {
        return match args.len() {
            1 => Ok(()),
            2 if args[1].eq_ci("split") || args[1].eq_ci("all") => Ok(()),
            2 => Err(SYNTAX.to_owned()),
            _ if args[1..].iter().any(|a| named(a) || a.eq("split")) => Ok(()),
            _ => Err(SYNTAX.to_owned()),
        };
    }
    Err(SYNTAX.to_owned())
}

fn split(args: &[Arg]) -> Result<(), String> {
    // Any word sway does not know is a plain failure.
    exactly("split", args, 1)
}

fn border(args: &[Arg]) -> Result<(), String> {
    at_least("border", args, 1)?;
    if ["none", "normal", "pixel", "csd", "toggle"]
        .iter()
        .any(|b| args[0].eq(b))
    {
        return Ok(());
    }
    Err("Expected 'border <none|normal|pixel|csd|toggle>' or 'border pixel <px>'".to_owned())
}

fn opacity(args: &[Arg]) -> Result<(), String> {
    at_least("opacity", args, 1)?;
    let value = if args.len() == 1 { &args[0] } else { &args[1] };
    if !whole_float(&value.text) {
        return Err("opacity float invalid".to_owned());
    }
    if args.len() > 1 && !["plus", "minus", "set"].iter().any(|w| args[0].eq_ci(w)) {
        return Err(format!("Expected: set|plus|minus <0..1>: {}", args[0].text));
    }
    Ok(())
}

fn mode(args: &[Arg], modes: &[String]) -> Result<(), String> {
    at_least("mode", args, 1)?;
    let mut args = args;
    if args[0].eq("--pango_markup") {
        args = &args[1..];
        if args.is_empty() {
            // A failure, not a refusal.
            return Ok(());
        }
    }
    let (name, _) = strip_quotes(args[0].text.as_bytes(), &args[0].map);
    let name = String::from_utf8_lossy(&name).into_owned();
    if args.len() == 1 {
        if name != "default" && !modes.contains(&name) {
            return Err(format!("Unknown mode `{name}'"));
        }
        return Ok(());
    }
    let sub = &args[1];
    if !MODE_SUBCOMMANDS.iter().any(|s| sub.eq_ci(s)) {
        return Err(format!("Unknown/invalid command '{}'", sub.text));
    }
    Ok(())
}

fn mark(args: &[Arg]) -> Result<(), String> {
    at_least("mark", args, 1)?;
    let mut args = args;
    while let Some(first) = args.first().filter(|a| a.text.starts_with("--")) {
        if !["--add", "--replace", "--toggle"]
            .iter()
            .any(|f| first.eq(f))
        {
            return Err(format!("Unrecognized argument '{}'", first.text));
        }
        args = &args[1..];
    }
    if args.is_empty() {
        return Err("Expected '[--add|--replace] [--toggle] <identifier>'".to_owned());
    }
    Ok(())
}

fn rename(args: &[Arg]) -> Result<(), String> {
    const SYNTAX: &str =
        "Expected 'rename workspace <old_name> to <new_name>' or 'rename workspace to <new_name>'";
    at_least("rename", args, 3)?;
    if !args[0].eq_ci("workspace") {
        return Err(SYNTAX.to_owned());
    }
    let mut at = 1;
    if args[1].eq_ci("to") {
        // `rename workspace to <name>` renames the current workspace.
    } else if args[1].eq_ci("number") {
        if !starts_with_digit(&args[2]) {
            return Err(format!("Invalid workspace number '{}'", args[2].text));
        }
        while at < args.len() && !args[at].eq_ci("to") {
            at += 1;
        }
    } else {
        while at < args.len() && !args[at].eq_ci("to") {
            at += 1;
        }
    }
    at += 1;
    if at >= args.len() {
        return Err(SYNTAX.to_owned());
    }
    let new_name = joined(&args[at..]);
    if SPECIAL_WORKSPACES
        .iter()
        .any(|s| new_name.eq_ignore_ascii_case(s))
    {
        return Err(format!(
            "Cannot use special workspace name '{}'",
            args[at].text
        ));
    }
    Ok(())
}

fn scratchpad(args: &[Arg]) -> Result<(), String> {
    exactly("scratchpad", args, 1)?;
    if !args[0].eq("show") {
        return Err("Expected 'scratchpad show'".to_owned());
    }
    Ok(())
}

fn exec(name: &str, args: &[Arg]) -> Result<(), String> {
    at_least(name, args, 1)?;
    if args[0].eq("--no-startup-id") {
        at_least("--no-startup-id", &args[1..], 1)?;
    }
    Ok(())
}

/// The word checks of one command: `Err` with sway's reason when the words
/// are refused.
fn check(command: &str, args: &[Arg], modes: &[String]) -> Result<(), String> {
    match command {
        "nop" | "kill" | "unmark" => Ok(()),
        "reload" => exactly("reload", args, 0),
        "exit" => exactly("exit", args, 0),
        "exec" | "exec_always" => exec(command, args),
        "focus" => focus(args),
        "move" => move_command(args),
        "workspace" => workspace(args),
        "swap" => swap(args),
        "resize" => resize(args),
        "gaps" => gaps(args),
        "layout" => layout(args),
        "splith" | "splitv" | "splitt" => exactly(command, args, 0),
        "split" => split(args),
        "floating" => exactly("floating", args, 1),
        "fullscreen" => at_most("fullscreen", args, 2),
        "sticky" => exactly("sticky", args, 1),
        "border" => border(args),
        "opacity" => opacity(args),
        "urgent" => exactly("urgent", args, 1),
        "title_format" => at_least("title_format", args, 1),
        "mode" => mode(args, modes),
        "mark" => mark(args),
        "rename" => rename(args),
        "scratchpad" => scratchpad(args),
        _ => Ok(()),
    }
}

/// The text an `exec` piece hands to the shell: the words after the
/// command word and a leading `--no-startup-id`; a single quoted word
/// loses its quotes, several are joined with single blanks.
fn exec_text(args: &[Arg]) -> Option<ShellText> {
    let mut args = args;
    if args.first().is_some_and(|a| a.eq("--no-startup-id")) {
        args = &args[1..];
    }
    let first = args.first()?;
    if args.len() == 1 && (first.text.starts_with('"') || first.text.starts_with('\'')) {
        let (text, map) = strip_quotes(first.text.as_bytes(), &first.map);
        return Some(ShellText {
            text: String::from_utf8_lossy(&text).into_owned(),
            map,
        });
    }
    let mut text = String::new();
    let mut map = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            text.push(' ');
            map.push(arg.map.first().map_or(0, |&m| m.saturating_sub(1)));
        }
        text.push_str(&arg.text);
        map.extend_from_slice(&arg.map);
    }
    Some(ShellText { text, map })
}

/// sway's criteria reader at `at`: the length of the criteria, or sway's
/// reason for refusing them.
fn criteria(bytes: &[u8], at: usize) -> Result<usize, String> {
    let mut empty = true;
    let length = read_criteria(bytes, at, |item| {
        empty &= criterion(item.name, item.value.as_deref())?;
        Ok(())
    })?;
    if empty {
        return Err("Criteria is empty".to_owned());
    }
    Ok(length)
}

/// Reads the leading block of a window rule. Configuration loading checks
/// the criterion patterns that the runtime command model leaves opaque.
pub fn rule_criteria(text: &str) -> Option<(usize, Vec<Criterion<'_>>)> {
    let mut items = Vec::new();
    let mut empty = true;
    let length = read_criteria(text.as_bytes(), 0, |item| {
        empty &= criterion(item.name, item.value.as_deref())?;
        if PATTERNS.contains(&item.name)
            && item.value.as_deref().is_some_and(invalid_criterion_pattern)
        {
            return Err("Invalid criterion pattern".to_owned());
        }
        items.push(item);
        Ok(())
    })
    .ok()?;
    (!empty).then_some((length, items))
}

fn read_criteria<'a>(
    bytes: &'a [u8],
    at: usize,
    mut visit: impl FnMut(Criterion<'a>) -> Result<(), String>,
) -> Result<usize, String> {
    let mut head = at;
    let skip_spaces = |head: &mut usize| {
        while bytes.get(*head) == Some(&b' ') {
            *head += 1;
        }
    };
    skip_spaces(&mut head);
    if bytes.get(head) != Some(&b'[') {
        return Err("No criteria".to_owned());
    }
    head += 1;
    while head < bytes.len() && bytes[head] != b']' {
        skip_spaces(&mut head);
        let name_start = head;
        while head < bytes.len() && (bytes[head].is_ascii_lowercase() || bytes[head] == b'_') {
            head += 1;
        }
        let name_end = head;
        let name = std::str::from_utf8(&bytes[name_start..name_end]).expect("ASCII criterion name");
        skip_spaces(&mut head);
        let mut value: Option<String> = None;
        if bytes.get(head) == Some(&b'=') {
            head += 1;
            skip_spaces(&mut head);
            let quoted = bytes.get(head) == Some(&b'"');
            if quoted {
                head += 1;
            }
            let value_start = head;
            if quoted {
                while head < bytes.len() && (bytes[head] != b'"' || bytes[head - 1] == b'\\') {
                    head += 1;
                }
                if head >= bytes.len() {
                    return Err("Quote mismatch in criteria".to_owned());
                }
            } else {
                while head < bytes.len() && bytes[head] != b' ' && bytes[head] != b']' {
                    head += 1;
                }
            }
            let raw = String::from_utf8_lossy(&bytes[value_start..head]).into_owned();
            value = Some(raw.replace("\\\"", "\""));
            if quoted {
                head += 1;
            }
        }
        let end = if value.is_some() { head } else { name_end };
        visit(Criterion {
            name,
            value,
            span: name_start..end,
        })?;
        skip_spaces(&mut head);
    }
    if bytes.get(head) != Some(&b']') {
        return Err("No closing brace found in criteria".to_owned());
    }
    Ok(head + 1 - at)
}

const PATTERNS: [&str; 11] = [
    "app_id",
    "con_mark",
    "class",
    "instance",
    "window_role",
    "shell",
    "title",
    "workspace",
    "sandbox_engine",
    "sandbox_app_id",
    "sandbox_instance_id",
];

/// One criterion: whether it leaves the criteria empty, or sway's reason
/// for refusing it.
fn criterion(name: &str, value: Option<&str>) -> Result<bool, String> {
    const NUMBERS: [&str; 3] = ["con_id", "id", "pid"];
    const FLAGS: [&str; 3] = ["all", "floating", "tiling"];
    let known = PATTERNS.contains(&name)
        || NUMBERS.contains(&name)
        || FLAGS.contains(&name)
        || name == "window_type"
        || name == "urgent";
    if !known {
        return Err(format!("Token '{name}' is not recognized"));
    }
    if FLAGS.contains(&name) {
        return Ok(false);
    }
    let Some(value) = value else {
        return Err(format!("Token '{name}' requires a value"));
    };
    if PATTERNS.contains(&name) {
        return Ok(false);
    }
    if name == "con_id" && value == "__focused__" {
        // Empty only while nothing is focused.
        return Ok(false);
    }
    if NUMBERS.contains(&name) {
        if strtol_end(value) != value.len() {
            return Err(format!(
                "The value for '{name}' should be {}numeric",
                if name == "con_id" {
                    "'__focused__' or "
                } else {
                    ""
                }
            ));
        }
        // Zero, or no number at all, sets nothing.
        return Ok(value.bytes().filter(u8::is_ascii_digit).all(|b| b == b'0'));
    }
    if name == "urgent" {
        if !URGENCY_WORDS.contains(&value) {
            return Err(
                "The value for 'urgent' must be 'first', 'last', 'latest', 'newest', 'oldest' or 'recent'"
                    .to_owned(),
            );
        }
        return Ok(false);
    }
    // window_type: an unknown type matches nothing and counts as empty.
    Ok(!is_window_type(value))
}

/// The piece starting at `start`, blanks around it removed, for a message.
fn piece_text(command: &str, start: usize, end: usize) -> String {
    command[start..end].trim().to_owned()
}

fn command_start(bytes: &[u8], start: usize) -> usize {
    start
        + bytes[start..]
            .iter()
            .take_while(|&&b| is_c_space(b))
            .count()
}

/// The first command in a later mouse-binding list that still acts on the
/// clicked window if the build carries that window across semicolons.
pub fn clicked_window_command(command: &str) -> Option<String> {
    let bytes = command.as_bytes();
    let mut head = Some(0);
    let mut delimiter = b';';
    let mut later = false;
    let mut scoped = false;
    while let Some(at) = head {
        let mut start = command_start(bytes, at);
        if delimiter == b';' {
            scoped = bytes.get(start) == Some(&b'[');
            if scoped {
                start = command_start(bytes, start + criteria(bytes, start).ok()?);
            }
        }
        let (range, next, matched) = argsep(bytes, start);
        if later && !scoped {
            let piece = &command[range];
            let words = split_args(piece.as_bytes());
            if let Some(name) = words.first() {
                let name = piece[name.clone()].to_ascii_lowercase();
                let arg = words
                    .get(1)
                    .map(|word| super::super::lines::strip_quotes(&piece[word.clone()]));
                let targets_view = match name.as_str() {
                    "focus" => !arg.is_some_and(|a| a.eq_ignore_ascii_case("output")),
                    "scratchpad" => {
                        words.len() == 2 && arg.is_some_and(|a| a.eq_ignore_ascii_case("show"))
                    }
                    "allow_tearing"
                    | "border"
                    | "floating"
                    | "fullscreen"
                    | "inhibit_idle"
                    | "kill"
                    | "layout"
                    | "mark"
                    | "max_render_time"
                    | "move"
                    | "opacity"
                    | "resize"
                    | "shortcuts_inhibitor"
                    | "split"
                    | "splith"
                    | "splitt"
                    | "splitv"
                    | "sticky"
                    | "swap"
                    | "title_format"
                    | "unmark"
                    | "urgent" => true,
                    _ => false,
                };
                if targets_view {
                    return Some(name);
                }
            }
        }
        later |= matched == b';';
        delimiter = matched;
        head = next;
    }
    None
}

#[cfg(test)]
#[test]
fn clicked_window_uses_later_lists_and_their_own_criteria() {
    for (command, expected) in [
        (
            "focus parent; floating toggle; focus child",
            Some("floating"),
        ),
        (r#"[app_id="x; y"] focus; border toggle"#, Some("border")),
        (r#"nop; [title="x; y"] nop, move left; kill"#, Some("kill")),
        (r#"nop; [title="x"] nop, move left"#, None),
        (
            r#"exec "one; fullscreen"; nop, sticky toggle"#,
            Some("sticky"),
        ),
        (r"exec echo \;fullscreen", None),
        (
            "focus; focus output left, scratchpad show",
            Some("scratchpad"),
        ),
        ("focus; scratchpad move, focus output left", None),
        ("fullscreen, opacity 0.5", None),
        ("nop; fullscreenish", None),
    ] {
        assert_eq!(
            clicked_window_command(command).as_deref(),
            expected,
            "{command}"
        );
    }
}

/// Judges a command list as sway 1.11 reads it at the key press.
pub fn judge(command: &str, modes: &[String]) -> Verdict {
    let bytes = command.as_bytes();
    let mut head = Some(0);
    let mut matched = b';';
    let mut piece = 0;
    let mut codes: Vec<FieldCode> = Vec::new();
    while let Some(head_start) = head {
        let mut at = command_start(bytes, head_start);
        let piece_start = at;
        if matched == b';' && bytes.get(at) == Some(&b'[') {
            match criteria(bytes, at) {
                Ok(length) => {
                    at = command_start(bytes, at + length);
                }
                Err(reason) => {
                    let (range, _, _) = argsep(bytes, at);
                    return refused(command, piece_start, range.end, piece_start, piece, reason);
                }
            }
        }
        let (range, next, delimiter) = argsep(bytes, at);
        matched = delimiter;
        head = next;
        let mut start = range.start;
        while start < range.end && is_c_space(bytes[start]) {
            start += 1;
        }
        let this_piece = piece;
        if next.is_some() {
            piece += 1;
        }
        if start == range.end {
            continue;
        }
        let words: Vec<Arg> = split_args(&bytes[start..range.end])
            .into_iter()
            .map(|w| Arg {
                text: command[start + w.start..start + w.end].to_owned(),
                map: (start + w.start..start + w.end).collect(),
            })
            .collect();
        let Some((name, args)) = words.split_first() else {
            continue;
        };
        let keeps_quotes = ["exec", "exec_always", "mode"].contains(&name.text.as_str());
        let args: Vec<Arg> = args
            .iter()
            .map(|a| {
                if !keeps_quotes && (a.text.starts_with('"') || a.text.starts_with('\'')) {
                    let (text, map) = strip_quotes(a.text.as_bytes(), &a.map);
                    Arg {
                        text: String::from_utf8_lossy(&text).into_owned(),
                        map,
                    }
                } else {
                    a.clone()
                }
            })
            .collect();
        let lower = name.text.to_ascii_lowercase();
        if !RUNTIME_COMMANDS.contains(&lower.as_str()) {
            return refused(
                command,
                piece_start,
                range.end,
                start,
                this_piece,
                format!("Unknown/invalid command '{}'", name.text),
            );
        }
        if let Err(reason) = check(&lower, &args, modes) {
            return refused(command, piece_start, range.end, start, this_piece, reason);
        }
        if lower == "exec" || lower == "exec_always" {
            if let Some(text) = exec_text(&args) {
                codes.extend(codes_in(&text, this_piece));
            }
        }
    }
    Verdict::Accepted(codes)
}

fn refused(
    command: &str,
    start: usize,
    end: usize,
    command_at: usize,
    piece: usize,
    reason: String,
) -> Verdict {
    Verdict::Refused(Refusal {
        at: start,
        command_at,
        piece,
        cause: Cause::Piece {
            text: piece_text(command, start, end),
            reason,
        },
        codes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_parts_skip_empty_pieces_and_keep_quoted_separators() {
        let command = r#"; , nop "one,two;three" , exec echo 'a;b,c'; ; focus next,"#;
        assert_eq!(
            command_parts(command).collect::<Vec<_>>(),
            [r#"nop "one,two;three""#, "exec echo 'a;b,c'", "focus next"]
        );
        assert_eq!(command_parts(" , ; ").next(), None);
    }

    #[test]
    fn window_rule_criteria_keep_byte_spans_and_check_load_time_patterns() {
        let input = r#"[title = "État \"Ouvert\"" all window_type=TOOLTIP urgent=recent] nop"#;
        let (end, fields) = rule_criteria(input).unwrap();
        assert_eq!(&input[end..], " nop");
        assert_eq!(
            &input[fields[0].span.clone()],
            r#"title = "État \"Ouvert\"""#
        );
        assert_eq!(fields[0].value.as_deref(), Some("État \"Ouvert\""));
        assert_eq!(&input[fields[1].span.clone()], "all");
        assert_eq!(fields[1].value, None);
        for word in ["latest", "newest", "last", "recent", "oldest", "first"] {
            assert!(rule_criteria(&format!("[urgent={word}]")).is_some());
        }
        for bad in [
            r#"[title="("]"#,
            "[]",
            "[window_type=ornament]",
            "[urgent=RECENT]",
            "[id=letter]",
            "[con_id=letter]",
        ] {
            assert!(rule_criteria(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn criterion_reader_stops_at_a_visitor_error() {
        let mut visited = Vec::new();
        let result = read_criteria(b"[title=invoice all class=paperwork]", 0, |item| {
            visited.push(item.name);
            if item.name == "all" {
                Err("stop at flag".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err("stop at flag".into()));
        assert_eq!(visited, ["title", "all"]);
    }

    #[test]
    fn refusal_command_offset_identifies_criteria_unknown_words_and_bad_arguments() {
        for (input, refused) in [
            ("nop;   [bogus=2] focus", "[bogus=2] focus"),
            ("nop,   flotating enable", "flotating enable"),
            ("nop;   [all] floating", "floating"),
        ] {
            let Verdict::Refused(refusal) = judge(input, &[]) else {
                panic!("accepted {input}");
            };
            assert_eq!(&input[refusal.command_at..], refused);
        }
    }

    fn words(text: &str) -> Vec<&str> {
        split_args(text.as_bytes())
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn the_runtime_command_list_is_sorted_and_holds_the_judged_ones() {
        let mut sorted = RUNTIME_COMMANDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, RUNTIME_COMMANDS);
        for command in JUDGED {
            assert!(RUNTIME_COMMANDS.contains(&command), "{command}");
        }
        assert!(!RUNTIME_COMMANDS.contains(&"include"));
    }

    #[test]
    fn arguments_split_like_sway_at_run_time() {
        assert_eq!(
            words(r#"exec "a b" c\ d 'e f' [x="y z"] g"#),
            ["exec", "\"a b\"", "c\\ d", "'e f'", "[x=\"y z\"]", "g"]
        );
        let (text, _) = strip_quotes(br#""a 'b'" c"#, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(text, b"a 'b' c");
    }

    #[test]
    fn the_list_splits_outside_quotes() {
        let b = br#"exec "a;b", nop"#;
        let (range, next, matched) = argsep(b, 0);
        assert_eq!((range, next, matched), (0..10, Some(11), b','));
        assert_eq!(argsep(b, 11), (11..15, None, 0));
        assert_eq!(argsep(b",,x", 0), (2..3, None, 0));
    }

    #[test]
    fn criteria_follow_sways_reader() {
        assert_eq!(criteria(br#"[class="x"] focus"#, 0), Ok(11));
        assert_eq!(
            criteria(br#"[clas="x"] focus"#, 0),
            Err("Token 'clas' is not recognized".to_owned())
        );
        assert_eq!(
            criteria(br#"[class="x" focus"#, 0),
            Err("Token 'focus' is not recognized".to_owned())
        );
        assert!(criteria(br#"[con_id="__focused__"]"#, 0).is_ok());
        assert_eq!(
            criteria(br"[con_id=0]", 0),
            Err("Criteria is empty".to_owned())
        );
        assert!(criteria(br"[con_id=x1]", 0).is_err());
        assert!(criteria(br"[title]", 0).is_err());
        assert!(criteria(br"[floating]", 0).is_ok());
        assert!(criteria(br"[urgent=soon]", 0).is_err());
        assert_eq!(
            criteria(br#"[title="a"#, 0),
            Err("Quote mismatch in criteria".to_owned())
        );
    }

    #[test]
    fn floats_read_like_strtof() {
        for good in ["0.5", "1", ".5", "1e-1", "0x1p-1", "inf", "NaN", " 1"] {
            assert!(whole_float(good), "{good}");
        }
        for bad in ["0.5x", "e1", ".", "half"] {
            assert!(!whole_float(bad), "{bad}");
        }
    }
}
