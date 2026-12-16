#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test fixtures and assertions"
)]

use super::jitter::{Insert, Jitter};
use super::*;
use std::time::{Duration, Instant};

fn wire(format: Format) -> Vec<u8> {
    let pcm: Vec<_> = (0..format.payload_len().unwrap())
        .map(|i| i as u8)
        .collect();
    let mut encoded = Vec::new();
    Frame {
        seq: 0x12345678,
        timestamp_us: 0x0102030405060708,
        format,
        pcm: &pcm,
    }
    .encode(&mut encoded)
    .unwrap();
    encoded
}

#[test]
fn round_trip_at_every_split() {
    for sample_rate in [16000, 48000] {
        for channels in [1, 2] {
            let format = Format {
                sample_rate,
                channels,
            };
            let bytes = wire(format);
            for cut in 0..=bytes.len() {
                let mut d = Decoder::new(None);
                let mut count = 0;
                for part in [&bytes[..cut], &bytes[cut..]] {
                    d.feed(part, |f| {
                        assert_eq!(f.seq, 0x12345678);
                        assert_eq!(f.timestamp_us, 0x0102030405060708);
                        assert_eq!(f.format, format);
                        assert_eq!(f.pcm, &bytes[HEADER..]);
                        count += 1;
                    })
                    .unwrap();
                }
                assert_eq!(count, 1);
                d.finish().unwrap();
            }
        }
    }
}

#[test]
fn golden_header_and_truncation() {
    let b = wire(Format::MONO_48K);
    assert_eq!(&b[..HEADER], b"MLNK\x01\x78\x56\x34\x12\x08\x07\x06\x05\x04\x03\x02\x01\x80\xbb\x00\x00\x01\x01\xc0\x03\x00\x00");
    for cut in 1..b.len() {
        let mut d = Decoder::new(None);
        d.feed(&b[..cut], |_| panic!()).unwrap();
        assert_eq!(d.finish().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}

#[test]
fn version_diagnostic_requires_valid_magic() {
    let mut bytes = wire(Format::MONO_48K);
    let mut frames = 0;
    Decoder::new(Some(Format::MONO_48K))
        .feed(&bytes, |frame| {
            assert_eq!(frame.pcm.len(), 960);
            frames += 1;
        })
        .unwrap();
    assert_eq!(frames, 1);
    bytes[4] = 2;
    for valid_magic in [true, false] {
        if !valid_magic {
            bytes[0] = b'?';
        }
        let error = Decoder::new(Some(Format::MONO_48K))
            .feed(&bytes[..HEADER], |_| panic!())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            error
                .get_ref()
                .is_some_and(|e| e.is::<UnsupportedVersion>()),
            valid_magic
        );
        assert_eq!(
            error.to_string().contains("esperada 1, recibida 2"),
            valid_magic
        );
    }
}

#[test]
fn corrupt_header_ends_session_before_payload_or_resync() {
    let good = wire(Format::MONO_48K);
    let mut cases = Vec::new();
    for field in [0, 4, 17, 21, 22] {
        let mut bad = good[..HEADER].to_vec();
        bad[field] ^= 255;
        cases.push(bad);
    }
    for len in [0, 1, 959, 961, 1920, 1921, u32::MAX] {
        let mut bad = good[..HEADER].to_vec();
        bad[23..].copy_from_slice(&len.to_le_bytes());
        cases.push(bad);
    }
    for bad in cases {
        for cut in 0..HEADER {
            let mut d = Decoder::new(None);
            d.feed(&bad[..cut], |_| panic!()).unwrap();
            let err = d.feed(&bad[cut..], |_| panic!()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
        let mut d = Decoder::new(None);
        let input = [bad.as_slice(), &good].concat();
        assert!(d.feed(&input, |_| panic!()).is_err());
    }
}

#[test]
fn linux_profile_rejects_otherwise_valid_stereo_header() {
    let stereo = wire(Format {
        sample_rate: 48_000,
        channels: 2,
    });
    let mut d = Decoder::new(Some(Format::MONO_48K));
    let err = d.feed(&stereo[..HEADER], |_| panic!()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn reject_session_format_change() {
    let mut d = Decoder::new(None);
    d.feed(&wire(Format::MONO_48K), |_| {}).unwrap();
    assert!(d
        .feed(
            &wire(Format {
                sample_rate: 16000,
                channels: 1
            }),
            |_| panic!()
        )
        .is_err());
}

#[test]
fn wrap_gaps_duplicates_and_large_jump() {
    let mut j = Jitter::default();
    let t = Instant::now();
    let first = u32::MAX - 1;
    assert_eq!(j.insert(first, 1, t), Insert::Accepted);
    assert!(!j.ready(t));
    assert!(j.ready(t + Duration::from_millis(30)));
    assert_eq!(j.insert(first, 2, t), Insert::Ignored);
    assert_eq!(j.insert(first.wrapping_add(1 << 31), 2, t), Insert::Ignored);
    j.insert(0, 3, t);
    assert!(j.ready(t));
    assert_eq!(j.tick(), Some(1));
    assert_eq!(j.tick(), None);
    assert_eq!(j.insert(u32::MAX, 2, t), Insert::Ignored);
    assert_eq!(j.tick(), Some(3));
    assert_eq!(j.insert(1_000_000, 4, t), Insert::Overrun);
    for _ in 0..7 {
        assert_eq!(j.tick(), None);
    }
    assert_eq!(j.tick(), Some(4));
}

#[test]
fn arbitrary_bytes_and_eof_are_independent_of_chunking() {
    // Reproducible valid prefixes followed by arbitrary bytes or a truncated frame.
    let mut seed = 100u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for case in 0..128 {
        let mut bytes = Vec::new();
        let valid = case % 5;
        for seq in 0..valid {
            let mut pcm = [0u8; 960];
            pcm.fill_with(&mut random);
            Frame {
                seq,
                timestamp_us: seq as u64 * 10_000,
                format: Format::MONO_48K,
                pcm: &pcm,
            }
            .encode(&mut bytes)
            .unwrap();
        }
        if case % 2 == 0 || valid == 0 {
            let noise = usize::from(random()) + 1;
            bytes.extend((0..noise).map(|_| random()));
        } else {
            bytes.truncate(bytes.len() - usize::from(random()));
        }
        let decode = |step| {
            let mut decoder = Decoder::new(None);
            let mut frames = Vec::new();
            for chunk in bytes.chunks(step) {
                if let Err(e) =
                    decoder.feed(chunk, |frame| frames.push((frame.seq, frame.pcm.to_vec())))
                {
                    return (frames, Err(e.kind()));
                }
            }
            (frames, decoder.finish().map_err(|e| e.kind()))
        };
        let reference = decode(bytes.len());
        assert!(reference.0.len() >= valid.saturating_sub(1) as usize);
        assert_eq!(decode(1), reference);
        assert_eq!(decode(random() as usize + 1), reference);
    }
}
