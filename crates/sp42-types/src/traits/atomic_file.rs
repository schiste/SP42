//! Publish whole checkpoints, even when separate processes share a root.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn create_sibling(target: &Path, sequence: &AtomicU64) -> io::Result<(PathBuf, File)> {
    loop {
        let id = sequence.fetch_add(1, Ordering::Relaxed);
        let temp =
            target.with_file_name(format!(".sp42-checkpoint-{}-{id}.tmp", std::process::id()));
        // The sequence reduces collisions. Exclusive creation provides ownership,
        // including after PID reuse, crashes or a second process in a container.
        match File::create_new(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    // Close the temporary file before either publishing it or cleaning it up.
    let (temp, result) = {
        let (temp, mut file) = create_sibling(target, &SEQUENCE)?;
        (temp, file.write_all(bytes))
    };
    let result = result.and_then(|()| fs::rename(&temp, target));
    if let Err(error) = &result
        && let Err(cleanup) = fs::remove_file(&temp)
        && cleanup.kind() != io::ErrorKind::NotFound
    {
        return Err(io::Error::new(
            error.kind(),
            format!("checkpoint write failed ({error}), cleanup failed ({cleanup})"),
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_creation_skips_another_writers_temporary() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sp42-collide-{}", std::process::id()));
        fs::create_dir(&root)?;
        let target = root.join("checkpoint");
        let (first, file) = create_sibling(&target, &AtomicU64::new(1))?;
        drop(file);
        fs::write(&first, "other writer")?;
        let (second, file) = create_sibling(&target, &AtomicU64::new(1))?;
        drop(file);
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&first)?, "other writer");
        fs::remove_dir_all(root)
    }
}
