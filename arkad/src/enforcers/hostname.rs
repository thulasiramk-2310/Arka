use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::ArkadError;
use crate::state::SharedState;
use super::AsyncEnforcer;

const STATIC_HOSTNAME_FILE: &str = "/etc/hostname";

pub struct HostnameEnforcer {
    hostname: String,
    /// Where the static name is stored. Reading it directly costs no process;
    /// `hostnamectl --static` read the same file and woke systemd-hostnamed.
    file: PathBuf,
}

impl HostnameEnforcer {
    pub fn new(cfg: &Config) -> Self {
        Self::with_file(cfg, STATIC_HOSTNAME_FILE)
    }

    fn with_file(cfg: &Config, file: impl Into<PathBuf>) -> Self {
        Self { hostname: cfg.hostname.name.clone(), file: file.into() }
    }

    /// True when the file holds exactly the wanted name. A missing, unreadable
    /// or empty file counts as drift.
    fn matches(&self) -> bool {
        static_name(&self.file).is_some_and(|name| name == self.hostname)
    }
}

/// The first line of the file, trimmed; None when it is missing or empty.
fn static_name(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let name = text.lines().next().unwrap_or("").trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[async_trait::async_trait]
impl AsyncEnforcer for HostnameEnforcer {
    fn name(&self) -> &'static str { "hostname" }

    async fn enforce(&self) -> Result<(), ArkadError> {
        crate::command::run("hostnamectl", &["set-hostname", &self.hostname]).await?;
        Ok(())
    }

    async fn update_state(&self, state: &SharedState) {
        state.write().await.hostname_privacy = self.matches();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ArkadState;
    use std::sync::Arc;

    fn temp_file(tag: &str, content: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("arkad-hostname-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hostname");
        if let Some(c) = content {
            std::fs::write(&file, c).unwrap();
        }
        file
    }

    async fn observe(file: PathBuf) -> bool {
        let e = HostnameEnforcer::with_file(&Config::default(), &file);
        let state = Arc::new(tokio::sync::RwLock::new(ArkadState::default()));
        e.update_state(&state).await;
        let ok = state.read().await.hostname_privacy;
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
        ok
    }

    #[tokio::test]
    async fn the_wanted_name_is_confirmed_with_or_without_a_newline() {
        assert!(observe(temp_file("match", Some("arka\n"))).await);
        assert!(observe(temp_file("match-bare", Some("arka"))).await);
        assert!(observe(temp_file("match-space", Some("  arka \n"))).await);
    }

    #[tokio::test]
    async fn another_name_is_drift() {
        assert!(!observe(temp_file("other", Some("laptop-of-ram\n"))).await);
        assert!(!observe(temp_file("prefix", Some("arka-2\n"))).await);
    }

    #[tokio::test]
    async fn an_empty_file_is_drift() {
        assert!(!observe(temp_file("empty", Some(""))).await);
        assert!(!observe(temp_file("blank", Some("\n  \n"))).await);
    }

    #[tokio::test]
    async fn a_missing_file_is_drift() {
        assert!(!observe(temp_file("missing", None)).await);
    }
}
