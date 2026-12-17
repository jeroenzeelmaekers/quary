use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::error::TunnelError;
use super::tunnel::{Tunnel, TunnelEndpoint, TunnelOptions};
use crate::connection::SshSettings;

/// One tunnel for every session of a connection: opened by the first session that connects,
/// started again by the next connect after ssh died, and stopped for good by
/// [`SharedTunnel::close`] or by dropping it.
///
/// Opening and restarting block for as long as ssh takes to listen, so call
/// [`SharedTunnel::endpoint`] off the UI thread.
#[derive(Debug)]
pub struct SharedTunnel {
    settings: SshSettings,
    remote_host: String,
    remote_port: u16,
    options: TunnelOptions,
    slot: Mutex<Slot>,
    closed: AtomicBool,
}

#[derive(Debug)]
enum Slot {
    Unopened,
    Open(Box<Tunnel>),
    Closed,
}

impl SharedTunnel {
    /// A tunnel to `remote_host:remote_port` as the SSH host sees it, not yet opened.
    pub fn new(settings: SshSettings, remote_host: String, remote_port: u16, options: TunnelOptions) -> SharedTunnel {
        SharedTunnel {
            settings,
            remote_host,
            remote_port,
            options,
            slot: Mutex::new(Slot::Unopened),
            closed: AtomicBool::new(false),
        }
    }

    /// Where to connect, once ssh listens: opens the tunnel the first time and restarts it when
    /// ssh has exited since.
    pub fn endpoint(&self) -> Result<TunnelEndpoint, TunnelError> {
        let mut slot = self.lock();
        if self.closed.load(Ordering::SeqCst) {
            *slot = Slot::Closed;
        }
        let endpoint = match &mut *slot {
            Slot::Closed => return Err(TunnelError::Closed),
            Slot::Open(tunnel) => {
                if !tunnel.is_running() {
                    tunnel.restart()?;
                }
                tunnel.endpoint()
            }
            Slot::Unopened => {
                let tunnel = Tunnel::open_with(
                    &self.settings,
                    &self.remote_host,
                    self.remote_port,
                    self.options.clone(),
                )?;
                let endpoint = tunnel.endpoint();
                *slot = Slot::Open(Box::new(tunnel));
                endpoint
            }
        };
        if self.closed.load(Ordering::SeqCst) {
            *slot = Slot::Closed;
            return Err(TunnelError::Closed);
        }
        Ok(endpoint)
    }

    /// The process id of ssh while the tunnel is open.
    pub fn pid(&self) -> Option<u32> {
        match &*self.slot.try_lock().ok()? {
            Slot::Open(tunnel) => Some(tunnel.pid()),
            Slot::Unopened | Slot::Closed => None,
        }
    }

    /// Stops ssh and refuses every later connect. Never waits on a connect that is opening the
    /// tunnel: that one stops it as soon as ssh answers.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.slot.try_lock() {
            *slot = Slot::Closed;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
