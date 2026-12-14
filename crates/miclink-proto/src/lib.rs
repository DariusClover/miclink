//! MicLink v1 framing over an ordered byte stream.
use std::io::{self, Write};

pub mod jitter;

/// MicLink Classic Bluetooth service advertised by Linux via SDP.
pub const MICLINK_UUID: &str = "e7c43a24-7678-4c1f-b1cc-7b0226502b57";

const MAGIC: &[u8; 4] = b"MLNK";
const HEADER: usize = 27;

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
    pub fn encode(&self, mut out: impl Write) -> io::Result<()> {
        if self.format.payload_len() != Some(self.pcm.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid v1 PCM frame",
            ));
        }
        let mut h = [0; HEADER];
        h[..4].copy_from_slice(MAGIC);
        h[4] = 1;
        h[5..9].copy_from_slice(&self.seq.to_le_bytes());
        h[9..17].copy_from_slice(&self.timestamp_us.to_le_bytes());
        h[17..21].copy_from_slice(&self.format.sample_rate.to_le_bytes());
        h[21] = self.format.channels;
        h[22] = 1;
        h[23..].copy_from_slice(&(self.pcm.len() as u32).to_le_bytes());
        out.write_all(&h)?;
        out.write_all(self.pcm)
    }
}

fn parse_header(h: &[u8; HEADER]) -> Option<(Format, usize)> {
    let format = Format {
        sample_rate: u32::from_le_bytes(h[17..21].try_into().unwrap()),
        channels: h[21],
    };
    let len = u32::from_le_bytes(h[23..27].try_into().unwrap()) as usize;
    (&h[..4] == MAGIC && h[4] == 1 && h[22] == 1 && format.payload_len() == Some(len))
        .then_some((format, len))
}

/// One decoder per connection. Fixed storage bounds memory even for hostile lengths.
pub struct Decoder {
    header: [u8; HEADER],
    header_used: usize,
    pcm: [u8; 1920],
    used: usize,
    wanted: usize,
    format: Option<Format>,
}

impl Decoder {
    pub fn new(format: Option<Format>) -> Self {
        Self {
            header: [0; HEADER],
            header_used: 0,
            pcm: [0; 1920],
            used: 0,
            wanted: 0,
            format,
        }
    }

    pub fn feed(&mut self, mut input: &[u8], mut emit: impl FnMut(Frame<'_>)) -> io::Result<()> {
        while !input.is_empty() {
            if self.wanted == 0 {
                let n = input.len().min(HEADER - self.header_used);
                self.header[self.header_used..self.header_used + n].copy_from_slice(&input[..n]);
                self.header_used += n;
                input = &input[n..];
                if self.header_used < HEADER {
                    continue;
                }
                let Some((format, len)) = parse_header(&self.header) else {
                    // Preserve an overlapping magic, including a prefix split across reads.
                    let start = (1..HEADER)
                        .find(|&i| {
                            let n = (HEADER - i).min(MAGIC.len());
                            self.header[i..i + n] == MAGIC[..n]
                        })
                        .unwrap_or(HEADER);
                    self.header.copy_within(start.., 0);
                    self.header_used -= start;
                    continue;
                };
                if self.format.is_some_and(|old| old != format) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "session PCM format changed",
                    ));
                }
                self.format = Some(format);
                self.wanted = len;
            }
            let n = input.len().min(self.wanted - self.used);
            self.pcm[self.used..self.used + n].copy_from_slice(&input[..n]);
            self.used += n;
            input = &input[n..];
            if self.used == self.wanted {
                emit(Frame {
                    seq: u32::from_le_bytes(self.header[5..9].try_into().unwrap()),
                    timestamp_us: u64::from_le_bytes(self.header[9..17].try_into().unwrap()),
                    format: self.format.unwrap(),
                    pcm: &self.pcm[..self.used],
                });
                self.header_used = 0;
                self.used = 0;
                self.wanted = 0;
            }
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        if self.header_used == 0 {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}

#[cfg(test)]
mod tests;
