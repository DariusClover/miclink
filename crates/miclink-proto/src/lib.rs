//! MicLink v2 framing over an ordered byte stream.
use std::io::{self, Read, Write};

pub mod jitter;

/// MicLink Classic Bluetooth service advertised by Linux via SDP.
pub const MICLINK_UUID: &str = "e7c43a24-7678-4c1f-b1cc-7b0226502b57";

pub const PROTOCOL_VERSION: u8 = 2;
pub const HEADER_LEN: usize = 27;
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 1;
pub const FRAME_SAMPLES: usize = 480;
pub const AUDIO_PAYLOAD_LEN: usize = FRAME_SAMPLES * 2;
pub const CONTROL_PAYLOAD_LEN: usize = 2;
pub const MAX_PAYLOAD: usize = AUDIO_PAYLOAD_LEN;
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD;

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
const PREFIX_LEN: usize = 5;
const AUDIO: u8 = 1;
const CONTROL: u8 = 2;
const MUTE_STATE: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    MuteState(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Audio {
        seq: u32,
        timestamp_us: u64,
        pcm: &'a [u8],
    },
    Control {
        seq: u32,
        control: Control,
    },
}

impl Frame<'_> {
    /// Encodes one validated frame before writing any bytes to the destination.
    pub fn encode(&self, mut out: impl Write) -> io::Result<()> {
        let control_payload;
        let (seq, timestamp_us, sample_rate, channels, kind, payload) = match *self {
            Self::Audio {
                seq,
                timestamp_us,
                pcm,
            } => {
                if pcm.len() != AUDIO_PAYLOAD_LEN {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                (seq, timestamp_us, SAMPLE_RATE, CHANNELS, AUDIO, pcm)
            }
            Self::Control {
                seq,
                control: Control::MuteState(muted),
            } => {
                control_payload = [MUTE_STATE, u8::from(muted)];
                (seq, 0, 0, 0, CONTROL, control_payload.as_slice())
            }
        };
        let mut header = [0; HEADER_LEN];
        let mut h = header.as_mut_slice();
        h.write_all(MAGIC)?;
        h.write_all(&[PROTOCOL_VERSION])?;
        h.write_all(&seq.to_le_bytes())?;
        h.write_all(&timestamp_us.to_le_bytes())?;
        h.write_all(&sample_rate.to_le_bytes())?;
        h.write_all(&[channels, kind])?;
        h.write_all(&(payload.len() as u32).to_le_bytes())?;
        out.write_all(&header)?;
        out.write_all(payload)
    }
}

struct Header {
    seq: u32,
    timestamp_us: u64,
    kind: u8,
    len: usize,
}

fn field<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    bytes.read_exact(&mut buf)?;
    Ok(buf)
}

fn validate_prefix(mut bytes: &[u8]) -> io::Result<()> {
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
    Ok(())
}

fn parse_header(bytes: &[u8]) -> io::Result<Header> {
    let mut bytes = bytes.get(PREFIX_LEN..).ok_or(io::ErrorKind::InvalidData)?;
    let seq = u32::from_le_bytes(field(&mut bytes)?);
    let timestamp_us = u64::from_le_bytes(field(&mut bytes)?);
    let sample_rate = u32::from_le_bytes(field(&mut bytes)?);
    let [channels, kind] = field(&mut bytes)?;
    let len = usize::try_from(u32::from_le_bytes(field(&mut bytes)?))
        .map_err(|_| io::ErrorKind::InvalidData)?;
    let valid = match kind {
        AUDIO => len == AUDIO_PAYLOAD_LEN && sample_rate == SAMPLE_RATE && channels == CHANNELS,
        CONTROL => {
            len == CONTROL_PAYLOAD_LEN && timestamp_us == 0 && sample_rate == 0 && channels == 0
        }
        _ => false,
    };
    if len > MAX_PAYLOAD || !valid {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Header {
        seq,
        timestamp_us,
        kind,
        len,
    })
}

/// One decoder per connection, with storage independent of untrusted lengths.
pub struct Decoder {
    header: [u8; HEADER_LEN],
    pending: Option<Header>,
    payload: [u8; MAX_PAYLOAD],
    used: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            header: [0; HEADER_LEN],
            pending: None,
            payload: [0; MAX_PAYLOAD],
            used: 0,
        }
    }

    /// Emits ordered frames, preserving partial headers and payloads across reads.
    /// Discard this decoder and close the connection on any error.
    pub fn feed(&mut self, mut input: &[u8], mut emit: impl FnMut(Frame<'_>)) -> io::Result<()> {
        while !input.is_empty() {
            if let Some(h) = &self.pending {
                let payload = self
                    .payload
                    .get_mut(..h.len)
                    .ok_or(io::ErrorKind::InvalidData)?;
                let rest = payload
                    .get_mut(self.used..)
                    .ok_or(io::ErrorKind::InvalidData)?;
                self.used += input.read(rest)?;
                if self.used == payload.len() {
                    let frame = if h.kind == AUDIO {
                        Frame::Audio {
                            seq: h.seq,
                            timestamp_us: h.timestamp_us,
                            pcm: payload,
                        }
                    } else {
                        let muted = match *payload {
                            [MUTE_STATE, 0] => false,
                            [MUTE_STATE, 1] => true,
                            _ => return Err(io::ErrorKind::InvalidData.into()),
                        };
                        Frame::Control {
                            seq: h.seq,
                            control: Control::MuteState(muted),
                        }
                    };
                    emit(frame);
                    self.pending = None;
                    self.used = 0;
                }
            } else {
                let end = if self.used < PREFIX_LEN {
                    PREFIX_LEN
                } else {
                    HEADER_LEN
                };
                let rest = self
                    .header
                    .get_mut(self.used..end)
                    .ok_or(io::ErrorKind::InvalidData)?;
                self.used += input.read(rest)?;
                if self.used == PREFIX_LEN {
                    validate_prefix(&self.header)?;
                } else if self.used == HEADER_LEN {
                    self.pending = Some(parse_header(&self.header)?);
                    self.used = 0;
                }
            }
        }
        Ok(())
    }

    /// EOF must fall exactly between frames.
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
