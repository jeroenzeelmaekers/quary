//! Packets as the protocol frames them: a length of three bytes, a number that counts up within an
//! exchange, and the bytes. A packet of 16 MB or more comes in several frames.

use std::io::{self, BufReader, Read, Write};

use super::error::{ServerError, WireError};

/// The most a packet may hold that is not a row, which leaves ample room for a column with six names of
/// 256 characters.
pub(super) const SHORT_LIMIT: usize = 64 * 1024;
/// The most a row may hold, which is also the most a server can be set to send.
pub(super) const ROW_LIMIT: u32 = 1 << 30;

const FULL_FRAME: usize = 0xFF_FFFF;

pub(super) struct Frames<S> {
    stream: BufReader<S>,
    /// The number the next frame has, in either direction.
    next: u8,
}

impl<S: Read + Write> Frames<S> {
    pub(super) fn new(stream: S) -> Frames<S> {
        Frames {
            stream: BufReader::new(stream),
            next: 0,
        }
    }

    pub(super) fn stream(&self) -> &S {
        self.stream.get_ref()
    }

    /// The same exchange over the stream `change` makes of this one. Bytes that arrived early would be
    /// read as if they had come over the new stream, so they are refused.
    pub(super) fn over<T: Read + Write>(
        self,
        change: impl FnOnce(S) -> Result<T, WireError>,
    ) -> Result<Frames<T>, WireError> {
        if !self.stream.buffer().is_empty() {
            return Err(WireError::Protocol("it went on before TLS began"));
        }
        Ok(Frames {
            stream: BufReader::new(change(self.stream.into_inner())?),
            next: self.next,
        })
    }

    /// Starts a new exchange, which a command does.
    pub(super) fn restart(&mut self) {
        self.next = 0;
    }

    /// Reads a packet of at most `limit` bytes. Memory grows with the bytes that arrive, never with a
    /// length the server only claims.
    pub(super) fn read(&mut self, limit: usize) -> Result<Vec<u8>, WireError> {
        let mut packet = Vec::new();
        self.read_into(&mut packet, limit)?;
        Ok(packet)
    }

    pub(super) fn read_into(&mut self, packet: &mut Vec<u8>, limit: usize) -> Result<(), WireError> {
        loop {
            let mut header = [0; 4];
            self.stream.read_exact(&mut header)?;
            let [low, middle, high, number] = header;
            let length = u32::from_le_bytes([low, middle, high, 0]) as usize;
            if packet.len() + length > limit {
                return Err(WireError::Protocol("a packet is too large"));
            }
            let read = self.stream.by_ref().take(length as u64).read_to_end(packet)?;
            if read < length {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            if number != self.next {
                return Err(match ServerError::read(packet) {
                    Some(why) => WireError::Ended(why),
                    None => WireError::Protocol("a packet is out of order"),
                });
            }
            self.next = number.wrapping_add(1);
            if length < FULL_FRAME {
                return Ok(());
            }
        }
    }

    pub(super) fn write(&mut self, packet: &[u8]) -> Result<(), WireError> {
        let mut rest = packet;
        loop {
            let (part, after) = rest.split_at(rest.len().min(FULL_FRAME));
            let [low, middle, high, ..] = part.len().to_le_bytes();
            let mut frame = Vec::with_capacity(part.len() + 4);
            frame.extend([low, middle, high, self.next]);
            frame.extend(part);
            self.stream.get_mut().write_all(&frame)?;
            self.next = self.next.wrapping_add(1);
            rest = after;
            if part.len() < FULL_FRAME {
                self.stream.get_mut().flush()?;
                return Ok(());
            }
        }
    }
}
