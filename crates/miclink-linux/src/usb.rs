use std::{io, time::Duration};
use tokio::{process::Command, sync::oneshot, time};

pub async fn command(program: &str, args: &[&str]) -> io::Result<String> {
    let output = time::timeout(
        Duration::from_secs(3),
        Command::new(program).args(args).kill_on_drop(true).output(),
    )
    .await??;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn matches_rule(list: &str, endpoint: &str) -> bool {
    list.lines().any(|line| {
        let mut fields = line.split_whitespace().rev();
        fields.next() == Some(endpoint) && fields.next() == Some(endpoint)
    })
}

struct Tunnel {
    serial: Option<String>,
    endpoint: String,
    owned: bool,
}

impl Tunnel {
    async fn ensure(&mut self) -> io::Result<()> {
        // -d excludes emulators and network transports. Pin the first USB serial.
        let detected = command("adb", &["-d", "get-serialno"]).await?;
        if detected.is_empty() || detected == "unknown" {
            return Err(io::Error::other("Esperando autorización USB"));
        }
        let serial = self.serial.get_or_insert_with(|| detected.clone());
        if *serial != detected {
            return Err(io::Error::other(format!("Esperando dispositivo {serial}")));
        }
        let list = command("adb", &["-s", serial, "reverse", "--list"]).await?;
        if !matches_rule(&list, &self.endpoint) {
            self.owned = false;
            command(
                "adb",
                &[
                    "-s",
                    serial,
                    "reverse",
                    "--no-rebind",
                    &self.endpoint,
                    &self.endpoint,
                ],
            )
            .await?;
            self.owned = true;
        }
        Ok(())
    }

    async fn remove(&self) -> io::Result<()> {
        if let Some(serial) = &self.serial {
            if self.owned
                && matches_rule(
                    &command("adb", &["-s", serial, "reverse", "--list"]).await?,
                    &self.endpoint,
                )
            {
                command(
                    "adb",
                    &["-s", serial, "reverse", "--remove", &self.endpoint],
                )
                .await?;
            }
        }
        Ok(())
    }
}

pub async fn monitor(port: u16, mut stop: oneshot::Receiver<()>) {
    let mut tunnel = Tunnel {
        serial: None,
        endpoint: format!("tcp:{port}"),
        owned: false,
    };
    let mut backoff = Duration::from_millis(250);
    let mut previous = String::new();
    loop {
        // Finish any pending install before handling shutdown so ownership is known.
        let (state, delay) = match tunnel.ensure().await {
            Ok(()) => {
                backoff = Duration::from_millis(250);
                (
                    format!("activo en {}", tunnel.serial.as_deref().unwrap_or_default()),
                    Duration::from_secs(1),
                )
            }
            Err(e) => {
                let delay = backoff;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                (format!("en espera ({e})"), delay)
            }
        };
        if previous != state {
            eprintln!("USB: {state}");
            previous = state;
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = time::sleep(delay) => {}
        }
    }
    if let Err(e) = tunnel.remove().await {
        eprintln!("No se pudo retirar adb reverse: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_both_ports() {
        assert!(matches_rule("UsbFfs tcp:5550 tcp:5550\n", "tcp:5550"));
        assert!(!matches_rule("UsbFfs tcp:5550 tcp:5551", "tcp:5550"));
        assert!(!matches_rule("UsbFfs tcp:55501 tcp:55501", "tcp:5550"));
    }
}
