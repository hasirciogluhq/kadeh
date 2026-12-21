use std::path::{Path, PathBuf};

/// On-disk layout. Root is `$KADEH_HOME`, else `~/Library/Application Support/kadeh`.
///
/// ```text
/// <root>/config.toml                  global config (default runtime)
/// <root>/runtimes/<name>/{bin,lib,share}
/// <root>/templates/<runtime>/prefix   clean prefix, cloned into new bottles
/// <root>/bottles/<name>/bottle.toml
/// <root>/bottles/<name>/prefix        WINEPREFIX
/// <root>/sessions/<process-id>/       one dir per run: logs, env, command, sandbox profile
/// <root>/run/kadeh.sock               service socket
/// <root>/run/kadeh.pid
/// <root>/logs/service.log
/// <root>/cache/                       downloads
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// Resolve the root from `$KADEH_HOME` or the default. Does not create anything.
    pub fn discover() -> Self {
        let root = match std::env::var_os("KADEH_HOME") {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => home_dir().join("Library/Application Support/kadeh"),
        };
        Self { root }
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create every top-level dir.
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [
            self.root.clone(),
            self.runtimes(),
            self.templates(),
            self.bottles(),
            self.sessions(),
            self.run_dir(),
            self.logs(),
            self.cache(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }
    pub fn runtimes(&self) -> PathBuf {
        self.root.join("runtimes")
    }
    pub fn runtime(&self, name: &str) -> PathBuf {
        self.runtimes().join(name)
    }
    pub fn templates(&self) -> PathBuf {
        self.root.join("templates")
    }
    pub fn template_prefix(&self, runtime: &str) -> PathBuf {
        self.templates().join(runtime).join("prefix")
    }
    pub fn bottles(&self) -> PathBuf {
        self.root.join("bottles")
    }
    pub fn bottle(&self, name: &str) -> PathBuf {
        self.bottles().join(name)
    }
    pub fn bottle_prefix(&self, name: &str) -> PathBuf {
        self.bottle(name).join("prefix")
    }
    pub fn bottle_config(&self, name: &str) -> PathBuf {
        self.bottle(name).join("bottle.toml")
    }
    pub fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }
    pub fn session(&self, id: u64) -> PathBuf {
        self.sessions().join(id.to_string())
    }
    pub fn run_dir(&self) -> PathBuf {
        self.root.join("run")
    }
    pub fn socket(&self) -> PathBuf {
        self.run_dir().join("kadeh.sock")
    }
    pub fn pid_file(&self) -> PathBuf {
        self.run_dir().join("kadeh.pid")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn service_log(&self) -> PathBuf {
        self.logs().join("service.log")
    }
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }
    /// Graphics components (DXMT, DXVK, ...): `components/<name>/<version>/`.
    pub fn components(&self) -> PathBuf {
        self.root.join("components")
    }
    /// Runtime overlays with extra unix libraries: `overlays/<runtime>/<key>/`.
    pub fn overlays(&self) -> PathBuf {
        self.root.join("overlays")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// `$HOME`, or `/var/empty` when it is unset.
pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/var/empty"))
}
