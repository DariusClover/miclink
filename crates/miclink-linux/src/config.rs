use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Usb,
    Bt,
}

impl Transport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Bt => "Bluetooth",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub mode: Transport,
    pub port: u16,
    pub set_default: bool,
    pub rnnoise_enabled: bool,
    pub gain_db: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Transport::Usb,
            port: 5550,
            set_default: false,
            rnnoise_enabled: false,
            gain_db: 0.0,
        }
    }
}

impl Config {
    pub fn gain_mdb(self) -> io::Result<i32> {
        crate::validate_gain_db(f64::from(self.gain_db)).map_err(io::Error::other)?;
        Ok((self.gain_db * 1000.0).round() as i32)
    }

    fn validate(self) -> io::Result<Self> {
        if self.port == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Puerto cero"));
        }
        self.gain_mdb()?;
        Ok(self)
    }
}

fn config_path(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    xdg.map(Path::new)
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.map(Path::new)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .map(|path| path.join("miclink/config.toml"))
}

fn read_config(path: &Path) -> io::Result<Config> {
    let text = fs::read_to_string(path)?;
    let config: Config = toml::from_str(&text).map_err(io::Error::other)?;
    config.validate()
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn write_atomic(
    path: &Path,
    config: Config,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let text = toml::to_string(&config.validate()?).map_err(io::Error::other)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Directorio de configuración inválido"))?;
    fs::create_dir_all(parent)?;
    let (temp, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".miclink-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        before_rename()?;
        fs::rename(&temp, path)
    })();
    if let Err(e) = result {
        if let Err(cleanup) = fs::remove_file(&temp) {
            if cleanup.kind() != io::ErrorKind::NotFound {
                eprintln!("No se pudo retirar {}: {cleanup}", temp.display());
            }
        }
        return Err(e);
    }
    File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| {
            io::Error::other(format!(
                "Configuración reemplazada, sincronización del directorio: {e}"
            ))
        })
}

pub struct Store {
    path: Option<PathBuf>,
    pending: bool,
}

impl Store {
    #[cfg(test)]
    pub fn for_test(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            pending: false,
        }
    }
    pub async fn load() -> (Self, Config) {
        let path = config_path(
            env::var_os("XDG_CONFIG_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
        );
        let config = if let Some(read_path) = path.clone() {
            match tokio::task::spawn_blocking(move || read_config(&read_path)).await {
                Ok(Ok(config)) => config,
                Ok(Err(e)) => {
                    eprintln!("Configuración: {e}. Usando valores predeterminados");
                    Config::default()
                }
                Err(e) => {
                    eprintln!("Configuración: {e}. Usando valores predeterminados");
                    Config::default()
                }
            }
        } else {
            eprintln!("No se pudo resolver el directorio de configuración");
            Config::default()
        };
        (
            Self {
                path,
                pending: false,
            },
            config,
        )
    }

    pub async fn save(&mut self, config: Config) -> io::Result<()> {
        self.pending = true;
        let path = self
            .path
            .clone()
            .ok_or_else(|| io::Error::other("No hay ruta de configuración"))?;
        tokio::task::spawn_blocking(move || write_atomic(&path, config, || Ok(()))).await??;
        self.pending = false;
        Ok(())
    }

    pub async fn flush(&mut self, config: Config) -> io::Result<()> {
        if self.pending {
            self.save(config).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn paths_and_defaults() {
        for xdg in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
            assert_eq!(
                config_path(xdg, Some(OsStr::new("/home/test"))),
                Some(PathBuf::from("/home/test/.config/miclink/config.toml"))
            );
        }
        assert_eq!(
            config_path(Some(OsStr::new("/xdg")), None),
            Some(PathBuf::from("/xdg/miclink/config.toml"))
        );
        assert_eq!(config_path(None, Some(OsStr::new("relative"))), None);
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
        assert_eq!(
            toml::from_str::<Config>("mode = 'bt'").unwrap().mode,
            Transport::Bt
        );
    }

    #[test]
    fn invalid_config_and_ranges() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("config.toml");
        assert!(read_config(&path).is_err());
        for invalid in [
            "mode = 'serve'",
            "port = 0",
            "port = 65536",
            "port = '1'",
            "gain_db = -24.1",
            "gain_db = 18.001",
            "gain_db = nan",
            "gain_db = inf",
            "gain_db = '0'",
            "port = 1\nport = 2",
            "other = true",
            "set_default = 'yes'",
            "mode = [",
        ] {
            fs::write(&path, invalid)?;
            assert!(read_config(&path).is_err(), "{invalid}");
        }
        fs::write(&path, [0xff])?;
        assert!(read_config(&path).is_err());
        for port in [1, 5550, 65535] {
            for (gain, expected) in [
                (-24.0, -24000),
                (18.0, 18000),
                (1.2346, 1235),
                (-1.2346, -1235),
                (3.4565, 3457),
                (-3.4565, -3457),
            ] {
                let config = Config {
                    port,
                    gain_db: gain,
                    ..Config::default()
                };
                write_atomic(&path, config, || Ok(()))?;
                assert_eq!(read_config(&path)?, config);
                assert_eq!(config.gain_mdb()?, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn atomic_persistence() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("miclink/config.toml");
        let before = Config::default();
        let after = Config {
            mode: Transport::Bt,
            gain_db: 3.0,
            ..before
        };
        write_atomic(&path, before, || Ok(()))?;
        assert!(write_atomic(&path, after, || {
            assert_eq!(read_config(&path)?, before);
            Err(io::Error::other("simulated failure"))
        })
        .is_err());
        assert_eq!(read_config(&path)?, before);
        assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
        write_atomic(&path, after, || {
            assert_eq!(read_config(&path)?, before);
            Ok(())
        })?;
        assert_eq!(read_config(&path)?, after);
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        fs::write(&path, "bad TOML")?;
        assert!(read_config(&path).is_err());
        assert_eq!(fs::read_to_string(&path)?, "bad TOML");
        Ok(())
    }

    #[test]
    fn concurrent_reader_sees_complete_snapshots() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("config.toml");
        let a = Config::default();
        let b = Config {
            gain_db: 10.0,
            mode: Transport::Bt,
            ..a
        };
        write_atomic(&path, a, || Ok(()))?;
        std::thread::scope(|scope| -> io::Result<()> {
            let reader = scope.spawn(|| -> io::Result<()> {
                for _ in 0..100 {
                    let current = read_config(&path)?;
                    assert!(current == a || current == b);
                    std::thread::yield_now();
                }
                Ok(())
            });
            for current in [b, a, b, a, b] {
                write_atomic(&path, current, || Ok(()))?;
            }
            reader.join().unwrap()?;
            Ok(())
        })?;
        assert_eq!(read_config(&path)?, b);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn ordered_saves_and_retry() -> io::Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("config.toml");
        let mut store = Store {
            path: Some(path.clone()),
            pending: false,
        };
        let mut config = Config::default();
        store.save(config).await?;
        config.gain_db = 3.0;
        store.save(config).await?;
        config.gain_db = 6.0;
        store.save(config).await?;
        assert_eq!(read_config(&path)?, config);
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        config.gain_db = 10.0;
        assert!(store.save(config).await.is_err());
        assert!(store.pending);
        fs::remove_dir(&path)?;
        store.flush(config).await?;
        assert_eq!(read_config(&path)?, config);
        Ok(())
    }
}
