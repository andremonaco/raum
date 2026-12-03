//! raum-tmux: tmux-CLI-driven session manager + the control-mode client
//! bridge.
//!
//! The CLI surface (`TmuxManager`) owns session lifecycle on the `-L raum`
//! socket. Pane I/O runs through the lossless control-mode client
//! ([`control`]): raw pane bytes, no redraw-compression.

pub mod bounded;
pub mod coalescer;
pub mod control;
mod disclaim;
mod fdio;
pub mod manager;

pub use bounded::{
    TMUX_ATTACH_TIMEOUT, TMUX_CALL_TIMEOUT, TMUX_CAPTURE_TIMEOUT, TMUX_DEEP_CAPTURE_TIMEOUT,
    TMUX_SERVER_TIMEOUT, TmuxTimeouts,
};
pub use coalescer::{FLUSH_BYTES, MAX_HOLD_MS, QUIET_MS, StreamCoalescer};
pub use control::{
    ControlBridgeError, ControlBridgeHandle, DataSink, ExitSink, attach_lead_via_control,
    attach_via_control,
};
pub use manager::{
    PLACEHOLDER_COMMAND, PaneContext, PaneLaunch, PanePrompt, PaneScreen, RAUM_TMUX_SOCKET,
    TmuxError, TmuxManager, TmuxSession,
};
