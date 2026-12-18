use super::{INTERVAL, SAMPLES};
use miclink_proto::{Control, Frame, MAX_FRAME_LEN, SAMPLE_RATE};
use std::{f64::consts::TAU, io};
use tokio::{io::AsyncWriteExt, net::TcpStream, time};

pub async fn run(port: u16) -> io::Result<()> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await?;
    socket.set_nodelay(true)?;
    let mut timer = time::interval(INTERVAL);
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let mut pcm = [0u8; 2 * SAMPLES];
    let mut wire = Vec::with_capacity(MAX_FRAME_LEN);
    Frame::Control {
        seq: 0,
        control: Control::MuteState(false),
    }
    .encode(&mut wire)?;
    socket.write_all(&wire).await?;
    let mut seq = 0u32;
    let mut timestamp_us = 0u64;
    let mut phase = 0u32;
    loop {
        timer.tick().await;
        for sample in pcm.as_chunks_mut::<2>().0 {
            let value = ((TAU * f64::from(phase) / f64::from(SAMPLE_RATE)).sin() * 8192.0) as i16;
            sample.copy_from_slice(&value.to_le_bytes());
            phase = (phase + 440) % SAMPLE_RATE;
        }
        wire.clear();
        Frame::Audio {
            seq,
            timestamp_us,
            pcm: &pcm,
        }
        .encode(&mut wire)?;
        socket.write_all(&wire).await?;
        seq = seq.wrapping_add(1);
        timestamp_us = timestamp_us.saturating_add(10_000);
    }
}
