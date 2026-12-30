//! Atomic, lock-guarded storage for session state files.
use crate::model::SessionState;
use anyhow::{Context, bail};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const LOCK_WAIT: Duration = Duration::from_millis(250);

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn json_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn lock_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lock"))
}

/// Windows refuses some opens and renames while another handle has the file open.
fn is_sharing_error(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

pub fn read(dir: &Path, launch_id: &str) -> Option<SessionState> {
    if !valid_id(launch_id) {
        return None;
    }
    let path = json_path(dir, launch_id);
    let mut tries = 0;
    let bytes = loop {
        match fs::read(&path) {
            Ok(b) => break b,
            Err(e) if is_sharing_error(&e) && tries < 10 => {
                tries += 1;
                sleep(Duration::from_millis(2));
            }
            Err(_) => return None,
        }
    };
    serde_json::from_slice(&bytes).ok()
}

/// Lock, read, transform, then temp file + rename. `f` returning None skips the write.
pub fn update(
    dir: &Path,
    launch_id: &str,
    f: impl FnOnce(&SessionState) -> Option<SessionState>,
) -> anyhow::Result<()> {
    if !valid_id(launch_id) {
        bail!("invalid launch id {launch_id:?}");
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(dir, launch_id))
        .context("opening lock file")?;
    acquire(&lock)?;
    let prev = read(dir, launch_id).unwrap_or_default();
    let Some(next) = f(&prev) else { return Ok(()) };
    write_atomic(dir, launch_id, &serde_json::to_vec(&next)?)
    // `lock` drops here, which releases the lock.
}

fn acquire(lock: &File) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => sleep(Duration::from_millis(1)),
            Err(TryLockError::WouldBlock) => bail!("state file is locked"),
            Err(TryLockError::Error(e)) => return Err(e).context("locking state file"),
        }
    }
}

fn write_atomic(dir: &Path, id: &str, bytes: &[u8]) -> anyhow::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{id}.{}.{seq}.{}.tmp", std::process::id(), crate::model::now_ms()));
    let result = write_new(&tmp, bytes).and_then(|()| rename_retry(&tmp, &json_path(dir, id)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.context("writing state file")
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)
}

fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if is_sharing_error(&e) && tries < 25 => {
                tries += 1;
                sleep(Duration::from_millis(4));
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn remove(dir: &Path, launch_id: &str) {
    if !valid_id(launch_id) {
        return;
    }
    let _ = fs::remove_file(json_path(dir, launch_id));
    let _ = fs::remove_file(lock_path(dir, launch_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Status;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn round_trip() {
        let d = tmp();
        assert_eq!(read(d.path(), "a1"), None);
        update(d.path(), "a1", |prev| {
            assert_eq!(*prev, SessionState::default());
            Some(SessionState { status: Status::Busy, snippet: "hi".into(), ..Default::default() })
        })
        .unwrap();
        let s = read(d.path(), "a1").unwrap();
        assert_eq!(s.status, Status::Busy);
        assert_eq!(s.snippet, "hi");
        assert_eq!(files(d.path()), ["a1.json", "a1.lock"]);
    }

    #[test]
    fn none_skips_write() {
        let d = tmp();
        update(d.path(), "x", |_| None).unwrap();
        assert!(!json_path(d.path(), "x").exists());
    }

    #[test]
    fn invalid_ids_rejected() {
        let d = tmp();
        for id in ["", "../x", "a.b", "a b", "a/b", "a\\b", "é"] {
            assert!(update(d.path(), id, |_| Some(SessionState::default())).is_err(), "{id:?}");
            assert_eq!(read(d.path(), id), None);
            remove(d.path(), id);
        }
        assert!(files(d.path()).is_empty());
        update(d.path(), "Az09_-", |_| Some(SessionState::default())).unwrap();
    }

    #[test]
    fn corrupt_file_reads_as_none_and_updates_from_default() {
        let d = tmp();
        let path = json_path(d.path(), "c");
        for junk in ["", "{", "not json", "{\"status\": 5}", "[1,2]"] {
            fs::write(&path, junk).unwrap();
            assert_eq!(read(d.path(), "c"), None, "{junk:?}");
            update(d.path(), "c", |prev| {
                assert_eq!(*prev, SessionState::default());
                None
            })
            .unwrap();
        }
        update(d.path(), "c", |_| Some(SessionState { ended: true, ..Default::default() })).unwrap();
        assert!(read(d.path(), "c").unwrap().ended);
    }

    #[test]
    fn remove_deletes_both_and_ignores_missing() {
        let d = tmp();
        update(d.path(), "r", |_| Some(SessionState::default())).unwrap();
        remove(d.path(), "r");
        assert!(files(d.path()).is_empty());
        remove(d.path(), "r");
        remove(&d.path().join("missing"), "r");
    }

    #[test]
    fn held_lock_gives_error_without_writing() {
        let d = tmp();
        let held = File::create(lock_path(d.path(), "h")).unwrap();
        held.lock().unwrap();
        let start = Instant::now();
        let r = update(d.path(), "h", |_| Some(SessionState::default()));
        assert!(r.is_err());
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert!(!json_path(d.path(), "h").exists());
        held.unlock().unwrap();
        update(d.path(), "h", |_| Some(SessionState::default())).unwrap();
    }

    #[test]
    fn twelve_threads_lose_no_update() {
        let d = tmp();
        let dir = Arc::new(d.path().to_path_buf());
        let per_thread = 25;
        let handles: Vec<_> = (0..12)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for _ in 0..per_thread {
                        // A caller that must not drop an update retries on lock timeout.
                        while update(&dir, "same", |prev| {
                            let mut s = prev.clone();
                            s.since_ms += 1;
                            Some(s)
                        })
                        .is_err()
                        {}
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(read(&dir, "same").unwrap().since_ms, 12 * per_thread);
        assert_eq!(files(&dir), ["same.json", "same.lock"]);
    }

    #[test]
    fn readers_never_see_partial_json() {
        let d = tmp();
        let dir = d.path().to_path_buf();
        update(&dir, "p", |_| Some(SessionState::default())).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (dir, stop) = (dir.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut seen = 0;
                    while !stop.load(Ordering::Relaxed) {
                        // Raw read: an open refused by a sharing violation is fine, partial content is not.
                        if let Ok(bytes) = fs::read(json_path(&dir, "p")) {
                            let s: SessionState = serde_json::from_slice(&bytes).expect("partial JSON");
                            assert_eq!(s.snippet.len(), s.since_ms as usize % 7 * 10_000);
                            seen += 1;
                        }
                        assert!(read(&dir, "p").is_some());
                    }
                    seen
                })
            })
            .collect();
        for i in 1..=200u64 {
            update(&dir, "p", |_| {
                let snippet = "x".repeat(i as usize % 7 * 10_000);
                Some(SessionState { since_ms: i, snippet, ..Default::default() })
            })
            .unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        for r in readers {
            assert!(r.join().unwrap() > 0);
        }
    }
}
