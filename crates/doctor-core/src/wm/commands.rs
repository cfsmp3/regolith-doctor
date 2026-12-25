//! Binding commands read the way each window manager reads them when the
//! key is pressed.
//!
//! - [`i3`]: i3 4.25.1's command parser, a table of states walked over the
//!   text exactly as i3 walks it. i3 refuses a text, and shows its error
//!   bar, exactly when the parser stops; the commands before that point
//!   have already run.
//! - [`sway`]: sway 1.11's command list: the split at `;` and `,`, the
//!   criteria allowed at the start of the list and after a `;`, the command
//!   words sway takes at run time, and the word checks of the handlers in
//!   [`sway::JUDGED`]. Only refusals caused by the words count: what sway
//!   would refuse for want of a window, workspace, output, mark or
//!   scratchpad entry is never reported.
//! - [`shell`]: the words the shell makes of an `exec` text, for the
//!   desktop-entry field codes a program would receive as literal text.

pub mod i3;
pub mod shell;
pub mod sway;

mod pattern;
pub use pattern::invalid_criterion_pattern;

use std::ops::Range;

use super::Wm;

/// A desktop-entry field code the program receives as a word of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldCode {
    /// The code, such as `%U`.
    pub code: String,
    /// Its bytes in the command.
    pub range: Range<usize>,
    /// The piece of the command list it is in, counted from 0: pieces are
    /// separated by `;` and `,`.
    pub piece: usize,
}

/// Why a window manager refuses a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// i3's parser stops at this word.
    StopsAt(String),
    /// i3's parser runs out of text inside this command, which is left
    /// unfinished (the command word as written; `[` for criteria).
    Unfinished(String),
    /// sway turns this piece down, as split, for this reason.
    Piece {
        /// The piece as the split produced it, blanks around it removed.
        text: String,
        /// sway's reason, in its words.
        reason: String,
    },
}

/// A refused command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Where the refusal is: the byte offset in the command.
    pub at: usize,
    /// Where the refused command word starts, after any leading criteria.
    pub command_at: usize,
    /// The piece it is in, counted from 0.
    pub piece: usize,
    /// What is refused.
    pub cause: Cause,
    /// For i3, the field codes standing right after the closing quote of
    /// a quoted `exec` argument where the parser stops (empty otherwise).
    pub codes: Vec<FieldCode>,
}

/// A criterion as read from a window rule, with its spelling's byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Criterion<'a> {
    /// Attribute name.
    pub name: &'a str,
    /// Decoded value, absent for a flag.
    pub value: Option<String>,
    /// Bytes of this criterion in the criteria block.
    pub span: Range<usize>,
}

/// The X11 window types recognised by i3 and sway.
pub fn is_window_type(value: &str) -> bool {
    [
        "normal",
        "dialog",
        "utility",
        "toolbar",
        "splash",
        "menu",
        "dropdown_menu",
        "popup_menu",
        "tooltip",
        "notification",
    ]
    .iter()
    .any(|kind| value.eq_ignore_ascii_case(kind))
}

/// The words accepted by an urgency criterion.
pub const URGENCY_WORDS: [&str; 6] = ["latest", "newest", "last", "recent", "oldest", "first"];

/// What a window manager makes of a binding command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every word is taken; these field codes reach the programs the
    /// `exec` commands start.
    Accepted(Vec<FieldCode>),
    /// The command is refused at its first refusal.
    Refused(Refusal),
}

/// Judges a binding command as `wm` would at the key press. `modes` are
/// the binding modes the configuration defines besides `default`, which a
/// sway `mode` command must name.
pub fn judge(wm: Wm, command: &str, modes: &[String]) -> Verdict {
    match wm {
        Wm::I3 => i3::judge(command),
        Wm::Sway => sway::judge(command, modes),
    }
}

/// The field codes of an `exec` text, with their ranges in the command.
fn codes_in(text: &shell::ShellText, piece: usize) -> Vec<FieldCode> {
    shell::field_codes(&text.text)
        .into_iter()
        .map(|(code, range)| FieldCode {
            code,
            range: text.source(range),
            piece,
        })
        .collect()
}

#[cfg(test)]
mod tests;
