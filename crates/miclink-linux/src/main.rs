mod audio;
mod bluetooth;
mod doctor;
mod server;
mod tone;
mod usb;

use clap::{Parser, Subcommand};
use std::{
    io,
    process::{ExitCode, Output, Stdio},
    sync::LazyLock,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout_at, Instant},
};

static VERSION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{} (protocolo {})",
        env!("CARGO_PKG_VERSION"),
        miclink_proto::PROTOCOL_VERSION
    )
});

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

const INTERVAL: Duration = Duration::from_millis(10);
const SAMPLES: usize = 480;
type Block = [i16; SAMPLES];

#[derive(Parser)]
#[command(version = VERSION.as_str(), about = "Micrófono virtual PipeWire. Sin subcomando inicia serve.")]
struct Cli {
    #[command(subcommand)]
    command: Option<Mode>,
    /// Puerto TCP local del enlace
    #[arg(long, global = true, default_value_t = 5550, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    /// Seleccionar MicLink Virtual Mic como entrada predeterminada
    #[arg(long, global = true)]
    set_default: bool,
}

#[derive(Subcommand)]
enum Mode {
    /// Diagnosticar PipeWire, controles y transportes disponibles
    Doctor,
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
async fn main() -> io::Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Mode::Serve) {
        Mode::Doctor => return Ok(doctor::run().await),
        Mode::TestTone => tone::run(cli.port).await?,
        mode => server::run(cli.port, mode, cli.set_default).await?,
    }
    Ok(ExitCode::SUCCESS)
}

// Keep the child handle while draining both pipes so a deadline can kill and reap it.
async fn command_output(mut command: Command, deadline: Instant) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("stderr"))?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let result = timeout_at(deadline, async {
        tokio::try_join!(
            child.wait(),
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err)
        )
    })
    .await;
    match result {
        Ok(Ok((status, _, _))) => Ok(Output {
            status,
            stdout: out,
            stderr: err,
        }),
        other => {
            child.kill().await?;
            match other {
                Ok(Err(e)) => Err(io::Error::other(e)),
                _ => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "plazo de dos segundos agotado",
                )),
            }
        }
    }
}

fn command_error(output: &Output) -> io::Error {
    io::Error::other(format!(
        "{} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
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
