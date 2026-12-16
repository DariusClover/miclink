//! MicLink v1 framing over an ordered byte stream.
use std::io::{self, Read, Write};

pub mod jitter;

/// MicLink Classic Bluetooth service advertised by Linux via SDP.
pub const MICLINK_UUID: &str = "e7c43a24-7678-4c1f-b1cc-7b0226502b57";

pub const PROTOCOL_VERSION: u8 = 1;

#[derive(Debug)]
pub struct UnsupportedVersion {
    pub expected: u8,
    pub received: u8,
}

impl std::fmt::Display for UnsupportedVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Versión de protocolo incompatible (esperada {}, recibida {})",
            self.expected, self.received
        )
    }
}

impl std::error::Error for UnsupportedVersion {}

const MAGIC: &[u8; 4] = b"MLNK";
const HEADER: usize = 27;
const MAX_PAYLOAD: usize = 1920;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: u8,
}

impl Format {
    pub const MONO_48K: Self = Self {
        sample_rate: 48_000,
        channels: 1,
    };

    fn payload_len(self) -> Option<usize> {
        if matches!(self.sample_rate, 16_000 | 48_000) && matches!(self.channels, 1 | 2) {
            Some(self.sample_rate as usize / 100 * self.channels as usize * 2)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub seq: u32,
    pub timestamp_us: u64,
    pub format: Format,
    pub pcm: &'a [u8],
}

impl Frame<'_> {
    /// Writes one 10 ms PCM frame with a little-endian v1 header.
    ///
    /// # Errors
    /// Returns `InvalidInput` for unsupported formats or lengths, or a writer error.
    pub fn encode(&self, mut out: impl Write) -> io::Result<()> {
        if self.format.payload_len() != Some(self.pcm.len()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut header = [0; HEADER];
        let mut h = header.as_mut_slice();
        h.write_all(MAGIC)?;
        h.write_all(&[PROTOCOL_VERSION])?;
        h.write_all(&self.seq.to_le_bytes())?;
        h.write_all(&self.timestamp_us.to_le_bytes())?;
        h.write_all(&self.format.sample_rate.to_le_bytes())?;
        h.write_all(&[self.format.channels, 1])?;
        h.write_all(&(self.pcm.len() as u32).to_le_bytes())?;
        out.write_all(&header)?;
        out.write_all(self.pcm)
    }
}

struct Header {
    seq: u32,
    timestamp_us: u64,
    format: Format,
    len: usize,
}

fn parse_header(mut bytes: &[u8], expected: Option<Format>) -> io::Result<Header> {
    fn field<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
        let mut buf = [0; N];
        bytes.read_exact(&mut buf)?;
        Ok(buf)
    }

    if field::<4>(&mut bytes)? != *MAGIC {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let [received] = field(&mut bytes)?;
    if received != PROTOCOL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            UnsupportedVersion {
                expected: PROTOCOL_VERSION,
                received,
            },
        ));
    }
    let seq = u32::from_le_bytes(field(&mut bytes)?);
    let timestamp_us = u64::from_le_bytes(field(&mut bytes)?);
    let sample_rate = u32::from_le_bytes(field(&mut bytes)?);
    let [channels, codec] = field(&mut bytes)?;
    let format = Format {
        sample_rate,
        channels,
    };
    let len = usize::try_from(u32::from_le_bytes(field(&mut bytes)?))
        .map_err(|_| io::ErrorKind::InvalidData)?;
    if codec != 1
        || len > MAX_PAYLOAD
        || format.payload_len() != Some(len)
        || expected.is_some_and(|old| old != format)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Header {
        seq,
        timestamp_us,
        format,
        len,
    })
}

/// One decoder per connection. Storage is independent of the advertised length.
pub struct Decoder {
    header: [u8; HEADER],
    pending: Option<Header>,
    pcm: [u8; MAX_PAYLOAD],
    // Bytes accumulated in the current phase (header or PCM).
    used: usize,
    format: Option<Format>,
}

impl Decoder {
    pub fn new(format: Option<Format>) -> Self {
        Self {
            header: [0; HEADER],
            pending: None,
            pcm: [0; MAX_PAYLOAD],
            used: 0,
            format,
        }
    }

    /// Emits complete frames, preserving a partial header or payload across reads.
    ///
    /// # Errors
    /// Invalid headers and format changes return `InvalidData`. Discard the
    /// decoder and close the connection on error.
    pub fn feed(&mut self, mut input: &[u8], mut emit: impl FnMut(Frame<'_>)) -> io::Result<()> {
        while !input.is_empty() {
            if let Some(h) = &self.pending {
                let pcm = self
                    .pcm
                    .get_mut(..h.len)
                    .ok_or(io::ErrorKind::InvalidData)?;
                let rest = pcm.get_mut(self.used..).ok_or(io::ErrorKind::InvalidData)?;
                self.used += input.read(rest)?;
                if self.used == pcm.len() {
                    emit(Frame {
                        seq: h.seq,
                        timestamp_us: h.timestamp_us,
                        format: h.format,
                        pcm,
                    });
                    self.pending = None;
                    self.used = 0;
                }
            } else {
                let rest = self
                    .header
                    .get_mut(self.used..)
                    .ok_or(io::ErrorKind::InvalidData)?;
                self.used += input.read(rest)?;
                if self.used == HEADER {
                    let h = parse_header(&self.header, self.format)?;
                    self.format = Some(h.format);
                    self.pending = Some(h);
                    self.used = 0;
                }
            }
        }
        Ok(())
    }

    /// Checks that the stream ended between frames.
    ///
    /// # Errors
    /// Returns `UnexpectedEof` if the last header or payload was truncated.
    pub fn finish(self) -> io::Result<()> {
        if self.pending.is_none() && self.used == 0 {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}

#[cfg(test)]
mod tests;
