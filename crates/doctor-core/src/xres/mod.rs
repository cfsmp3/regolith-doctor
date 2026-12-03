//! X resources as the Regolith sessions build them, computed from the
//! files alone.
//!
//! - [`lex`]: line splicing and GCC's preprocessing tokens;
//! - [`cpp`]: the C preprocessor both sessions run over resource files,
//!   with each session's output layout and the origin of every line;
//! - [`db`]: the line grammars of xrdb (i3) and trawld (sway), and
//!   databases that remember what each entry replaced;
//! - [`xrm`]: the X resource manager's pattern matching and precedence,
//!   and the value decoding the look selection sees on X11;
//! - [`session`]: each session's load order and look selection;
//! - [`catalogue`]: the keys the installed window manager configuration
//!   reads, with their defaults.
//!
//! Nothing here starts a program: the preprocessor, xrdb, trawld and the
//! window managers are modelled, not run.

pub mod catalogue;
pub mod cpp;
pub mod db;
pub mod lex;
pub mod session;
pub mod xrm;
