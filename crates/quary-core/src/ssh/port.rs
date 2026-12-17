use std::io;
use std::net::TcpListener;

use super::args::LOCAL_ADDRESS;

/// A local port nothing listens on right now, chosen by the system.
///
/// Another program can take it before ssh binds it; ssh then fails with [`super::TunnelError::PortInUse`].
pub fn free_local_port() -> io::Result<u16> {
    let listener = TcpListener::bind((LOCAL_ADDRESS, 0))?;
    Ok(listener.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_port_can_be_bound() {
        let port = free_local_port().unwrap();
        assert_ne!(port, 0);
        TcpListener::bind((LOCAL_ADDRESS, port)).unwrap();
    }
}
