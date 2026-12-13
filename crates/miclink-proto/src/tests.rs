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
fn resync_corrupt_headers_and_concatenation() {
    let b = wire(Format::MONO_48K);
    for field in [0, 4, 17, 21, 22, 23] {
        let mut bad = b.clone();
        bad[field] ^= 255;
        if field == 23 {
            bad[23..27].fill(255);
        }
        let stream = [b"MMLN", bad.as_slice(), b"ML", &b, &b].concat();
        for size in [1, 3, 27, 359, 8192] {
            let mut d = Decoder::new(None);
            let mut count = 0;
            for part in stream.chunks(size) {
                d.feed(part, |_| count += 1).unwrap();
            }
            assert_eq!(count, 2);
            d.finish().unwrap();
        }
    }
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
    // Reproducible corpus with valid frames embedded among noise and partial headers.
    let mut seed = 100u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for _ in 0..128 {
        let mut bytes = Vec::new();
        for seq in 0..4 {
            let noise = random() as usize;
            bytes.extend((0..noise).map(|_| random()));
            bytes.extend_from_slice(MAGIC);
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
        bytes.truncate(bytes.len() - random() as usize);
        let decode = |step| {
            let mut decoder = Decoder::new(None);
            let mut frames = Vec::new();
            for chunk in bytes.chunks(step) {
                decoder
                    .feed(chunk, |frame| frames.push((frame.seq, frame.pcm.to_vec())))
                    .unwrap();
            }
            (frames, decoder.finish().is_ok())
        };
        let reference = decode(bytes.len());
        assert!(reference.0.len() >= 3);
        assert_eq!(decode(random() as usize + 1), reference);
    }
}
