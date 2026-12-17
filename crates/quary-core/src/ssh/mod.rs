//! SSH tunnels through the system `ssh`, so `~/.ssh/config`, the agent and hardware keys apply unchanged.
//!
//! The arguments, the error classification and the port choice are pure; [`Tunnel`] runs the process.

mod args;
mod error;
mod log;
mod port;
mod tunnel;

pub use args::{Forward, LOCAL_ADDRESS, ssh_arguments};
pub use error::{SettingField, TunnelError, classify_stderr};
pub use port::free_local_port;
pub use tunnel::{Tunnel, TunnelOptions};
