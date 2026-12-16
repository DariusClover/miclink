use super::{command_error, command_output, PROBE_TIMEOUT};
use pipewire as pw;
use std::{
    cell::RefCell,
    io::{self, Write},
    process::ExitCode,
    rc::Rc,
};
use tokio::{
    process::Command,
    time::{self, Instant},
};

type Probe = io::Result<String>;

fn pipewire() -> Probe {
    pw::init();
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(io::Error::other)?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(io::Error::other)?;
    let core = context.connect(None).map_err(io::Error::other)?;
    let result = Rc::new(RefCell::new(None));
    let info = result.clone();
    let error = result.clone();
    let _listener = core
        .add_listener_local()
        .info(move |_| *info.borrow_mut() = Some(Ok("conexión confirmada".into())))
        .error(move |id, _, _, message| {
            if id == pw::core::PW_ID_CORE {
                *error.borrow_mut() = Some(Err(io::Error::other(message.to_owned())));
            }
        })
        .register();
    loop {
        if let Some(result) = result.borrow_mut().take() {
            return result;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let code = mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(remaining));
        if code < 0 {
            let error = io::Error::from_raw_os_error(-code);
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

async fn probe_command(command: Command) -> Probe {
    let output = command_output(command, Instant::now() + PROBE_TIMEOUT).await?;
    if !output.status.success() {
        return Err(command_error(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn libraries() -> Probe {
    let mut cmd = Command::new("ldd");
    cmd.env("LC_ALL", "C").arg(std::env::current_exe()?);
    let listing = probe_command(cmd).await?;
    let mut missing: Vec<_> = listing
        .lines()
        .filter(|line| line.contains("=> not found"))
        .map(str::trim)
        .collect();
    for required in ["libpipewire-0.3.so.0", "libdbus-1.so.3"] {
        if !listing
            .lines()
            .any(|line| line.split_whitespace().next() == Some(required))
        {
            missing.push(required);
        }
    }
    if missing.is_empty() {
        Ok("libpipewire-0.3.so.0 y libdbus-1.so.3 resueltas".into())
    } else {
        Err(io::Error::other(missing.join(", ")))
    }
}

async fn available(program: &str, arg: &str) -> Probe {
    let mut command = Command::new(program);
    command.arg(arg);
    probe_command(command).await.map(|_| "disponible".into())
}

async fn bluetooth() -> Probe {
    let session = bluer::Session::new()
        .await
        .map_err(|e| io::Error::other(format!("bus de sistema inaccesible: {e}")))?;
    let names = session
        .adapter_names()
        .await
        .map_err(|e| io::Error::other(format!("servicio BlueZ inaccesible: {e}")))?;
    if names.is_empty() {
        return Err(io::Error::other("BlueZ activo, sin adaptadores"));
    }
    let mut failure = None;
    for name in names {
        let adapter = session.adapter(&name).map_err(io::Error::other)?;
        match adapter.is_powered().await {
            Ok(true) => return Ok(format!("adaptador {name} encendido")),
            Ok(false) => (),
            Err(e) => failure = Some(io::Error::other(format!("{name}: {e}"))),
        }
    }
    Err(failure.unwrap_or_else(|| io::Error::other("adaptadores Bluetooth apagados")))
}

struct Checks {
    pipewire: Probe,
    libraries: Probe,
    pactl: Probe,
    wpctl: Probe,
    adb: Probe,
    bluetooth: Probe,
}

impl Checks {
    fn report(&self, mut out: impl Write) -> io::Result<ExitCode> {
        let controls = self.pactl.is_ok() || self.wpctl.is_ok();
        let transport = self.adb.is_ok() || self.bluetooth.is_ok();
        for (label, result, optional) in [
            ("PipeWire", &self.pipewire, false),
            ("Bibliotecas", &self.libraries, false),
            ("pactl", &self.pactl, controls),
            ("wpctl", &self.wpctl, controls),
            ("USB (adb version)", &self.adb, transport),
            ("Bluetooth (BlueZ)", &self.bluetooth, transport),
        ] {
            match result {
                Ok(detail) => writeln!(out, "OK · {label}: {detail}")?,
                Err(e) => writeln!(
                    out,
                    "{} · {label}: {e}",
                    if optional { "Advertencia" } else { "Error" }
                )?,
            }
        }
        Ok(
            if self.pipewire.is_ok() && self.libraries.is_ok() && controls && transport {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        )
    }
}

pub(crate) async fn run() -> ExitCode {
    let pipewire = pipewire();
    let (libraries, pactl, wpctl, adb, bluetooth) = tokio::join!(
        libraries(),
        available("pactl", "--version"),
        available("wpctl", "--help"),
        available("adb", "version"),
        time::timeout(PROBE_TIMEOUT, bluetooth()),
    );
    let checks = Checks {
        pipewire,
        libraries,
        pactl,
        wpctl,
        adb,
        bluetooth: bluetooth.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
    };
    checks
        .report(io::stdout().lock())
        .unwrap_or(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_exit_codes_and_diagnostics() -> io::Result<()> {
        let ok = || Ok("disponible".to_owned());
        let missing = || Err(io::ErrorKind::NotFound.into());
        let healthy = || Checks {
            pipewire: ok(),
            libraries: ok(),
            pactl: ok(),
            wpctl: ok(),
            adb: ok(),
            bluetooth: ok(),
        };
        for (checks, expected, message) in [
            (healthy(), ExitCode::SUCCESS, "OK · Bluetooth"),
            (
                Checks {
                    bluetooth: Err(io::Error::other("adaptador apagado")),
                    ..healthy()
                },
                ExitCode::SUCCESS,
                "Advertencia · Bluetooth (BlueZ): adaptador apagado",
            ),
            (
                Checks {
                    adb: missing(),
                    pactl: missing(),
                    ..healthy()
                },
                ExitCode::SUCCESS,
                "Advertencia · USB",
            ),
            (
                Checks {
                    adb: missing(),
                    bluetooth: missing(),
                    ..healthy()
                },
                ExitCode::FAILURE,
                "Error · USB",
            ),
            (
                Checks {
                    pipewire: missing(),
                    ..healthy()
                },
                ExitCode::FAILURE,
                "Error · PipeWire",
            ),
            (
                Checks {
                    libraries: missing(),
                    ..healthy()
                },
                ExitCode::FAILURE,
                "Error · Bibliotecas",
            ),
            (
                Checks {
                    pactl: missing(),
                    wpctl: missing(),
                    ..healthy()
                },
                ExitCode::FAILURE,
                "Error · wpctl",
            ),
        ] {
            let mut output = Vec::new();
            assert_eq!(checks.report(&mut output)?, expected);
            let output = String::from_utf8_lossy(&output);
            assert_eq!(output.lines().count(), 6);
            assert!(output.contains(message), "{output}");
        }
        Ok(())
    }
}
