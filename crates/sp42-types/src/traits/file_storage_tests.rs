use std::fs;
use std::thread;

use futures::executor::block_on;

use super::{FileStorage, Storage};

#[test]
fn ten_writers_only_publish_complete_checkpoints() -> std::io::Result<()> {
    const LENGTH: usize = 64 * 1024;
    let root = std::env::temp_dir().join(format!("sp42-writers-{}", std::process::id()));
    fs::create_dir(&root)?;
    let storage = FileStorage::new(root.clone());
    let barrier = std::sync::Barrier::new(10);
    thread::scope(|scope| {
        for byte in 1_u8..=10 {
            let storage = storage.clone();
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                block_on(storage.set("key".into(), vec![byte; LENGTH])).expect("publish");
                let bytes = block_on(storage.get("key"))
                    .expect("read")
                    .expect("present");
                assert_eq!(bytes.len(), LENGTH);
                assert!(bytes.iter().all(|&b| b == bytes[0]));
            });
        }
    });
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    fs::remove_dir_all(root)
}

#[test]
fn failed_publish_cleans_up_only_the_owned_file() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("sp42-failed-rename-{}", std::process::id()));
    let storage = FileStorage::new(root.clone());
    let target = storage.key_path("key");
    fs::create_dir_all(&target)?;
    block_on(storage.set("key".into(), vec![1])).expect_err("cannot replace directory");
    assert!(target.is_dir());
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    fs::remove_dir_all(root)
}
