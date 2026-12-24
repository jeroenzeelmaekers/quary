use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::error::TunnelError;
use super::stop::StopSwitch;
use super::tunnel::{Refusals, Tunnel, TunnelEndpoint, TunnelOptions};
use crate::connection::SshSettings;

/// One tunnel for every session of a connection: opened by the first session that connects,
/// started again by the next connect after ssh died, and stopped for good by
/// [`SharedTunnel::close`] or by dropping it.
///
/// Opening and restarting block for as long as ssh takes to listen, so call
/// [`SharedTunnel::connect`] off the UI thread.
#[derive(Debug)]
pub struct SharedTunnel {
    settings: SshSettings,
    remote_host: String,
    remote_port: u16,
    options: TunnelOptions,
    slot: Mutex<Slot>,
    stop: Arc<StopSwitch>,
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
            stop: Arc::default(),
        }
    }

    /// A tunnel to the same database, not yet opened, for a connection that starts over after
    /// [`SharedTunnel::close`].
    pub fn renewed(&self) -> SharedTunnel {
        SharedTunnel::new(
            self.settings.clone(),
            self.remote_host.clone(),
            self.remote_port,
            self.options.clone(),
        )
    }

    /// Runs `connect` with the tunnel's endpoint, opening the tunnel the first time and restarting it
    /// when ssh has exited since. The outer error is the tunnel's: when `connect` fails because the
    /// server refused to forward its connection, that is [`TunnelError::ForwardRefused`] rather than
    /// the closed connection `connect` saw.
    pub fn connect<T, E>(
        &self,
        connect: impl FnOnce(&TunnelEndpoint) -> Result<T, E>,
    ) -> Result<Result<T, E>, TunnelError> {
        let (endpoint, refusals) = self.open()?;
        let outcome = connect(&endpoint);
        if outcome.is_err() && refusals.arrive_within(self.options.refusal_wait) {
            return Err(TunnelError::ForwardRefused);
        }
        Ok(outcome)
    }

    fn open(&self) -> Result<(TunnelEndpoint, Refusals), TunnelError> {
        let mut slot = self.lock();
        let opened = if self.stop.is_stopped() {
            Err(TunnelError::Closed)
        } else {
            self.open_in(&mut slot)
        };
        if self.stop.is_stopped() {
            *slot = Slot::Closed;
            return Err(TunnelError::Closed);
        }
        opened
    }

    fn open_in(&self, slot: &mut Slot) -> Result<(TunnelEndpoint, Refusals), TunnelError> {
        match slot {
            Slot::Closed => Err(TunnelError::Closed),
            Slot::Open(tunnel) => {
                if !tunnel.is_running() {
                    tunnel.restart()?;
                }
                Ok((tunnel.endpoint(), tunnel.refusals()))
            }
            Slot::Unopened => {
                let tunnel = Tunnel::open_on(
                    &self.settings,
                    &self.remote_host,
                    self.remote_port,
                    self.options.clone(),
                    Arc::clone(&self.stop),
                )?;
                let opened = (tunnel.endpoint(), tunnel.refusals());
                *slot = Slot::Open(Box::new(tunnel));
                Ok(opened)
            }
        }
    }

    /// The process id of ssh while the tunnel is open.
    pub fn pid(&self) -> Option<u32> {
        match &*self.slot.try_lock().ok()? {
            Slot::Open(tunnel) => Some(tunnel.pid()),
            Slot::Unopened | Slot::Closed => None,
        }
    }

    /// Stops ssh at once, even while a connect is still opening the tunnel, and refuses every later
    /// connect. Never waits on the connect that is opening it.
    pub fn close(&self) {
        self.stop.stop();
        if let Ok(mut slot) = self.slot.try_lock() {
            *slot = Slot::Closed;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
