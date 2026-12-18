#[path = "../src/test_support.rs"]
mod test_support;

use rustix::fs::{flock, FlockOperation};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::TcpListener,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use test_support::{ChildGuard, TempDir};

const BIN: &str = env!("CARGO_BIN_EXE_miclink-linux");

#[test]
fn cli_lock_and_tray_options() -> io::Result<()> {
    let dir = TempDir::new()?;
    let config = dir.path().join("miclink/config.toml");
    fs::create_dir(config.parent().unwrap())?;
    fs::write(&config, "invalid configuration")?;
    let mut lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.path().join("miclink.lock"))?;
    flock(&lock, FlockOperation::NonBlockingLockExclusive)?;
    writeln!(lock, "mode=tray\npid={}", std::process::id())?;
    let command = || {
        let mut cmd = Command::new(BIN);
        cmd.env("XDG_RUNTIME_DIR", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .env("HOME", dir.path())
            .env("PATH", dir.path());
        cmd
    };
    for args in [vec![], vec!["serve"], vec!["bt"], vec!["usb"]] {
        assert_eq!(command().args(args).output()?.status.code(), Some(75));
    }
    let tray = command().arg("tray").output()?;
    assert!(tray.status.success());
    assert!(String::from_utf8_lossy(&tray.stderr).contains("MicLink ya está activo en la bandeja"));
    for args in [
        vec!["tray", "--port", "5550"],
        vec!["--gain-db", "0", "tray"],
        vec!["tray", "--muted"],
        vec!["tray", "--rnnoise"],
        vec!["--set-default", "tray"],
    ] {
        assert_eq!(command().args(args).output()?.status.code(), Some(2));
    }
    assert_ne!(command().arg("doctor").output()?.status.code(), Some(75));
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let mut tone = ChildGuard(
        command()
            .args(["test-tone", "--port", &port.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline && tone.0.try_wait()?.is_none());
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    };
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut header = [0; 29];
    socket.read_exact(&mut header)?;
    assert_eq!(&header[..5], b"MLNK\x02");
    assert_eq!(&header[27..], &[1, 0]);
    tone.0.kill()?;
    tone.0.wait()?;
    assert_eq!(fs::read_to_string(config)?, "invalid configuration");
    Ok(())
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn permissions(path: &Path) -> io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

fn validate_desktop(desktop: &Path) -> io::Result<()> {
    match Command::new("desktop-file-validate").arg(desktop).output() {
        Ok(output) => assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

#[test]
fn personal_install_reinstall_and_arch_package_layout() -> io::Result<()> {
    let dir = TempDir::new()?;
    let package = dir.path().join("tar package");
    let home = dir.path().join("home with spaces");
    let tools = dir.path().join("tools");
    fs::create_dir(&package)?;
    fs::create_dir(&home)?;
    fs::create_dir(&tools)?;
    let root = repo();
    fs::copy(BIN, package.join("miclink-linux"))?;
    for (src, dest) in [
        ("packaging/linux/miclink.desktop", "miclink.desktop"),
        ("packaging/icons/miclink.svg", "miclink.svg"),
        ("scripts/install.sh", "install.sh"),
    ] {
        fs::copy(root.join(src), package.join(dest))?;
    }
    for tool in ["dirname", "mktemp", "install", "rm"] {
        let found = ["/usr/bin", "/bin"]
            .into_iter()
            .map(|dir| Path::new(dir).join(tool))
            .find(|path| path.exists())
            .ok_or_else(|| io::Error::other(tool))?;
        symlink(found, tools.join(tool))?;
    }
    let install = |home: &Path| {
        Command::new("/bin/bash")
            .arg(package.join("install.sh"))
            .current_dir(dir.path())
            .env("HOME", home)
            .env("PATH", &tools)
            .output()
    };
    for _ in 0..2 {
        let result = install(&home)?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stderr.is_empty());
    }
    let binary = home.join(".local/bin/miclink-linux");
    let desktop = home.join(".local/share/applications/miclink.desktop");
    let svg = home.join(".local/share/icons/hicolor/scalable/apps/miclink.svg");
    assert_eq!(permissions(&binary)?, 0o755);
    assert_eq!(permissions(&desktop)?, 0o644);
    assert_eq!(permissions(&svg)?, 0o644);
    assert!(fs::read_to_string(&desktop)?.contains(&format!("Exec=\"{}\" tray", binary.display())));
    assert!(Command::new(&binary)
        .arg("--version")
        .output()?
        .status
        .success());
    validate_desktop(&desktop)?;

    let special = dir.path().join("home space $ ` \\ \" %");
    fs::create_dir(&special)?;
    assert!(install(&special)?.status.success());
    let special_desktop = special.join(".local/share/applications/miclink.desktop");
    let text = fs::read_to_string(&special_desktop)?;
    assert!(text.contains(r#"home space \\$ \\` \\\\ \\" %%/.local/bin/miclink-linux" tray"#));
    validate_desktop(&special_desktop)?;
    assert!(Command::new(special.join(".local/bin/miclink-linux"))
        .arg("--version")
        .output()?
        .status
        .success());

    fs::remove_file(package.join("miclink.svg"))?;
    let absent = dir.path().join("missing resource");
    assert!(!install(&absent)?.status.success());
    assert!(!absent.join(".local/bin/miclink-linux").exists());

    // The package function runs in an isolated directory with a real compiled Linux fixture.
    let srcdir = dir.path().join("src");
    let pkgdir = dir.path().join("pkg");
    fs::create_dir_all(srcdir.join("target/release"))?;
    fs::copy(BIN, srcdir.join("target/release/miclink-linux"))?;
    let result = Command::new("/bin/bash")
        .args(["-c", "source \"$startdir/PKGBUILD\" && package"])
        .env("startdir", root.join("packaging/arch"))
        .env("srcdir", &srcdir)
        .env("pkgdir", &pkgdir)
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (path, mode) in [
        ("usr/bin/miclink-linux", 0o755),
        ("usr/share/applications/miclink.desktop", 0o644),
        ("usr/share/icons/hicolor/scalable/apps/miclink.svg", 0o644),
        ("usr/lib/systemd/user/miclink-linux.service", 0o644),
    ] {
        assert_eq!(permissions(&pkgdir.join(path))?, mode);
    }
    let unit = fs::read_to_string(pkgdir.join("usr/lib/systemd/user/miclink-linux.service"))?;
    assert!(unit.contains("ExecStart=/usr/bin/miclink-linux usb"));
    assert!(unit.contains("RestartPreventExitStatus=75"));
    assert!(!pkgdir
        .join("usr/lib/systemd/user/default.target.wants")
        .exists());
    Ok(())
}
