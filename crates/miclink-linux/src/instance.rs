use crate::{command_error, command_output, Mode, PROBE_TIMEOUT};
use rustix::{
    fs::{flock, ftruncate, open, FlockOperation, Mode as FileMode, OFlags},
    io::Errno,
};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tokio::{process::Command, time::Instant};

pub enum Acquisition {
    Owned(Instance),
    Busy(Option<Mode>),
}

pub struct Instance {
    _file: File,
}

fn lock_path(xdg: Option<&OsStr>, uid: u32) -> PathBuf {
    if let Some(path) = xdg.map(Path::new).filter(|p| p.is_absolute()) {
        if fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o777 == 0o700)
        {
            return path.join("miclink.lock");
        }
    }
    PathBuf::from(format!("/tmp/miclink-{uid}.lock"))
}

fn owner(text: &str) -> Option<Mode> {
    let mut lines = text.lines();
    let mode = match lines.next()?.strip_prefix("mode=")? {
        "tray" => Mode::Tray,
        "usb" => Mode::Usb,
        "bt" => Mode::Bt,
        "serve" => Mode::Serve,
        _ => return None,
    };
    let pid = lines.next()?.strip_prefix("pid=")?.parse::<u32>().ok()?;
    (pid != 0 && lines.next().is_none() && text.ends_with('\n')).then_some(mode)
}

fn acquire_path(path: &Path, uid: u32, mode: Mode) -> io::Result<Acquisition> {
    let fd = open(
        path,
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        FileMode::RUSR | FileMode::WUSR,
    )?;
    let mut file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Lock de MicLink inválido",
        ));
    }
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            ftruncate(&file, 0)?;
            file.seek(SeekFrom::Start(0))?;
            writeln!(file, "mode={}\npid={}", mode.name(), std::process::id())?;
            Ok(Acquisition::Owned(Instance { _file: file }))
        }
        Err(Errno::WOULDBLOCK) => {
            let mut text = String::new();
            let owner = file
                .take(256)
                .read_to_string(&mut text)
                .ok()
                .and_then(|_| owner(&text));
            Ok(Acquisition::Busy(owner))
        }
        Err(e) => Err(e.into()),
    }
}

pub fn acquire(mode: Mode) -> io::Result<Acquisition> {
    let uid = rustix::process::getuid().as_raw();
    acquire_path(
        &lock_path(env::var_os("XDG_RUNTIME_DIR").as_deref(), uid),
        uid,
        mode,
    )
}

pub fn busy_message(mode: Option<Mode>) -> String {
    match mode {
        Some(Mode::Tray) => "MicLink ya está activo en la bandeja".into(),
        Some(mode) => format!(
            "MicLink ya está activo como servicio o CLI ({})",
            mode.name()
        ),
        None => "MicLink ya está activo".into(),
    }
}

pub async fn notify(message: &str) {
    eprintln!("{message}");
    let mut command = Command::new("notify-send");
    command.args(["MicLink", message]);
    match command_output(command, Instant::now() + PROBE_TIMEOUT).await {
        Ok(output) if !output.status.success() => {
            eprintln!("notify-send: {}", command_error(&output))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => eprintln!("notify-send: {e}"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn contention_and_release() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("miclink.lock");
        let uid = rustix::process::getuid().as_raw();
        assert_eq!(lock_path(Some(dir.path().as_os_str()), uid), path);
        assert_eq!(
            lock_path(Some(OsStr::new("relative")), uid),
            PathBuf::from(format!("/tmp/miclink-{uid}.lock"))
        );
        let Acquisition::Owned(lock) = acquire_path(&path, uid, Mode::Tray)? else {
            panic!("lock");
        };
        let before = fs::read(&path)?;
        for mode in [Mode::Tray, Mode::Usb, Mode::Bt, Mode::Serve] {
            assert!(matches!(
                acquire_path(&path, uid, mode)?,
                Acquisition::Busy(Some(Mode::Tray))
            ));
            assert_eq!(fs::read(&path)?, before);
        }
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        drop(lock);
        assert!(matches!(
            acquire_path(&path, uid, Mode::Usb)?,
            Acquisition::Owned(_)
        ));
        assert!(path.exists());
        Ok(())
    }

    #[test]
    fn unsafe_files_and_partial_metadata() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("lock");
        let target = dir.path().join("target");
        fs::write(&target, "unchanged")?;
        symlink(&target, &path)?;
        let uid = rustix::process::getuid().as_raw();
        assert!(acquire_path(&path, uid, Mode::Tray).is_err());
        assert_eq!(fs::read_to_string(&target)?, "unchanged");
        assert!(acquire_path(&target, uid.wrapping_add(1), Mode::Tray).is_err());
        assert!(acquire_path(dir.path(), uid, Mode::Tray).is_err());
        for text in [
            "",
            "mode=tray",
            "mode=tray\npid=",
            "mode=abc\npid=1\n",
            "mode=bt\npid=0\n",
        ] {
            assert_eq!(owner(text), None);
        }
        assert_eq!(owner("mode=usb\npid=7\n"), Some(Mode::Usb));
        Ok(())
    }

    #[test]
    fn child_lock_holder() -> io::Result<()> {
        let Some(dir) = env::var_os("MICLINK_TEST_LOCK_CHILD") else {
            return Ok(());
        };
        let dir = PathBuf::from(dir);
        let uid = rustix::process::getuid().as_raw();
        let Acquisition::Owned(_lock) = acquire_path(&dir.join("lock"), uid, Mode::Bt)? else {
            panic!("child lock");
        };
        fs::write(dir.join("ready"), "ready")?;
        while !dir.join("release").exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    }

    #[test]
    fn cross_process_contention_normal_exit_and_sigkill() -> io::Result<()> {
        use crate::test_support::ChildGuard;
        use std::{
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        for kill in [false, true] {
            let dir = TempDir::new()?;
            let uid = rustix::process::getuid().as_raw();
            let child = Command::new(env::current_exe()?)
                .args([
                    "--exact",
                    "instance::tests::child_lock_holder",
                    "--nocapture",
                ])
                .env("MICLINK_TEST_LOCK_CHILD", dir.path())
                .stdout(Stdio::null())
                .spawn()?;
            let mut child = ChildGuard(child);
            let deadline = Instant::now() + Duration::from_secs(4);
            while !dir.path().join("ready").exists() {
                assert!(Instant::now() < deadline);
                assert!(child.0.try_wait()?.is_none());
                std::thread::sleep(Duration::from_millis(10));
            }
            let path = dir.path().join("lock");
            for mode in [Mode::Tray, Mode::Usb, Mode::Bt, Mode::Serve] {
                assert!(matches!(
                    acquire_path(&path, uid, mode)?,
                    Acquisition::Busy(Some(Mode::Bt))
                ));
            }
            if kill {
                child.0.kill()?;
            } else {
                fs::write(dir.path().join("release"), "release")?;
            }
            let status = child.0.wait()?;
            assert_eq!(status.success(), !kill);
            assert!(matches!(
                acquire_path(&path, uid, Mode::Tray)?,
                Acquisition::Owned(_)
            ));
        }
        Ok(())
    }
}
