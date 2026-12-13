mod audio;
mod server;
mod tone;

use std::{io, time::Duration};

const ADDRESS: &str = "127.0.0.1:5550";
const INTERVAL: Duration = Duration::from_millis(10);
const SAMPLES: usize = 480;
type Block = [i16; SAMPLES];

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (None | Some("serve"), None) => server::run().await,
        (Some("test-tone"), None) => tone::run().await,
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: miclink-linux [serve|test-tone]",
        )),
    }
}
