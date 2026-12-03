//! Probes: what the running session answers when asked.
//!
//! Each protocol is spoken directly, with timeouts and no dependency:
//!
//! - [`ipc`]: i3 and sway IPC over the window manager's socket.

pub mod ipc;
