use crate::{command_error, command_output, server::ConnectionState};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, sync::watch, time};
use tokio_util::sync::CancellationToken;

async fn command(program: &Path, args: &[&str]) -> io::Result<String> {
    let mut command = Command::new(program);
    command.args(args);
    let output = command_output(command, time::Instant::now() + Duration::from_secs(3)).await?;
    if !output.status.success() {
        return Err(command_error(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn matches_rule(list: &str, endpoint: &str) -> bool {
    list.lines().any(|line| {
        let mut fields = line.split_whitespace().rev();
        fields.next() == Some(endpoint) && fields.next() == Some(endpoint)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Rule {
    ExternalOrAbsent,
    Owned,
    Unconfirmed,
}

pub struct Tunnel {
    adb: PathBuf,
    serial: Option<String>,
    endpoint: String,
    rule: Rule,
}

impl Tunnel {
    async fn ensure(&mut self, stop: &CancellationToken) -> io::Result<()> {
        // -d excludes emulators and network transports. Pin the first USB serial.
        let detected = command(&self.adb, &["-d", "get-serialno"]).await?;
        if detected.is_empty() || detected == "unknown" {
            return Err(io::Error::other("Esperando autorización USB"));
        }
        let serial = self.serial.get_or_insert_with(|| detected.clone());
        if *serial != detected {
            return Err(io::Error::other(format!("Esperando dispositivo {serial}")));
        }
        let list = command(&self.adb, &["-s", serial, "reverse", "--list"]).await?;
        if !matches_rule(&list, &self.endpoint) {
            self.rule = Rule::ExternalOrAbsent;
            if stop.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let result = command(
                &self.adb,
                &[
                    "-s",
                    serial,
                    "reverse",
                    "--no-rebind",
                    &self.endpoint,
                    &self.endpoint,
                ],
            )
            .await;
            match result {
                Ok(_) => self.rule = Rule::Owned,
                Err(error) => {
                    // A deadline may expire after ADB has received the install request.
                    if error.kind() == io::ErrorKind::TimedOut {
                        self.rule = Rule::Unconfirmed;
                    }
                    return Err(error);
                }
            }
        } else if self.rule == Rule::Unconfirmed {
            return Err(io::Error::other("Propiedad de adb reverse sin confirmar"));
        }
        Ok(())
    }

    pub async fn remove(&mut self) -> io::Result<()> {
        if self.rule == Rule::ExternalOrAbsent {
            return Ok(());
        }
        let serial = self
            .serial
            .as_deref()
            .ok_or_else(|| io::Error::other("ADB sin serial para confirmar la limpieza"))?;
        let list = command(&self.adb, &["-s", serial, "reverse", "--list"]).await?;
        if !matches_rule(&list, &self.endpoint) {
            self.rule = Rule::ExternalOrAbsent;
            return Ok(());
        }
        if self.rule == Rule::Owned {
            let result = command(
                &self.adb,
                &["-s", serial, "reverse", "--remove", &self.endpoint],
            )
            .await;
            if result.is_ok()
                || result
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::TimedOut)
            {
                self.rule = Rule::Unconfirmed;
            }
            result?;
            let list = command(&self.adb, &["-s", serial, "reverse", "--list"]).await?;
            if !matches_rule(&list, &self.endpoint) {
                self.rule = Rule::ExternalOrAbsent;
                return Ok(());
            }
        }
        // Only a known owned rule may be removed. Retry observation if ownership is uncertain.
        Err(io::Error::other(
            "La retirada de adb reverse no está confirmada",
        ))
    }
}

pub async fn monitor(
    port: u16,
    stop: CancellationToken,
    status: watch::Sender<ConnectionState>,
) -> (Tunnel, io::Result<()>) {
    monitor_with(port, stop, status, PathBuf::from("adb")).await
}

async fn monitor_with(
    port: u16,
    stop: CancellationToken,
    status: watch::Sender<ConnectionState>,
    adb: PathBuf,
) -> (Tunnel, io::Result<()>) {
    let mut tunnel = Tunnel {
        adb,
        serial: None,
        endpoint: format!("tcp:{port}"),
        rule: Rule::ExternalOrAbsent,
    };
    let mut backoff = Duration::from_millis(250);
    let mut previous = String::new();
    while !stop.is_cancelled() {
        // Finish any pending install before handling shutdown so ownership is known.
        let ensured = tunnel.ensure(&stop).await;
        if stop.is_cancelled() {
            break;
        }
        let (state, delay) = match ensured {
            Ok(()) => {
                backoff = Duration::from_millis(250);
                set_waiting_status(&status, ConnectionState::Waiting);
                (
                    format!("activo en {}", tunnel.serial.as_deref().unwrap_or_default()),
                    Duration::from_secs(1),
                )
            }
            Err(e) => {
                let delay = backoff;
                set_waiting_status(&status, ConnectionState::Error(format!("USB: {e}")));
                backoff = (backoff * 2).min(Duration::from_secs(5));
                (format!("en espera ({e})"), delay)
            }
        };
        if previous != state {
            eprintln!("USB: {state}");
            previous = state;
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = time::sleep(delay) => {}
        }
    }
    let result = tunnel.remove().await;
    (tunnel, result)
}

fn set_waiting_status(status: &watch::Sender<ConnectionState>, next: ConnectionState) {
    status.send_if_modified(|current| {
        if matches!(
            current,
            ConnectionState::Waiting | ConnectionState::Error(_)
        ) && *current != next
        {
            *current = next;
            true
        } else {
            false
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn check_both_ports() {
        assert!(matches_rule("UsbFfs tcp:5550 tcp:5550\n", "tcp:5550"));
        assert!(!matches_rule("UsbFfs tcp:5550 tcp:5551", "tcp:5550"));
        assert!(!matches_rule("UsbFfs tcp:55501 tcp:55501", "tcp:5550"));
    }

    fn fake_adb(dir: &TempDir, body: &str) -> io::Result<PathBuf> {
        let path = dir.path().join("adb");
        fs::write(
            &path,
            format!("#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\n{body}\n"),
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    }

    async fn wait_file(path: &Path) -> io::Result<()> {
        time::timeout(Duration::from_secs(3), async {
            while !path.exists() {
                time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    const ADB: &str = r#"
case "$*" in
    '-d get-serialno') echo phone;;
    '-s phone reverse --list') touch queried; if [ -f rule ]; then echo 'UsbFfs tcp:5550 tcp:5550'; fi;;
    '-s phone reverse --no-rebind tcp:5550 tcp:5550')
        echo $$ > installing; sleep 0.15; touch rule; echo installed >> log;;
    '-s phone reverse --remove tcp:5550') rm rule; echo removed >> log;;
    *) exit 1;;
esac
exit 0
"#;

    #[tokio::test]
    async fn cancel_install_and_reap_owned_rule() -> io::Result<()> {
        let dir = TempDir::new()?;
        let adb = fake_adb(&dir, ADB)?;
        let stop = CancellationToken::new();
        let state = watch::channel(ConnectionState::Waiting).0;
        let task = tokio::spawn(monitor_with(5550, stop.clone(), state, adb));
        wait_file(&dir.path().join("installing")).await?;
        stop.cancel();
        let (tunnel, result) = time::timeout(Duration::from_secs(6), task).await??;
        result?;
        assert_eq!(tunnel.rule, Rule::ExternalOrAbsent);
        assert!(!dir.path().join("rule").exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("log"))?,
            "installed\nremoved\n"
        );
        let pid = fs::read_to_string(dir.path().join("installing"))?;
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        Ok(())
    }

    #[tokio::test]
    async fn external_rule_and_backoff_are_cancelled_safely() -> io::Result<()> {
        let dir = TempDir::new()?;
        fs::write(dir.path().join("rule"), "external")?;
        let stop = CancellationToken::new();
        let task = tokio::spawn(monitor_with(
            5550,
            stop.clone(),
            watch::channel(ConnectionState::Waiting).0,
            fake_adb(&dir, ADB)?,
        ));
        wait_file(&dir.path().join("queried")).await?;
        stop.cancel();
        let (_, result) = time::timeout(Duration::from_secs(3), task).await??;
        result?;
        assert_eq!(fs::read_to_string(dir.path().join("rule"))?, "external");
        assert!(!dir.path().join("log").exists());

        let stop = CancellationToken::new();
        let (status, mut rx) = watch::channel(ConnectionState::Waiting);
        let task = tokio::spawn(monitor_with(
            5550,
            stop.clone(),
            status,
            fake_adb(&dir, "echo unavailable >&2; exit 1")?,
        ));
        time::timeout(
            Duration::from_secs(3),
            rx.wait_for(|state| matches!(state, ConnectionState::Error(_))),
        )
        .await?
        .map_err(io::Error::other)?;
        stop.cancel();
        let (_, result) = time::timeout(Duration::from_secs(1), task).await??;
        result?;
        Ok(())
    }

    #[tokio::test]
    async fn cancel_during_rule_query_does_not_install() -> io::Result<()> {
        let dir = TempDir::new()?;
        let slow_query = ADB.replace("touch queried;", "touch queried; sleep 0.15;");
        let stop = CancellationToken::new();
        let task = tokio::spawn(monitor_with(
            5550,
            stop.clone(),
            watch::channel(ConnectionState::Waiting).0,
            fake_adb(&dir, &slow_query)?,
        ));
        wait_file(&dir.path().join("queried")).await?;
        stop.cancel();
        let (tunnel, result) = time::timeout(Duration::from_secs(3), task).await??;
        result?;
        assert_eq!(tunnel.rule, Rule::ExternalOrAbsent);
        assert!(!dir.path().join("installing").exists());
        assert!(!dir.path().join("rule").exists());
        Ok(())
    }

    #[tokio::test]
    async fn timed_out_install_blocks_cleanup_until_absence_is_confirmed() -> io::Result<()> {
        let dir = TempDir::new()?;
        let timeout_install = ADB.replace(
            "sleep 0.15; touch rule; echo installed >> log",
            "touch rule; exec sleep 30",
        );
        let stop = CancellationToken::new();
        let task = tokio::spawn(monitor_with(
            5550,
            stop.clone(),
            watch::channel(ConnectionState::Waiting).0,
            fake_adb(&dir, &timeout_install)?,
        ));
        wait_file(&dir.path().join("installing")).await?;
        stop.cancel();
        let (mut tunnel, result) = time::timeout(Duration::from_secs(6), task).await??;
        assert!(result.is_err());
        assert_eq!(tunnel.rule, Rule::Unconfirmed);
        let pid = fs::read_to_string(dir.path().join("installing"))?;
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        assert!(dir.path().join("rule").exists());
        assert!(tunnel.remove().await.is_err());
        assert!(!dir.path().join("log").exists());
        fs::remove_file(dir.path().join("rule"))?;
        tunnel.remove().await?;
        assert_eq!(tunnel.rule, Rule::ExternalOrAbsent);
        Ok(())
    }
}
