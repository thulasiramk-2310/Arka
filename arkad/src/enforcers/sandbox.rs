use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use arka_shell_common::{BrowserSandbox, SandboxStatus};
use crate::error::ArkadError;
use crate::state::SharedState;
use super::AsyncEnforcer;

/// Identifies a file by device, inode, modification time and size. A package update
/// replaces the file and changes at least one of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileKey { dev: u64, ino: u64, mtime: i64, mtime_nsec: i64, size: u64 }

fn file_key(path: &Path) -> Option<FileKey> {
    let m = std::fs::metadata(path).ok()?;
    Some(FileKey { dev: m.dev(), ino: m.ino(), mtime: m.mtime(), mtime_nsec: m.mtime_nsec(), size: m.size() })
}

/// Where `name` is found: itself when it has a slash, else the first match on PATH.
fn find_program(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    std::env::split_paths(path_var?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Remembers that one exact bubblewrap file ran. Only a success is kept, so a
/// failure is tried again at the next check.
#[derive(Default)]
struct BwrapCache(Mutex<Option<(PathBuf, FileKey)>>);

impl BwrapCache {
    fn is_current(&self, path: &Path) -> bool {
        let Some(key) = file_key(path) else { return false };
        let kept = self.0.lock().unwrap_or_else(|p| p.into_inner());
        matches!(&*kept, Some((p, k)) if p == path && *k == key)
    }

    fn remember(&self, path: &Path) {
        let kept = file_key(path).map(|k| (path.to_path_buf(), k));
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = kept;
    }
}

#[derive(Default)]
pub struct SandboxEnforcer {
    /// The bubblewrap file that last ran `--version` successfully.
    bwrap_ok: BwrapCache,
}

impl SandboxEnforcer {
    pub fn new() -> Self { Self::default() }

    /// Runs `bwrap --version` once per bubblewrap file. While the file's device, inode,
    /// modification time and size stay the same, the earlier success stands and no
    /// process starts.
    async fn has_bwrap(&self) -> bool {
        let file = find_program("bwrap", std::env::var_os("PATH").as_deref());
        if let Some(file) = &file {
            if self.bwrap_ok.is_current(file) {
                return true;
            }
        }
        let ok = crate::command::run("bwrap", &["--version"]).await
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            if let Some(file) = &file {
                self.bwrap_ok.remember(file);
            }
        }
        ok
    }
}

#[async_trait::async_trait]
impl AsyncEnforcer for SandboxEnforcer {
    fn name(&self) -> &'static str { "sandbox" }

    async fn enforce(&self) -> Result<(), ArkadError> {
        // Sandbox is baked in at build time via the Containerfile.
        // Nothing to enforce at runtime.
        Ok(())
    }

    async fn update_state(&self, state: &SharedState) {
        let has_bwrap = self.has_bwrap().await;

        let has_wrapper   = std::path::Path::new("/usr/bin/firefox-sandbox").exists();
        let has_symlink   = std::fs::canonicalize("/usr/bin/firefox")
            .map(|p| p == std::path::Path::new("/usr/bin/firefox-sandbox"))
            .unwrap_or(false);
        let has_unwrapped = std::path::Path::new("/usr/bin/firefox-unwrapped").exists();

        // The wrapper hides /home behind a tmpfs and re-exposes only ~/Downloads,
        // so Firefox's whole profile is discarded on close — the sandbox is
        // Ephemeral, not Persistent. Report it honestly (see docs/PHASE4-SANDBOX.md).
        let browser = if has_wrapper && has_symlink && has_unwrapped {
            BrowserSandbox::Ephemeral
        } else {
            BrowserSandbox::None
        };
        let status = if has_bwrap && has_wrapper && has_symlink && has_unwrapped { SandboxStatus::Active } else { SandboxStatus::Inactive };

        let mut s = state.write().await;
        s.sandbox_status = status;
        s.browser_sandbox = browser;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let d = std::env::temp_dir().join(format!("arkad-sandbox-test-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn the_bwrap_cache_hits_until_the_file_changes() {
        let dir = Dir::new("hit");
        let file = dir.0.join("bwrap");
        std::fs::write(&file, "one").unwrap();
        let cache = BwrapCache::default();
        assert!(!cache.is_current(&file), "nothing remembered yet");
        cache.remember(&file);
        assert!(cache.is_current(&file));
        assert!(cache.is_current(&file));
    }

    #[test]
    fn the_bwrap_cache_is_invalidated_when_the_modification_time_changes() {
        let dir = Dir::new("mtime");
        let file = dir.0.join("bwrap");
        std::fs::write(&file, "one").unwrap();
        let cache = BwrapCache::default();
        cache.remember(&file);
        let f = std::fs::File::options().write(true).open(&file).unwrap();
        let later = std::fs::metadata(&file).unwrap().modified().unwrap() + std::time::Duration::from_secs(60);
        f.set_modified(later).unwrap();
        assert!(!cache.is_current(&file));
        cache.remember(&file);
        assert!(cache.is_current(&file));
    }

    #[test]
    fn the_bwrap_cache_is_invalidated_when_the_file_is_replaced_or_removed() {
        let dir = Dir::new("replace");
        let file = dir.0.join("bwrap");
        std::fs::write(&file, "one").unwrap();
        let cache = BwrapCache::default();
        cache.remember(&file);
        // A new file with the same name has another inode.
        let other = dir.0.join("bwrap.new");
        std::fs::write(&other, "one").unwrap();
        std::fs::rename(&other, &file).unwrap();
        assert!(!cache.is_current(&file));
        cache.remember(&file);
        std::fs::remove_file(&file).unwrap();
        assert!(!cache.is_current(&file));
    }

    #[test]
    fn a_program_is_found_by_path_or_by_name() {
        let dir = Dir::new("find");
        std::fs::write(dir.0.join("bwrap"), "x").unwrap();
        let dirs = std::env::join_paths([dir.0.join("nothing-here"), dir.0.clone()]).unwrap();
        assert_eq!(find_program("bwrap", Some(&dirs)), Some(dir.0.join("bwrap")));
        assert_eq!(find_program("absent", Some(&dirs)), None);
        assert_eq!(find_program("bwrap", None), None);
        assert_eq!(find_program("/opt/bwrap", None), Some(PathBuf::from("/opt/bwrap")));
    }
}
