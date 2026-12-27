//! niri's explicit/user search policy, mapped to Windows. No profile mutation for
//! an explicit CLI or environment path, even when that path does not exist.
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPath {
    pub path: PathBuf,
    pub explicit: bool,
}

pub fn select(
    cli: Option<PathBuf>,
    panereel: Option<OsString>,
    niri: Option<OsString>,
    appdata: Option<OsString>,
) -> ConfigPath {
    let env = panereel
        .filter(|v| !v.is_empty())
        .or_else(|| niri.filter(|v| !v.is_empty()));
    if let Some(path) = cli.or_else(|| env.map(PathBuf::from)) {
        ConfigPath {
            path,
            explicit: true,
        }
    } else {
        let root = appdata.filter(|v| !v.is_empty()).map(PathBuf::from);
        ConfigPath {
            path: profile_config(root.as_deref().unwrap_or(std::path::Path::new("."))),
            explicit: false,
        }
    }
}

// Read an existing Drift profile in place so relative includes still resolve.
pub(super) fn profile_config(root: &std::path::Path) -> PathBuf {
    let current = root.join("PaneReel").join("config.kdl");
    let legacy = root.join("Drift").join("config.kdl");
    if !current.exists() && legacy.is_file() {
        legacy
    } else {
        current
    }
}

pub fn resolve(cli: Option<PathBuf>) -> ConfigPath {
    select(
        cli,
        std::env::var_os("PANEREEL_CONFIG")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("WIRI_CONFIG")),
        std::env::var_os("NIRI_CONFIG"),
        std::env::var_os("APPDATA"),
    )
}

impl ConfigPath {
    /// Returns true only for the process that created the implicit default.
    pub fn create_default(&self) -> std::io::Result<bool> {
        use std::io::Write;
        if self.explicit || self.path.exists() {
            return Ok(false);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.path)
        {
            Ok(mut file) => {
                file.write_all(include_bytes!("../../resources/panereel.kdl"))?;
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn env(s: &str) -> Option<OsString> {
        Some(s.into())
    }
    #[test]
    fn explicit_order_and_empty_environment() {
        let cli = Some(PathBuf::from("cli.kdl"));
        assert_eq!(
            select(cli, env("panereel"), env("niri"), env("profile")).path,
            PathBuf::from("cli.kdl")
        );
        assert_eq!(
            select(None, env("panereel"), env("niri"), env("profile")).path,
            PathBuf::from("panereel")
        );
        assert_eq!(
            select(None, env(""), env("niri"), env("profile")).path,
            PathBuf::from("niri")
        );
        let regular = select(None, env(""), env(""), env("profile"));
        assert!(!regular.explicit);
        assert_eq!(
            regular.path,
            PathBuf::from("profile").join("PaneReel/config.kdl")
        );
    }
    #[test]
    fn current_profile_wins_without_replacing_a_legacy_config() {
        let root = std::env::temp_dir().join(format!("panereel-profile-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let current = root.join("PaneReel").join("config.kdl");
        let legacy = root.join("Drift").join("config.kdl");
        assert_eq!(profile_config(&root), current);
        std::fs::create_dir(root.join("Drift")).unwrap();
        std::fs::write(&legacy, "old profile").unwrap();
        let selected = select(None, None, None, Some(root.clone().into_os_string()));
        assert_eq!(selected.path, legacy);
        assert!(!selected.create_default().unwrap());
        assert!(!current.exists());
        std::fs::create_dir(root.join("PaneReel")).unwrap();
        std::fs::write(&current, "new profile").unwrap();
        assert_eq!(profile_config(&root), current);
        assert_eq!(std::fs::read_to_string(legacy).unwrap(), "old profile");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_missing_file_is_never_created() {
        let missing = ConfigPath {
            path: PathBuf::from(".scratch/nonexistent-c2-explicit/config.kdl"),
            explicit: true,
        };
        assert!(!missing.create_default().unwrap());
        assert!(!missing.path.exists());
    }
}
