use std::io;
use std::net::UdpSocket;

use super::args::LOCAL_ADDRESS;

/// A local port number the system had free a moment ago.
///
/// It is chosen with a UDP socket, so no TCP listener exists that a child spawned at the same moment
/// could inherit. When the TCP port is taken after all, ssh fails with [`super::TunnelError::PortInUse`].
pub fn free_local_port() -> io::Result<u16> {
    let socket = UdpSocket::bind((LOCAL_ADDRESS, 0))?;
    Ok(socket.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_port_can_be_bound() {
        let port = free_local_port().unwrap();
        assert_ne!(port, 0);
        std::net::TcpListener::bind((LOCAL_ADDRESS, port)).unwrap();
    }
}
