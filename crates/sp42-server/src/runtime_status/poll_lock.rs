//! Poll leases are shared by all servers using a runtime directory. The scope
//! starts before loading the continuation and ends after the atomic publish.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use sp42_types::{FileStorage, StorageError};

use super::file_lock::try_lock;

pub(crate) async fn lock_poll(
    storage: &FileStorage,
    wiki_id: &str,
) -> Result<fs::File, StorageError> {
    let result = tokio::time::timeout(Duration::from_secs(5), acquire(storage.root(), wiki_id))
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
    result.map_err(|error| {
        tracing::warn!(kind = ?error.kind(), wiki_id, "backlog poll lock unavailable");
        StorageError::Operation {
            message: "backlog poll lock unavailable".into(),
        }
    })
}

async fn acquire(root: &Path, wiki_id: &str) -> io::Result<fs::File> {
    let mut name = String::from(".poll-");
    for byte in wiki_id.as_bytes() {
        write!(name, "{byte:02x}").expect("writing to a String is infallible");
    }
    name.push_str(".lock");
    let path = root.join(name);
    // Contenders sleep on the async timer, leaving the blocking pool free
    // for the active poll and unrelated work. Cancellation drops the handle.
    loop {
        let path = path.clone();
        let attempt = tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            try_lock(&path)
        })
        .await
        .map_err(io::Error::other)?;
        match attempt {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::future::join_all;
    use sp42_types::Storage;

    use super::*;

    #[tokio::test]
    async fn ten_pollers_each_advance_the_latest_cursor() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sp42-polls-{}", std::process::id()));
        fs::create_dir(&root)?;
        let storage = FileStorage::new(root.clone());
        let mut cursors = join_all((0..10).map(|_| {
            let storage = FileStorage::new(root.clone());
            async move {
                let _lease = lock_poll(&storage, "frwiki").await.expect("lease");
                let previous = storage.get("cursor").await.expect("read");
                let next = previous.map_or(1, |bytes| bytes[0] + 1);
                tokio::task::yield_now().await;
                storage
                    .set("cursor".into(), vec![next])
                    .await
                    .expect("write");
                next
            }
        }))
        .await;
        assert_eq!(storage.get("cursor").await.expect("read"), Some(vec![10]));
        cursors.sort_unstable();
        assert_eq!(cursors, (1..=10).collect::<Vec<_>>());
        fs::remove_dir_all(root)
    }

    #[tokio::test]
    async fn poll_lease_is_scoped_and_released_on_cancellation() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sp42-poll-cancel-{}", std::process::id()));
        fs::create_dir(&root)?;
        let storage = FileStorage::new(root.clone());
        let second = FileStorage::new(root.join("second"));
        let lease = lock_poll(&storage, "frwiki").await.expect("lease");
        drop(lock_poll(&storage, "enwiki").await.expect("other wiki"));
        drop(lock_poll(&second, "frwiki").await.expect("other root"));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), lock_poll(&storage, "frwiki"))
                .await
                .is_err()
        );
        let held = async move {
            let _lease = lease;
            std::future::pending::<()>().await;
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(20), held)
                .await
                .is_err()
        );
        drop(lock_poll(&storage, "frwiki").await.expect("released"));
        fs::remove_dir_all(root)
    }
}
