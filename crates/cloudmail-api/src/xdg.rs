//! XDG base and user directories on Linux without external crates.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// Current user's home directory (`$HOME`, falling back to `getpwuid_r`).
pub fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    let uid = unsafe { libc::geteuid() };
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    let dir = unsafe { (*result).pw_dir };
    if dir.is_null() {
        return None;
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(dir) }.to_bytes();
    (!bytes.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(bytes)))
}

fn xdg_base(var: &str, fallback: &str) -> Option<PathBuf> {
    if let Some(val) = std::env::var_os(var).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(val);
        if path.is_absolute() {
            return Some(path);
        }
    }
    Some(home_dir()?.join(fallback))
}

/// `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_dir() -> Option<PathBuf> {
    xdg_base("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_CACHE_HOME` or `~/.cache`.
pub fn cache_dir() -> Option<PathBuf> {
    xdg_base("XDG_CACHE_HOME", ".cache")
}

/// `$XDG_DATA_HOME` or `~/.local/share`.
pub fn data_dir() -> Option<PathBuf> {
    xdg_base("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_STATE_HOME` or `~/.local/state`.
pub fn state_dir() -> Option<PathBuf> {
    xdg_base("XDG_STATE_HOME", ".local/state")
}

fn expand_home(path: &str, home: &Path) -> PathBuf {
    if path == "~" || path == "$HOME" {
        return home.to_path_buf();
    }
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("$HOME/")) {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    }
}

fn resolve(base: &Path, path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in base.join(path).components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

fn parse_user_dir(contents: &str, name: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let value = line.trim().strip_prefix(name)?.trim_start().strip_prefix('=')?.trim();
        let value = value.strip_prefix('"').unwrap_or(value);
        let value = value.split('"').next().unwrap_or("").trim();
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// The user's Downloads directory (`XDG_DOWNLOAD_DIR`, else `$XDG_CONFIG_HOME/user-dirs.dirs`, else `~/Downloads`).
pub fn download_dir() -> Option<PathBuf> {
    let home = home_dir()?;
    let configured = env_non_empty("XDG_DOWNLOAD_DIR")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            let file = config_dir()?.join("user-dirs.dirs");
            let contents = std::fs::read_to_string(file).ok()?;
            parse_user_dir(&contents, "XDG_DOWNLOAD_DIR")
        });
    Some(match configured {
        Some(val) => resolve(&home, &expand_home(&val, &home)),
        None => home.join("Downloads"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_home_and_parses_user_dirs() {
        let home = Path::new("/home/alice");
        assert_eq!(expand_home("~", home), home);
        assert_eq!(expand_home("$HOME/Downloads", home), Path::new("/home/alice/Downloads"));
        assert_eq!(expand_home("~/dl", home), Path::new("/home/alice/dl"));
        assert_eq!(expand_home("/srv/dl", home), Path::new("/srv/dl"));
        assert_eq!(expand_home("$HOMEWARD/x", home), Path::new("$HOMEWARD/x"));
        assert_eq!(resolve(home, Path::new("a/./b/../dl")), Path::new("/home/alice/a/dl"));

        let sample = "# comment\nXDG_DOWNLOAD_DIRS=\"$HOME/No\"\n  XDG_DOWNLOAD_DIR = \"$HOME/Transfers\"\n";
        assert_eq!(
            parse_user_dir(sample, "XDG_DOWNLOAD_DIR").as_deref(),
            Some("$HOME/Transfers")
        );
        assert_eq!(parse_user_dir("XDG_DOWNLOAD_DIR=\"\"\n", "XDG_DOWNLOAD_DIR"), None);
    }
}
