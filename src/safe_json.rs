//! Edits the user's JSON config files with a timestamped backup and rollback.
use anyhow::{Context, bail};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Removes the file when dropped. After the rename there is nothing left to remove.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Returns the backup path, or None when `f` changed nothing.
/// The backup's time is UTC. A UTF-8 BOM is dropped on writing. Errors from `f` are passed on as they are.
pub fn edit(path: &Path, f: impl FnOnce(&mut Value) -> anyhow::Result<()>) -> anyhow::Result<Option<PathBuf>> {
    check_target(path)?;
    let shown = path.display();
    let original = fs::read(path).with_context(|| format!("cannot read {shown}"))?;
    let before = parse_object(&original).with_context(|| format!("cannot edit {shown}"))?;
    let mut value = before.clone();
    f(&mut value)?;
    if value == before {
        return Ok(None);
    }
    if !value.is_object() {
        bail!("the edit of {shown} did not leave a JSON object");
    }
    let mut output = serde_json::to_vec_pretty(&value).context("cannot format the new JSON")?;
    output.push(b'\n');

    let backup = write_backup(path, &original)?;
    let temp = TempFile(temp_path(path));
    write_new(&temp.0, &output).with_context(|| format!("cannot write a temporary file next to {shown}"))?;
    let written = fs::read(&temp.0).context("cannot read the temporary file back")?;
    if !parse_object(&written).is_ok_and(|v| same(&v, &value)) {
        bail!("the new version of {shown} did not verify; nothing was changed");
    }
    check_target(path)?;
    if fs::read(path).with_context(|| format!("cannot read {shown} again"))? != original {
        bail!("{shown} was changed by another program during the edit; nothing was changed");
    }
    fs::rename(&temp.0, path).with_context(|| format!("cannot replace {shown}"))?;
    Ok(Some(backup))
}

fn check_target(path: &Path) -> anyhow::Result<()> {
    let shown = path.display();
    let meta = fs::symlink_metadata(path).with_context(|| format!("cannot open {shown}"))?;
    if meta.is_symlink() {
        bail!("{shown} is a symbolic link; refusing to edit it");
    }
    if !meta.is_file() {
        bail!("{shown} is not a file");
    }
    // The real name too: Windows also opens files by short name or with trailing dots.
    let real = fs::canonicalize(path).with_context(|| format!("cannot open {shown}"))?;
    let is_credentials = |p: &Path| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(".credentials.json"));
    if is_credentials(path) || is_credentials(&real) {
        bail!("refusing to edit a credentials file");
    }
    if meta.permissions().readonly() {
        bail!("{shown} is read-only");
    }
    Ok(())
}

/// Errors give the position only, never the text.
fn parse_object(bytes: &[u8]) -> anyhow::Result<Value> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match serde_json::from_slice::<Value>(bytes) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => bail!("the file is not a JSON object"),
        Err(e) => bail!("the file is not valid JSON (line {}, column {})", e.line(), e.column()),
    }
}

/// Equality that allows for serde_json reading a float back one rounding step off.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) if x.is_f64() && y.is_f64() => {
            let (x, y) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            x == y || (x - y).abs() <= x.abs() * 1e-14
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|((k, x), (l, y))| k == l && same(x, y))
        }
        _ => a == b,
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    with_suffix(path, &format!(".{}-{}-{n}.tmp", std::process::id(), crate::model::now_ms()))
}

/// If the name for this second is taken, uses the next free second.
fn write_backup(path: &Path, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    let now = crate::model::now_ms() / 1000;
    for second in now..now + 100 {
        let backup = with_suffix(path, &format!(".{}.bak", timestamp(second)));
        match write_new(&backup, bytes) {
            Ok(()) => return Ok(backup),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot write {}", backup.display())),
        }
    }
    bail!("too many recent backups of {}", path.display())
}

