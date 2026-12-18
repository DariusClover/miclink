mod audio;
mod bluetooth;
mod config;
mod doctor;
mod dsp;
mod instance;
mod runtime;
mod server;
#[cfg(test)]
mod test_support;
mod tone;
mod tray;
mod usb;

use clap::{parser::ValueSource, ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use std::{
    io,
    process::{ExitCode, Output, Stdio},
    sync::{Arc, LazyLock},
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
const SAMPLES: usize = miclink_proto::FRAME_SAMPLES;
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
    /// Activar supresión de ruido RNNoise
    #[arg(long, global = true)]
    rnnoise: bool,
    /// Ganancia en dB (−24 a +18)
    #[arg(long, global = true, allow_hyphen_values = true, default_value = "0.0", value_parser = parse_gain_db)]
    gain_db: i32,
    /// Silenciar localmente
    #[arg(long, global = true)]
    muted: bool,
}

fn parse_gain_db(value: &str) -> Result<i32, String> {
    let db = value
        .parse::<f64>()
        .map_err(|_| "Ganancia no numérica".to_owned())?;
    validate_gain_db(db)?;
    Ok((db * 1000.0).round() as i32)
}

fn validate_gain_db(db: f64) -> Result<(), String> {
    if !db.is_finite() || !(-24.0..=18.0).contains(&db) {
        return Err("Ganancia fuera de −24 a +18 dB".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Subcommand)]
enum Mode {
    /// Diagnosticar PipeWire, controles y transportes disponibles
    Doctor,
    /// Detectar un teléfono USB y mantener adb reverse
    Usb,
    /// Esperar teléfonos emparejados mediante Bluetooth Classic RFCOMM
    Bt,
    /// Escuchar en localhost sin gestionar ADB
    Serve,
    /// Abrir MicLink en la bandeja del escritorio
    Tray,
    /// Enviar un tono de 440 Hz a un servidor local
    TestTone,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Doctor => "doctor",
            Self::Usb => "usb",
            Self::Bt => "bt",
            Self::Serve => "serve",
            Self::Tray => "tray",
            Self::TestTone => "test-tone",
        }
    }
}

impl Cli {
    fn checked(matches: &ArgMatches) -> clap::error::Result<Self> {
        let cli = Self::from_arg_matches(matches)?;
        if cli.command == Some(Mode::Tray)
            && ["port", "set_default", "rnnoise", "gain_db", "muted"]
                .iter()
                .any(|arg| matches.value_source(arg) == Some(ValueSource::CommandLine))
        {
            return Err(clap::Error::raw(clap::error::ErrorKind::ArgumentConflict,
                "tray usa las preferencias de su menú o config.toml; no admite opciones de audio o puerto"));
        }
        Ok(cli)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let cli = Cli::checked(&Cli::command().get_matches()).unwrap_or_else(|error| error.exit());
    match cli.command.unwrap_or(Mode::Serve) {
        Mode::Doctor => return Ok(doctor::run().await),
        Mode::TestTone => tone::run(cli.port).await?,
        mode => {
            let signals = runtime::Signals::new()?;
            let _lock = match instance::acquire(mode)? {
                instance::Acquisition::Owned(lock) => lock,
                instance::Acquisition::Busy(owner) => {
                    let message = instance::busy_message(owner);
                    if mode == Mode::Tray {
                        instance::notify(&message).await;
                        return Ok(ExitCode::SUCCESS);
                    }
                    eprintln!("{message}");
                    return Ok(ExitCode::from(75));
                }
            };
            if mode == Mode::Tray {
                runtime::run_tray(signals).await?;
                return Ok(ExitCode::SUCCESS);
            }
            runtime::run_headless(
                cli.port,
                mode,
                cli.set_default,
                Arc::new(dsp::AudioControl::new(cli.muted, cli.rnnoise, cli.gain_db)),
                signals,
            )
            .await?
        }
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
    fn l10_dsp_flags() -> clap::error::Result<()> {
        let cli = Cli::try_parse_from(["miclink"])?;
        assert!(!cli.muted && !cli.rnnoise && cli.gain_db == 0);
        for (mode, gain, expected) in [
            ("bt", "-3.5", -3500),
            ("usb", "-24", -24000),
            ("serve", "18", 18000),
        ] {
            let cli =
                Cli::try_parse_from(["miclink", mode, "--gain-db", gain, "--rnnoise", "--muted"])?;
            assert_eq!(cli.gain_db, expected);
            assert!(cli.rnnoise && cli.muted);
            for invalid in ["-24.001", "18.001", "NaN", "-inf", "texto", "--muted"] {
                assert!(Cli::try_parse_from(["miclink", mode, "--gain-db", invalid]).is_err());
            }
        }
        Ok(())
    }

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
