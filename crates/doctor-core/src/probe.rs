//! Probes: what the running session answers when asked.
//!
//! Each protocol is spoken directly, with timeouts and no dependency:
//!
//! - [`ipc`]: i3 and sway IPC over the window manager's socket.
//! - [`dbus`]: a minimal D-Bus client for the session bus.
//! - [`x11`]: the X11 core protocol, for the root window's resources.

pub mod dbus;
pub mod ipc;
pub mod x11;
