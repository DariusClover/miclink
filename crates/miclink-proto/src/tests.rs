#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test fixtures and assertions"
)]

use super::jitter::{Insert, Jitter};
use super::*;
use std::time::{Duration, Instant};

fn encode(frame: Frame<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    frame.encode(&mut bytes).unwrap();
    bytes
}

fn audio(seq: u32) -> Vec<u8> {
    encode(Frame::Audio {
        seq,
        timestamp_us: 0x0102030405060708,
        pcm: &[42; AUDIO_PAYLOAD_LEN],
    })
}
fn control(seq: u32, muted: bool) -> Vec<u8> {
    encode(Frame::Control {
        seq,
        control: Control::MuteState(muted),
    })
}
fn stream() -> Vec<u8> {
    [
        control(0, false),
        audio(0),
        control(1, true),
        control(2, false),
        audio(1),
    ]
    .concat()
}
fn decode(bytes: &[u8], step: usize) -> (Vec<Vec<u8>>, io::Result<()>) {
    let mut d = Decoder::new();
    let mut frames = Vec::new();
    for part in bytes.chunks(step) {
        if let Err(e) = d.feed(part, |f| frames.push(encode(f))) {
            return (frames, Err(e));
        }
    }
    (frames, d.finish())
}

#[test]
fn p01_goldens() {
    let zero = encode(Frame::Audio {
        seq: 0,
        timestamp_us: 0,
        pcm: &[0; AUDIO_PAYLOAD_LEN],
    });
    assert_eq!(&zero[..HEADER_LEN], b"MLNK\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x80\xbb\x00\x00\x01\x01\xc0\x03\x00\x00");
    let bytes = audio(0x12345678);
    assert_eq!(bytes.len(), 987);
    assert_eq!(&bytes[..HEADER_LEN], b"MLNK\x02\x78\x56\x34\x12\x08\x07\x06\x05\x04\x03\x02\x01\x80\xbb\x00\x00\x01\x01\xc0\x03\x00\x00");
    for muted in [false, true] {
        let bytes = control(0, muted);
        let mut expected = b"MLNK\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x02\x00\x00\x00\x01".to_vec();
        expected.push(u8::from(muted));
        assert_eq!(bytes.len(), 29);
        assert_eq!(bytes, expected);
    }
}

#[test]
fn p02_mixed_round_trip() {
    let expected = vec![
        control(0, false),
        audio(0),
        control(1, true),
        control(2, false),
        audio(1),
    ];
    let (frames, result) = decode(&stream(), 4096);
    result.unwrap();
    assert_eq!(frames, expected);
}

#[test]
fn p03_fragmentation() {
    let bytes = stream();
    let expected = decode(&bytes, bytes.len()).0;
    for cut in 0..=bytes.len() {
        let mut decoder = Decoder::new();
        let mut frames = Vec::new();
        for part in [&bytes[..cut], &bytes[cut..]] {
            decoder.feed(part, |f| frames.push(encode(f))).unwrap();
        }
        decoder.finish().unwrap();
        assert_eq!(frames, expected);
    }
    for step in [1, 3, 28, 99, 987] {
        let (frames, result) = decode(&bytes, step);
        result.unwrap();
        assert_eq!(frames, expected);
    }
}

