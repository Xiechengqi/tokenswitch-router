use super::MB;
use serde::Deserialize;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Problems,
    All,
}

impl Scope {
    pub(super) fn limits(self) -> (usize, usize) {
        match self {
            Self::Problems => (10 * MB, 3),
            Self::All => (20 * MB, 5),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Problems => "problems.log",
            Self::All => "router.log",
        }
    }
}

pub fn directory(data_dir: &Path) -> PathBuf {
    data_dir.join("router-log")
}

// Pin the directory across opens and renames, including if a symlink is
// swapped in later. Neither the cursor nor a query string supplies a name.
pub(super) struct Directory {
    _handle: File,
    path: PathBuf,
}

impl Directory {
    pub(super) fn open(path: &Path, create: bool) -> io::Result<Self> {
        if create {
            match std::fs::DirBuilder::new().mode(0o700).create(path) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        if create {
            dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        };
        Ok(Self {
            _handle: dir,
            path: path.to_path_buf(),
        })
    }

    pub(super) fn path(&self, scope: Scope, index: usize) -> PathBuf {
        if index == 0 {
            self.path.join(scope.name())
        } else {
            self.path.join(format!("{}.{index}", scope.name()))
        }
    }

    pub(super) fn file(&self, scope: Scope, index: usize, append: bool) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .append(append)
            .create(append)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(scope, index))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(io::Error::other("expected a private regular log file"));
        }
        if append {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(file)
    }

    pub(super) fn rotate(&self, scope: Scope, count: usize) -> io::Result<()> {
        for i in (1..count).rev() {
            match std::fs::rename(self.path(scope, i - 1), self.path(scope, i)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}
