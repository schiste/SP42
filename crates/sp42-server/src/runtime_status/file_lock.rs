//! Stable advisory lock files for read/modify/replace operations.
//! Never unlink a sidecar. A contender may already have the original inode open.

use std::fs::{self, File};
use std::io;
use std::path::Path;

pub(crate) fn require_regular_or_missing(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to update a symlink or non-regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// A contended lock returns `WouldBlock`. Dropping the handle releases it on
/// ordinary return, request cancellation, and process termination.
pub(crate) fn try_lock(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    require_regular_or_missing(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(path)?;
    file.try_lock()?;
    Ok(file)
}
