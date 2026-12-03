//! Probes: what the running session answers when asked.
//!
//! Each protocol is spoken directly, with timeouts and no dependency:
//!
//! - [`ipc`]: i3 and sway IPC over the window manager's socket.
//! - [`dbus`]: a minimal D-Bus client for the session bus.

pub mod dbus;
pub mod ipc;