#[test]
fn p04_version_prefix() {
    for version in [1, 3, 255] {
        for valid_magic in [true, false] {
            let mut prefix = *b"MLNK\x02";
            prefix[4] = version;
            if !valid_magic {
                prefix[0] = 0;
            }
            let mut d = Decoder::new();
            d.feed(&prefix[..4], |_| panic!()).unwrap();
            let err = d.feed(&prefix[4..], |_| panic!()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            let typed = err
                .get_ref()
                .and_then(|e| e.downcast_ref::<UnsupportedVersion>());
            assert_eq!(
                typed.map(|e| (e.expected, e.received)),
                valid_magic.then_some((2, version))
            );
        }
    }
}

#[test]
fn p05_lengths() {
    for (wire, exact) in [(audio(0), 960), (control(0, false), 2)] {
        for len in [0u32, 1, 2, 959, 960, 961, 1920, u32::MAX] {
            let mut header = wire[..HEADER_LEN].to_vec();
            header[23..].copy_from_slice(&len.to_le_bytes());
            let mut d = Decoder::new();
            let result = d.feed(&header, |_| panic!());
            if len == exact {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
    }
    let mut out = Vec::new();
    assert_eq!(
        Frame::Audio {
            seq: 0,
            timestamp_us: 0,
            pcm: &[0; 959]
        }
        .encode(&mut out)
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(out.is_empty());
}

#[test]
fn p06_invalid_fields_and_control() {
    for (wire, offsets) in [
        (audio(0), vec![0, 17, 21, 22]),
        (control(0, false), vec![9, 17, 21, 22, 27, 28]),
    ] {
        for offset in offsets {
            let mut bad = wire.clone();
            bad[offset] = 255;
            bad.extend_from_slice(&stream());
            let mut d = Decoder::new();
            assert_eq!(
                d.feed(&bad, |_| panic!()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
    let mut bad = audio(0);
    bad[17..21].copy_from_slice(&16_000u32.to_le_bytes());
    assert_eq!(
        Decoder::new()
            .feed(&bad[..HEADER_LEN], |_| panic!())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    bad[17..21].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    bad[21] = 2;
    assert_eq!(
        Decoder::new()
            .feed(&bad[..HEADER_LEN], |_| panic!())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn p07_eof() {
    Decoder::new().finish().unwrap();
    for wire in [audio(0), control(0, true)] {
        for cut in 1..wire.len() {
            let mut d = Decoder::new();
            d.feed(&wire[..cut], |_| panic!()).unwrap();
            assert_eq!(d.finish().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        }
        decode(&wire, 1).1.unwrap();
    }
}

#[test]
fn p08_wrap_duplicates_and_large_jump() {
    let mut j = Jitter::default();
    let t = Instant::now();
    let first = u32::MAX - 1;
    assert_eq!(j.insert(first, 1, t), Insert::Accepted);
    assert_eq!(j.insert(first, 2, t), Insert::Ignored);
    assert_eq!(j.insert(first.wrapping_add(1 << 31), 2, t), Insert::Ignored);
    j.insert(0, 3, t);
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
fn p09_prefill_overrun_reset() {
    let mut j = Jitter::default();
    let t = Instant::now();
    assert_eq!(j.insert(0, 0, t), Insert::Accepted);
    assert!(!j.ready(t));
    assert!(j.ready(t + Duration::from_millis(30)));
    for seq in 1..8 {
        assert_eq!(j.insert(seq, seq, t), Insert::Accepted);
    }
    assert!(j.ready(t));
    assert_eq!(j.insert(8, 8, t), Insert::Overrun);
    for seq in 1..9 {
        assert_eq!(j.tick(), Some(seq));
    }
    assert_eq!(j.tick(), None);
    j = Jitter::default();
    assert!(!j.ready(t));
    assert_eq!(j.insert(123, 7, t), Insert::Accepted);
    assert_eq!(j.tick(), Some(7));
}

#[test]
fn p10_arbitrary_bytes_and_eof() {
    assert!(std::mem::size_of::<Decoder>() <= MAX_FRAME_LEN + 128);
    let mut seed = 100u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for case in 0..128 {
        let mut bytes = Vec::new();
        for seq in 0..case % 5 {
            let mut pcm = [0; AUDIO_PAYLOAD_LEN];
            pcm.fill_with(&mut random);
            bytes.extend(encode(Frame::Audio {
                seq,
                timestamp_us: u64::from(seq) * 10_000,
                pcm: &pcm,
            }));
            bytes.extend(control(seq, seq % 2 == 0));
        }
        if case % 2 == 0 || bytes.is_empty() {
            let len = usize::from(random()) + 1;
            bytes.extend((0..len).map(|_| random()));
        } else {
            bytes.truncate(bytes.len() - usize::from(random()));
        }
        let compare = |step| {
            let (frames, result) = decode(&bytes, step);
            (frames, result.map_err(|e| e.kind()))
        };
        let reference = compare(bytes.len());
        assert_eq!(compare(1), reference);
        assert_eq!(compare(usize::from(random()) + 1), reference);
    }
}
