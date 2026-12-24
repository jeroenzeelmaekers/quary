//! SSH tunnels through the system `ssh`, so `~/.ssh/config`, the agent and hardware keys apply unchanged.
//!
//! A tunnel forwards a Unix socket in a fresh private directory, never a TCP port: no other process
//! can hold the listening end, so a connection to it always reaches ssh. The arguments and the error
//! classification are pure; [`Tunnel`] runs the process.

mod args;
mod error;
mod log;
mod shared;
mod socket_dir;
mod stop;
mod sweep;
mod tunnel;

pub use args::{Forward, MAX_SOCKET_PATH, ssh_arguments};
pub use error::{SettingField, TunnelError, classify_stderr};
pub use shared::SharedTunnel;
pub use socket_dir::SocketDir;
pub use tunnel::{Tunnel, TunnelEndpoint, TunnelOptions};
