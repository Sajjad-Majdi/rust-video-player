//! API key lookup for online subtitle providers (env -> data_dir JSON -> compiled-in).
//! Keys are never printed or logged.

use std::env;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::Deserialize;

const BUILTIN_SUBSOURCE_KEY: &str = "";
const BUILTIN_SUBDL_KEY: &str = "";

pub const ENV_SUBSOURCE_KEY: &str = "RVP_SUBSOURCE_KEY";
pub const ENV_SUBDL_KEY: &str = "RVP_SUBDL_KEY";
pub const KEYS_FILE_NAME: &str = "subtitle-keys.json";

#[derive(Default, Deserialize)]
#[serde(default)]
struct KeysFile {
    subsource: String,
    subdl: String,
}

#[derive(Clone, Default)]
pub struct ProviderKeys {
    pub subsource: Option<String>,
    pub subdl: Option<String>,
}

impl fmt::Debug for ProviderKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderKeys")
            .field("subsource", &self.subsource.as_ref().map(|_| "<set>"))
            .field("subdl", &self.subdl.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl ProviderKeys {
    pub fn load(data_dir: &Path) -> Self {
        Self::load_with_env(data_dir, |k| env::var(k).ok())
    }

    pub fn load_with_env<F>(data_dir: &Path, mut get_env: F) -> Self
    where
        F: FnMut(&str) -> Option<String>,
    {
        let file = fs::read_to_string(data_dir.join(KEYS_FILE_NAME))
            .ok()
            .and_then(|s| serde_json::from_str::<KeysFile>(&s).ok())
            .unwrap_or_default();

        let subsource = first_non_empty([
            get_env(ENV_SUBSOURCE_KEY),
            Some(file.subsource),
            Some(BUILTIN_SUBSOURCE_KEY.to_string()),
        ]);
        let subdl = first_non_empty([
            get_env(ENV_SUBDL_KEY),
            Some(file.subdl),
            Some(BUILTIN_SUBDL_KEY.to_string()),
        ]);

        Self { subsource, subdl }
    }

    pub fn any(&self) -> bool {
        self.subsource.is_some() || self.subdl.is_some()
    }
}

fn first_non_empty<const N: usize>(candidates: [Option<String>; N]) -> Option<String> {
    for c in candidates.into_iter().flatten() {
        let trimmed = c.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("rvp_keys_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_env_then_file_then_empty() {
        let dir = temp_dir("order");
        let empty = ProviderKeys::load_with_env(&dir, |_| None);
        assert!(!empty.any());

        fs::write(
            dir.join(KEYS_FILE_NAME),
            r#"{"subsource":"file_ss","subdl":"file_sd"}"#,
        )
        .unwrap();
        let from_file = ProviderKeys::load_with_env(&dir, |_| None);
        assert_eq!(from_file.subsource.as_deref(), Some("file_ss"));
        assert_eq!(from_file.subdl.as_deref(), Some("file_sd"));
        assert!(from_file.any());

        let from_env = ProviderKeys::load_with_env(&dir, |k| match k {
            ENV_SUBSOURCE_KEY => Some("  env_ss  ".into()),
            ENV_SUBDL_KEY => Some("   ".into()),
            _ => None,
        });
        assert_eq!(from_env.subsource.as_deref(), Some("env_ss"));
        assert_eq!(from_env.subdl.as_deref(), Some("file_sd"));

        // Debug must never leak actual key material.
        let dbg = format!("{from_env:?}");
        assert!(!dbg.contains("env_ss") && !dbg.contains("file_sd"));

        let _ = fs::remove_dir_all(&dir);
    }
}
