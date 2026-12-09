//! Host-side private state updates. All cooperating writers lock before reading.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};

fn regular_or_missing(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => Err("State target must be a regular file".into()),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Cannot inspect state target: {e}")),
    }
}

pub struct StateLock {
    file: File,
}

impl Drop for StateLock {
    fn drop(&mut self) {
        // On Unix flock belongs to the open file description, not this FD.
        // A concurrent child spawn can briefly retain a duplicate across fork
        // before exec closes it. Release ownership now instead of relying on
        // the last copy of the descriptor being closed.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// A nonblocking observation of an existing lock. Available retains the probe
/// lock until inspection ends; observing never creates or modifies a sidecar.
pub enum LockObservation {
    Held,
    Available { _lock: StateLock },
    Missing,
    Unavailable,
}

impl LockObservation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Available { .. } => "available",
            Self::Missing => "missing",
            Self::Unavailable => "unavailable",
        }
    }
}

fn lock_path(path: &Path) -> Result<std::path::PathBuf, String> {
    let parent = path.parent().ok_or("State target has no parent")?;
    let name = path.file_name().ok_or("State target has no filename")?;
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(name);
    lock_name.push(".lock");
    Ok(parent.join(lock_name))
}

impl StateLock {
    pub fn observe(path: &Path) -> LockObservation {
        let Ok(path) = lock_path(path) else {
            return LockObservation::Unavailable;
        };
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => return LockObservation::Unavailable,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return LockObservation::Missing,
            Err(_) => return LockObservation::Unavailable,
            Ok(_) => {}
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let Ok(file) = options.open(path) else {
            return LockObservation::Unavailable;
        };
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => LockObservation::Available {
                _lock: Self { file },
            },
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                LockObservation::Held
            }
            Err(_) => LockObservation::Unavailable,
        }
    }

    pub fn acquire(path: &Path) -> Result<Self, String> {
        Self::acquire_for(path, Duration::from_secs(5))
    }

    fn acquire_for(path: &Path, timeout: Duration) -> Result<Self, String> {
        let parent = path.parent().ok_or("State target has no parent")?;
        fs::create_dir_all(parent).map_err(|e| format!("Cannot create state directory: {e}"))?;
        let lock_path = lock_path(path)?;
        regular_or_missing(&lock_path)?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options
            .open(lock_path)
            .map_err(|e| format!("Cannot open state lock: {e}"))?;
        let started = Instant::now();
        loop {
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => return Ok(Self { file }),
                Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                    if started.elapsed() >= timeout {
                        return Err("State is busy in another process; retry the operation".into());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("Cannot lock state: {e}")),
            }
        }
    }
}

/// Call while holding the target's StateLock for a read/modify/write operation.
/// The temporary file lives beside the destination so replacement stays atomic.
pub fn write_private(path: &Path, bytes: &[u8], max: u64) -> Result<(), String> {
    if bytes.len() as u64 > max {
        return Err(format!("State exceeds the {max} byte limit"));
    }
    regular_or_missing(path)?;
    let parent = path.parent().ok_or("State target has no parent")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("Cannot create state temporary file: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Cannot restrict state permissions: {e}"))?;
    }
    temporary
        .write_all(bytes)
        .map_err(|e| format!("Cannot write state: {e}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|e| format!("Cannot sync state: {e}"))?;
    temporary
        .persist(path)
        .map_err(|e| format!("Cannot replace state: {}", e.error))?;
    // POSIX requires syncing the parent after rename for directory-entry durability.
    #[cfg(unix)]
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| format!("State replaced but directory sync failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_is_noncreating_nonblocking_and_releases_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing/state.json");
        assert_eq!(StateLock::observe(&path).as_str(), "missing");
        assert!(!path.parent().unwrap().exists());
        let lock = StateLock::acquire(&path).unwrap();
        assert_eq!(StateLock::observe(&path).as_str(), "held");
        drop(lock);
        let observation = StateLock::observe(&path);
        assert_eq!(observation.as_str(), "available");
        assert!(StateLock::acquire_for(&path, Duration::ZERO).is_err());
        drop(observation);
        drop(StateLock::acquire_for(&path, Duration::ZERO).unwrap());
        fs::remove_file(lock_path(&path).unwrap()).unwrap();
        fs::create_dir(lock_path(&path).unwrap()).unwrap();
        assert_eq!(StateLock::observe(&path).as_str(), "unavailable");
    }

    #[cfg(unix)]
    #[test]
    fn dropping_owner_releases_lock_even_while_a_duplicate_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let owner = StateLock::acquire(&path).unwrap();
        // Like an inherited FD between fork and exec, dup refers to the same
        // open-file description but has a lifetime independent of the guard.
        let inherited = owner.file.try_clone().unwrap();
        assert_eq!(StateLock::observe(&path).as_str(), "held");
        drop(owner);
        assert_eq!(StateLock::observe(&path).as_str(), "available");
        drop(inherited);
    }

    #[test]
    fn bounded_replace_and_lock_release() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let lock = StateLock::acquire(&path).unwrap();
        write_private(&path, b"original", 10).unwrap();
        assert!(write_private(&path, b"too many bytes", 10).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(StateLock::acquire_for(&path, Duration::from_millis(20)).is_err());
        drop(lock);
        let _lock = StateLock::acquire(&path).unwrap();
        write_private(&path, b"replaced", 10).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn directory_target_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_private(dir.path(), b"data", 10).is_err());
        assert!(dir.path().is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_targets_and_locks_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        fs::write(&original, "keep").unwrap();
        let target = dir.path().join("state");
        std::os::unix::fs::symlink(&original, &target).unwrap();
        assert!(write_private(&target, b"changed", 10).is_err());
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(&original, dir.path().join(".state.lock")).unwrap();
        assert!(StateLock::acquire(&target).is_err());
        assert_eq!(StateLock::observe(&target).as_str(), "unavailable");
        assert_eq!(fs::read_to_string(&original).unwrap(), "keep");
    }
}
