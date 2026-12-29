use std::fs;
use std::io;
use std::sync::Barrier;
use std::thread;

use super::{LOCAL_ENV_FILE_NAME, WRITABLE_CREDENTIAL_KEYS, merge_credentials_at};

#[test]
fn ten_credential_merges_keep_original_lines_and_all_grants() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("sp42-merges-{}", std::process::id()));
    fs::create_dir(&root)?;
    let file = root.join(LOCAL_ENV_FILE_NAME);
    fs::write(&file, "# keep this\nEXISTING=untouched\n")?;
    let barrier = Barrier::new(10);
    thread::scope(|scope| {
        for index in 0..10 {
            let file = &file;
            let barrier = &barrier;
            scope.spawn(move || {
                let key = WRITABLE_CREDENTIAL_KEYS[index % WRITABLE_CREDENTIAL_KEYS.len()];
                barrier.wait();
                merge_credentials_at(file, &[(key.to_owned(), format!("grant-{index}"))])
                    .expect("merge");
            });
        }
    });
    let text = fs::read_to_string(file)?;
    assert!(text.starts_with("# keep this\nEXISTING=untouched\n"));
    for key in WRITABLE_CREDENTIAL_KEYS {
        assert_eq!(text.matches(&format!("{key}=grant-")).count(), 1);
    }
    // Only the credential file and its stable lock should remain.
    assert_eq!(fs::read_dir(&root)?.count(), 2);
    fs::remove_dir_all(root)
}

#[cfg(unix)]
#[test]
fn credential_symlinks_are_never_followed_or_replaced() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("sp42-links-{}", std::process::id()));
    fs::create_dir(&root)?;
    let file = root.join(LOCAL_ENV_FILE_NAME);
    let other = root.join("original");
    fs::write(&other, "unchanged")?;
    std::os::unix::fs::symlink(&other, &file)?;
    let result = merge_credentials_at(&file, &[("WIKIMEDIA_ACCESS_TOKEN".into(), "new".into())]);
    assert_eq!(
        result.expect_err("symlink rejected").kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(fs::read_link(&file)?, other);
    assert_eq!(fs::read_to_string(&other)?, "unchanged");
    fs::remove_dir_all(root)
}

#[test]
fn unreadable_input_survives_credential_merge() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("sp42-bad-input-{}", std::process::id()));
    fs::create_dir(&root)?;
    let file = root.join(LOCAL_ENV_FILE_NAME);
    fs::write(&file, [0xff])?;
    let result = merge_credentials_at(&file, &[("WIKIMEDIA_ACCESS_TOKEN".into(), "new".into())]);
    assert_eq!(
        result.expect_err("invalid text").kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(fs::read(&file)?, [0xff]);
    fs::remove_dir_all(root)
}
