//! Platform data and cache directories (06 §19.3, §16.10).
//!
//! `LUXGRAPH_DATA_DIR` / `LUXGRAPH_CACHE_DIR` override the platform defaults (tests, portable
//! installs). Without a usable home directory the system temp directory is used.

use std::env;
use std::path::PathBuf;

const APP_DIR: &str = "LuxGraph";
const APP_DIR_XDG: &str = "luxgraph";

fn env_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn home() -> Option<PathBuf> {
    env_dir("HOME").or_else(|| env_dir("USERPROFILE"))
}

fn fallback(sub: &str) -> PathBuf {
    env::temp_dir().join(APP_DIR_XDG).join(sub)
}

/// `<data_dir>`: per-user application data (untitled / read-only autosaves).
///
/// * Linux and other Unix: `$XDG_DATA_HOME/luxgraph` or `~/.local/share/luxgraph`
/// * macOS: `~/Library/Application Support/LuxGraph`
/// * Windows: `%APPDATA%\LuxGraph`
#[must_use]
pub fn data_dir() -> PathBuf {
    if let Some(d) = env_dir("LUXGRAPH_DATA_DIR") {
        return d;
    }
    let platform = if cfg!(windows) {
        env_dir("APPDATA").map(|d| d.join(APP_DIR))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support").join(APP_DIR))
    } else {
        env_dir("XDG_DATA_HOME")
            .or_else(|| home().map(|h| h.join(".local/share")))
            .map(|d| d.join(APP_DIR_XDG))
    };
    platform.unwrap_or_else(|| fallback("data"))
}

/// `<cache_dir>`: per-user caches (zip working copies).
///
/// * Linux and other Unix: `$XDG_CACHE_HOME/luxgraph` or `~/.cache/luxgraph`
/// * macOS: `~/Library/Caches/LuxGraph`
/// * Windows: `%LOCALAPPDATA%\LuxGraph\cache`
#[must_use]
pub fn cache_dir() -> PathBuf {
    if let Some(d) = env_dir("LUXGRAPH_CACHE_DIR") {
        return d;
    }
    let platform = if cfg!(windows) {
        env_dir("LOCALAPPDATA").map(|d| d.join(APP_DIR).join("cache"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Caches").join(APP_DIR))
    } else {
        env_dir("XDG_CACHE_HOME")
            .or_else(|| home().map(|h| h.join(".cache")))
            .map(|d| d.join(APP_DIR_XDG))
    };
    platform.unwrap_or_else(|| fallback("cache"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_are_absolute_and_distinct() {
        let d = data_dir();
        let c = cache_dir();
        assert!(d.is_absolute(), "{}", d.display());
        assert!(c.is_absolute(), "{}", c.display());
        assert_ne!(d, c);
    }
}