/// Unix seconds as YYYYMMDD-HHMMSS in UTC.
fn timestamp(secs: u64) -> String {
    let leap = |y: u64| y.is_multiple_of(4) && !y.is_multiple_of(100) || y.is_multiple_of(400);
    let (mut days, time) = (secs / 86400, secs % 86400);
    let mut year = 1970;
    while days >= 365 + leap(year) as u64 {
        days -= 365 + leap(year) as u64;
        year += 1;
    }
    let mut month = 1;
    for len in [31, 28 + leap(year) as u64, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < len {
            break;
        }
        days -= len;
        month += 1;
    }
    format!("{year:04}{month:02}{:02}-{:02}{:02}{:02}", days + 1, time / 3600, time / 60 % 60, time % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn setup(content: impl AsRef<[u8]>) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, content).unwrap();
        (dir, path)
    }

    fn files(dir: &TempDir, suffix: &str) -> usize {
        fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(suffix))
            .count()
    }

    fn set_x(value: &mut Value) -> anyhow::Result<()> {
        value["x"] = json!(1);
        Ok(())
    }

    /// The edit fails, the file keeps `content` and no temp file is left. Returns the full error.
    fn refused(dir: &TempDir, path: &Path, content: &[u8]) -> String {
        let error = format!("{:#}", edit(path, set_x).unwrap_err());
        assert_eq!(fs::read(path).unwrap(), content);
        assert_eq!(files(dir, ".tmp"), 0);
        error
    }

    #[test]
    fn edits_and_backs_up() {
        let original = "{\"zeta\":1,  \"alpha\":{\"b\":[1,2],\"a\":\"é\"}}";
        let (dir, path) = setup(original);
        let backup = edit(&path, set_x).unwrap().unwrap();
        let expected = "{\n  \"zeta\": 1,\n  \"alpha\": {\n    \"b\": [\n      1,\n      2\n    ],\n    \"a\": \"é\"\n  },\n  \"x\": 1\n}\n";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        assert_eq!(files(&dir, ""), 2);

        let name = backup.file_name().unwrap().to_str().unwrap();
        let stamp = name.strip_prefix("settings.json.").unwrap().strip_suffix(".bak").unwrap();
        assert_eq!((stamp.len(), stamp.find('-')), (15, Some(8)));
        assert!(stamp.replace('-', "").chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn unchanged_value_writes_nothing() {
        let original = b"{ \"x\" : 1 }";
        let (dir, path) = setup(original);
        assert_eq!(edit(&path, set_x).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(files(&dir, ""), 1);
    }

    #[test]
    fn quick_edits_get_separate_backups() {
        let (dir, path) = setup("{}");
        for i in 0..4 {
            edit(&path, |v| {
                v["n"] = json!(i);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(files(&dir, ".bak"), 4);
    }

    #[test]
    fn existing_backup_is_not_overwritten() {
        let (dir, path) = setup("{}");
        let now = crate::model::now_ms() / 1000;
        let taken: Vec<_> = (now..now + 5).map(|s| with_suffix(&path, &format!(".{}.bak", timestamp(s)))).collect();
        taken.iter().for_each(|p| fs::write(p, "keep").unwrap());
        let backup = edit(&path, set_x).unwrap().unwrap();
        assert!(!taken.contains(&backup));
        assert!(taken.iter().all(|p| fs::read(p).unwrap() == b"keep"));
        assert_eq!(files(&dir, ".bak"), 6);
    }

    #[test]
    fn bom_is_accepted() {
        let original = b"\xEF\xBB\xBF{\"a\":2}";
        let (_dir, path) = setup(original);
        let backup = edit(&path, set_x).unwrap().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\n  \"a\": 2,\n  \"x\": 1\n}\n");
        assert_eq!(fs::read(backup).unwrap(), original);
    }

    #[test]
    fn invalid_files_are_refused_without_showing_contents() {
        for content in [
            "",
            "{\"token\": \"hunter2\",}",
            "{\"token\": hunter2}",
            "[\"hunter2\"]",
            "\"hunter2\"",
            "{\"a\": 1} hunter2",
        ] {
            let (dir, path) = setup(content);
            let error = refused(&dir, &path, content.as_bytes());
            assert!(!error.contains("hunter2") && !error.contains("token"), "{error}");
            assert_eq!(files(&dir, ""), 1);
        }
        let bad_utf8 = b"{\"a\": \"\xFF\"}";
        let (dir, path) = setup(bad_utf8);
        refused(&dir, &path, bad_utf8);
    }

    #[test]
    fn credentials_missing_files_and_folders_are_refused() {
        let (dir, _) = setup("{}");
        for name in [".credentials.json", ".Credentials.JSON"] {
            let path = dir.path().join(name);
            fs::write(&path, "{}").unwrap();
            assert!(refused(&dir, &path, b"{}").contains("credentials"));
        }
        assert!(edit(&dir.path().join("missing.json"), set_x).is_err());
        assert!(edit(dir.path(), set_x).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn links_are_refused() {
        let (dir, path) = setup("{}");
        let link = dir.path().join("link.json");
        // File links need a privilege; a junction takes the same path through the check.
        if std::os::windows::fs::symlink_file(&path, &link).is_err() {
            let target = dir.path().join("folder");
            fs::create_dir(&target).unwrap();
            let made =
                std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([&link, &target]).output().unwrap();
            assert!(made.status.success());
        }
        let error = edit(&link, set_x).unwrap_err().to_string();
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"{}");
    }

    #[test]
    fn failed_or_bad_edit_changes_nothing() {
        let (dir, path) = setup("{\"a\":1}");
        let result = edit(&path, |v| {
            v["a"] = json!(2);
            bail!("no")
        });
        assert!(result.is_err());
        let result = edit(&path, |v| {
            *v = json!([1]);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{\"a\":1}");
        assert_eq!(files(&dir, ""), 1);
    }

    #[test]
    fn a_change_by_another_program_is_kept() {
        let (dir, path) = setup("{\"a\":1}");
        let error = edit(&path, |v| {
            fs::write(&path, "{\"a\":\"hunter2\"}").unwrap();
            set_x(v)
        })
        .unwrap_err();
        assert!(!format!("{error:#}").contains("hunter2"));
        assert_eq!(fs::read(&path).unwrap(), b"{\"a\":\"hunter2\"}");
        assert_eq!(files(&dir, ".tmp"), 0);
    }

    #[cfg(windows)]
    #[test]
    fn failed_rename_rolls_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, path) = setup("{\"a\":1}");
        // Others may read the file but not replace it while this handle is open.
        const FILE_SHARE_READ: u32 = 1;
        let handle = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path).unwrap();
        assert!(refused(&dir, &path, b"{\"a\":1}").contains("cannot replace"));
        drop(handle);
        edit(&path, set_x).unwrap().unwrap();
    }

    #[test]
    fn read_only_file_is_refused() {
        let (dir, path) = setup("{}");
        let writable = fs::metadata(&path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&path, read_only).unwrap();
        assert!(refused(&dir, &path, b"{}").contains("read-only"));
        fs::set_permissions(&path, writable).unwrap();
    }

    #[test]
    fn long_floats_verify() {
        let costs: Vec<String> = (1..3000).map(|i| format!("{}", i as f64 / 7.3e3)).collect();
        let (_dir, path) = setup(format!("{{\"costs\":[{}]}}", costs.join(",")));
        edit(&path, set_x).unwrap().unwrap();
    }

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(0), "19700101-000000");
        assert_eq!(timestamp(951_782_400), "20000229-000000");
        assert_eq!(timestamp(1_735_689_599), "20241231-235959");
        assert_eq!(timestamp(1_735_689_600), "20250101-000000");
    }
}
