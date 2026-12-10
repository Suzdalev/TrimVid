use serde::{Deserialize, Serialize};
use std::{env, fs, io::Write, path::PathBuf};

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub show_preview: bool,
    pub ffmpeg_folder: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_preview: true,
            ffmpeg_folder: None,
        }
    }
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        if cfg!(windows) {
            return env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|path| path.join("TrimVid/settings.toml"));
        }
        if cfg!(target_os = "macos") {
            return env::var_os("HOME")
                .map(PathBuf::from)
                .map(|path| path.join("Library/Application Support/TrimVid/settings.toml"));
        }
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|path| path.join(".config"))
            })
            .map(|path| path.join("trimvid/settings.toml"))
    }

    pub fn load() -> Result<Self, String> {
        let path = Self::path().ok_or("Settings directory is unavailable.")?;
        match fs::read_to_string(path) {
            Ok(data) => {
                toml::from_str(&data).map_err(|error| format!("Could not read settings: {error}"))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("Could not read settings: {error}")),
        }
    }

    pub fn save(&self) -> Result<(), Box<dyn std::error::Error>> {
        let path = Self::path().ok_or("Settings directory is unavailable.")?;
        let folder = path.parent().ok_or("Invalid settings path.")?;
        fs::create_dir_all(folder)?;
        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        temporary.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        temporary.persist(path)?;
        Ok(())
    }

    pub fn open_folder() -> Result<(), Box<dyn std::error::Error>> {
        let path = Self::path().ok_or("Settings directory is unavailable.")?;
        let folder = path.parent().ok_or("Invalid settings path.")?;
        fs::create_dir_all(folder)?;
        let browser = if cfg!(windows) {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(browser).arg(folder).spawn()?;
        Ok(())
    }
}
