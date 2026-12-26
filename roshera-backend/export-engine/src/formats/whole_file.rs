//! A file is written whole or not at all.
//!
//! The bytes go to a new file beside the one asked for, reach the disk, and
//! only then take its name. A write that fails part way (a full disk, a
//! crash) leaves the file that was there as it was.

use shared_types::ExportError;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Put `bytes` at `path`, over whatever is there. All of it is one task that
/// runs to its end: whoever asked may stop waiting, and still nothing half
/// written stays.
pub(crate) async fn write(path: &Path, bytes: Vec<u8>) -> Result<(), ExportError> {
    let at = path.to_path_buf();
    let done = tokio::task::spawn_blocking(move || write_now(&at, &bytes)).await;
    match done {
        Ok(Ok(())) => Ok(()),
        _ => Err(ExportError::FileWriteError {
            path: path.to_string_lossy().to_string(),
        }),
    }
}

fn write_now(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut beside = name.to_os_string();
    beside.push(format!(".{}.part", uuid::Uuid::new_v4().simple()));
    let part: PathBuf = path.with_file_name(beside);
    let done = into_place(&part, path, bytes);
    if done.is_err() {
        // What is left of it is of no use; the write has failed either way.
        let _ = std::fs::remove_file(&part);
    }
    done
}

fn into_place(part: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(part)?;
    file.write_all(bytes)?;
    // Dropping a file promises nothing about the disk: whoever reads it
    // next, or a signature that vouches for it, needs the bytes there.
    file.sync_all()?;
    drop(file);
    std::fs::rename(part, path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Waker};

    /// Whoever asked may stop waiting at any moment: what is there after is
    /// one whole file, the old or the new, and nothing beside it.
    #[test]
    fn a_write_given_up_leaves_one_whole_file() {
        let new = vec![7u8; 8 << 20];
        for wait in [0, 1, 3, 10] {
            let dir = tempfile::tempdir().unwrap();
            let at = dir.path().join("m.ros");
            std::fs::write(&at, b"was here").unwrap();
            let running = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            running.block_on(async {
                let mut writing = Box::pin(write(&at, new.clone()));
                let until = std::time::Instant::now() + std::time::Duration::from_millis(wait);
                let mut cx = Context::from_waker(Waker::noop());
                while writing.as_mut().poll(&mut cx).is_pending() {
                    if std::time::Instant::now() >= until {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            });
            // Waits for what was started.
            drop(running);
            let left: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|f| f.unwrap().file_name())
                .collect();
            assert_eq!(left, ["m.ros"], "given up after {wait} ms");
            let is = std::fs::read(&at).unwrap();
            assert!(is == b"was here" || is == new, "after {wait} ms: a part");
        }
    }
}
