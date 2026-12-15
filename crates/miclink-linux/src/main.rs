mod audio;
mod bluetooth;
mod server;
mod tone;
mod usb;

use clap::{Parser, Subcommand};
use std::{io, time::Duration};

const INTERVAL: Duration = Duration::from_millis(10);
const SAMPLES: usize = 480;
type Block = [i16; SAMPLES];

#[derive(Parser)]
#[command(about = "Micrófono virtual PipeWire. Sin subcomando inicia serve.")]
struct Cli {
    #[command(subcommand)]
    command: Option<Mode>,
    /// Puerto TCP local del enlace
    #[arg(long, global = true, default_value_t = 5550, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    /// Seleccionar MicLink Virtual Mic como entrada predeterminada con pactl
    #[arg(long, global = true)]
    set_default: bool,
}

#[derive(Subcommand)]
enum Mode {
    /// Detectar un teléfono USB y mantener adb reverse
    Usb,
    /// Esperar teléfonos emparejados mediante Bluetooth Classic RFCOMM
    Bt,
    /// Escuchar en localhost sin gestionar ADB
    Serve,
    /// Enviar un tono de 440 Hz a un servidor local
    TestTone,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Mode::Serve) {
        Mode::TestTone => tone::run(cli.port).await,
        mode => server::run(cli.port, mode, cli.set_default).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_options() -> clap::error::Result<()> {
        let cli = Cli::try_parse_from(["miclink", "bt", "--set-default"])?;
        assert!(matches!(cli.command, Some(Mode::Bt)) && cli.set_default);
        Ok(())
    }

    #[test]
    fn usb_options() -> clap::error::Result<()> {
        assert_eq!(Cli::try_parse_from(["miclink", "usb"])?.port, 5550);
        let cli = Cli::try_parse_from(["miclink", "usb", "--port", "6000", "--set-default"])?;
        assert!(cli.set_default && cli.port == 6000);
        for port in ["0", "65536", "abc"] {
            assert!(Cli::try_parse_from(["miclink", "usb", "--port", port]).is_err());
        }
        Ok(())
    }
}
