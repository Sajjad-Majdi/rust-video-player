//! The film window and the music window are two processes with the same data files. A save writes only what this
//! process changed since it last read or wrote the file; the rest stays as the other process left it.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

use crate::core::paths::write_atomic;

/// What each file looked like to this process the last time.
fn known() -> std::sync::MutexGuard<'static, HashMap<PathBuf, String>> {
    static KNOWN: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    KNOWN.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

pub fn read(path: &Path) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    set_known(path, text.clone());
    Ok(text)
}

pub fn set_known(path: &Path, text: String) {
    known().insert(path.to_path_buf(), text);
}

/// Only one process at a time reads and writes the data files.
struct FileLock(HANDLE);

impl FileLock {
    fn take() -> Option<Self> {
        unsafe {
            let h = CreateMutexW(None, false, w!(r"Local\RustVideoPlayer.Data.v1")).ok()?;
            WaitForSingleObject(h, 2000);
            Some(Self(h))
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Saves `bytes`, merged with what the other process wrote. `false` = nothing had changed here.
pub fn save(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let mine = String::from_utf8_lossy(bytes).into_owned();
    let base = known().get(path).cloned().unwrap_or_default();
    if mine == base && path.exists() {
        return Ok(false);
    }
    let _lock = FileLock::take();
    match fs::read_to_string(path) {
        Ok(disk) if disk != base => write_atomic(path, &merge(&base, &mine, &disk).unwrap_or_else(|| bytes.to_vec()))?,
        _ => write_atomic(path, bytes)?,
    }
    set_known(path, mine);
    Ok(true)
}

fn merge(base: &str, mine: &str, disk: &str) -> Option<Vec<u8>> {
    let obj = |t: &str| serde_json::from_str::<Map<String, Value>>(t).ok();
    let (mine, disk) = (obj(mine)?, obj(disk)?);
    let base = obj(base).unwrap_or_default();
    let mut out = Map::new();
    for (k, v) in mine {
        let merged = match (&v, disk.get(&k)) {
            (Value::Array(m), Some(Value::Array(d))) if k == "entries" || k == "folders" => {
                let none = Vec::new();
                Value::Array(merge_rows(base.get(&k).and_then(Value::as_array).unwrap_or(&none), m, d))
            }
            (_, Some(d)) if base.get(&k) == Some(&v) => d.clone(),
            _ => v,
        };
        out.insert(k, merged);
    }
    serde_json::to_vec_pretty(&out).ok()
}

fn merge_rows(base: &[Value], mine: &[Value], disk: &[Value]) -> Vec<Value> {
    // A folder has one order for its films and one for its songs.
    let id = |v: &Value| {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        (s("path_key"), s("folder_key"), v.get("music").and_then(Value::as_bool).unwrap_or(false))
    };
    let map = |rows: &[Value]| rows.iter().map(|v| (id(v), v.clone())).collect::<HashMap<_, _>>();
    let (b, m) = (map(base), map(mine));
    // Rows this process removed or changed go out, its new and changed rows come in.
    let mut out: Vec<Value> = disk
        .iter()
        .filter(|v| {
            let k = id(v);
            m.get(&k) == b.get(&k)
        })
        .cloned()
        .collect();
    out.extend(mine.iter().filter(|v| b.get(&id(v)) != Some(v)).cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_processes_keep_each_others_settings() {
        let base = r#"{"theme":"frost","volume":100.0,"muted":false}"#;
        let film = r#"{"theme":"sage","volume":100.0,"muted":false}"#;
        // The music window saved its own change first.
        let disk = r#"{"theme":"frost","volume":60.0,"muted":false,"old_key":1}"#;
        let out: Value = serde_json::from_slice(&merge(base, film, disk).unwrap()).unwrap();
        assert_eq!(out, serde_json::json!({"theme": "sage", "volume": 60.0, "muted": false}));
        assert!(merge(base, film, "{broken").is_none());
    }

    #[test]
    fn rows_of_both_processes_stay() {
        let row = |k: &str, p: i32| serde_json::json!({"path_key": k, "position": p});
        let (a, b, c, d) = (row("a", 1), row("b", 1), row("c", 1), row("d", 1));
        // Here: a changed, b removed, c new. There: d new.
        let out = merge_rows(&[a.clone(), b.clone()], &[row("a", 2), c.clone()], &[a, b, d.clone()]);
        assert_eq!(out, vec![d, row("a", 2), c]);
    }

    #[test]
    fn save_merges_with_the_file() {
        let path = std::env::temp_dir().join(format!("rvp_shared_{}.json", std::process::id()));
        fs::write(&path, r#"{"a":1,"b":1}"#).unwrap();
        read(&path).unwrap();
        fs::write(&path, r#"{"a":1,"b":2}"#).unwrap();
        assert!(save(&path, br#"{"a":5,"b":1}"#).unwrap());
        let now = |p: &Path| serde_json::from_str::<Value>(&fs::read_to_string(p).unwrap()).unwrap();
        assert_eq!(now(&path), serde_json::json!({"a": 5, "b": 2}));
        assert!(!save(&path, br#"{"a":5,"b":1}"#).unwrap(), "nothing new");
        assert_eq!(now(&path), serde_json::json!({"a": 5, "b": 2}));
        let _ = fs::remove_file(&path);
    }
}
