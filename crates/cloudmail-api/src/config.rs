use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorKind, Result};

pub const DEFAULT_POLL_SECONDS: u32 = 60;

#[derive(Debug, Clone)]
pub struct Config {
    /// The worker.
    pub api_url: String,
    pub api_token: String,
    pub poll_seconds: u32,
}

/// The on-disk config file, all keys optional.
#[derive(Debug, Clone, Default)]
pub struct FileConfig {
    pub api_url: Option<String>,
    /// Kept in the keyring (`keyring::API_TOKEN`), never written here; read from the file only to
    /// move an older version's into the keyring.
    pub api_token: Option<String>,
    pub poll_seconds: Option<u32>,
}

impl FileConfig {
    fn parse(text: &str) -> std::result::Result<Self, String> {
        let mut cfg = Self::default();
        let mut in_root = true;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (idx, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                in_root = false;
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(format!("line {}: expected `key = value`", idx + 1));
            };
            if !in_root {
                continue;
            }
            let key = key.trim();
            let val = val.trim();
            match key {
                "api_url" => cfg.api_url = Some(parse_toml_string(val).map_err(|e| format!("line {}: {e}", idx + 1))?),
                "api_token" => {
                    cfg.api_token = Some(parse_toml_string(val).map_err(|e| format!("line {}: {e}", idx + 1))?)
                }
                "poll_seconds" => {
                    let num = val.split('#').next().unwrap_or("").trim().replace('_', "");
                    cfg.poll_seconds = Some(
                        num.parse::<u32>()
                            .map_err(|e| format!("line {}: invalid poll_seconds: {e}", idx + 1))?,
                    );
                }
                _ => {}
            }
        }
        Ok(cfg)
    }

    fn to_toml(&self) -> String {
        let mut out = String::new();
        if let Some(url) = &self.api_url {
            out.push_str("api_url = \"");
            push_toml_escaped(&mut out, url);
            out.push_str("\"\n");
        }
        if let Some(secs) = self.poll_seconds {
            out.push_str(&format!("poll_seconds = {secs}\n"));
        }
        out
    }
}

fn push_toml_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            c if c.is_control() => out.push_str(&format!(r"\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
}

fn parse_toml_string(raw: &str) -> std::result::Result<String, String> {
    if let Some(rest) = raw.strip_prefix('\'') {
        let Some((body, tail)) = rest.split_once('\'') else {
            return Err("unterminated literal string".into());
        };
        let tail = tail.trim();
        if !tail.is_empty() && !tail.starts_with('#') {
            return Err("unexpected trailing characters after string".into());
        }
        return Ok(body.to_string());
    }
    let Some(rest) = raw.strip_prefix('"') else {
        return Err("expected a quoted string".into());
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let tail = chars.as_str().trim();
                if !tail.is_empty() && !tail.starts_with('#') {
                    return Err("unexpected trailing characters after string".into());
                }
                return Ok(out);
            }
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('b') => out.push('\u{0008}'),
                Some('f') => out.push('\u{000C}'),
                Some('u') => out.push(parse_unicode_escape(&mut chars, 4)?),
                Some('U') => out.push(parse_unicode_escape(&mut chars, 8)?),
                Some(other) => return Err(format!("unknown escape `\\{other}`")),
                None => return Err("unterminated escape".into()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated string".into())
}

fn parse_unicode_escape(chars: &mut std::str::Chars<'_>, len: usize) -> std::result::Result<char, String> {
    let mut hex = String::with_capacity(len);
    for _ in 0..len {
        hex.push(chars.next().ok_or("short unicode escape")?);
    }
    let code = u32::from_str_radix(&hex, 16).map_err(|_| "invalid unicode escape")?;
    char::from_u32(code).ok_or_else(|| "invalid unicode scalar".into())
}

fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
}

/// `~/.config/cloudmail/config.toml`
pub fn path() -> PathBuf {
    config_dir().join("cloudmail").join("config.toml")
}

pub fn read_file(path: &Path) -> Result<Option<FileConfig>> {
    match std::fs::read_to_string(path) {
        Ok(text) => FileConfig::parse(&text)
            .map(Some)
            .map_err(|e| Error::new(ErrorKind::Config, format!("could not parse {}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::new(
            ErrorKind::Config,
            format!("could not read {}: {e}", path.display()),
        )),
    }
}

pub fn save(file: &FileConfig) -> Result<PathBuf> {
    let p = path();
    let text = file.to_toml();
    write_private(&p, &text)
        .map_err(|e| Error::new(ErrorKind::Config, format!("could not write {}: {e}", p.display())))?;
    Ok(p)
}

/// Writes a file atomically, readable only by the current user, without following an existing symlink.
pub(crate) fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "config path has no parent"))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    // An existing directory from an older version may be world-readable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".config-{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        let mut f = opts.open(&tmp)?;
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

const API_URL_ENV: &str = "CLOUDMAIL_API_URL";
const API_TOKEN_ENV: &str = "CLOUDMAIL_API_TOKEN";

fn env_value(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// The environment variables that are set and so override the config file.
pub fn env_overrides() -> Vec<&'static str> {
    [API_URL_ENV, API_TOKEN_ENV]
        .into_iter()
        .filter(|k| env_value(k).is_some())
        .collect()
}

/// Moves the API token an older version wrote into config.toml into the keyring, then rewrites the
/// file without it. Once, on the first load that finds one; fails, leaving the file as it is, when
/// the keyring can't take it.
pub fn migrate_secrets(file: &mut FileConfig) -> Result<bool> {
    let Some(token) = file.api_token.take() else {
        return Ok(false);
    };
    if !token.trim().is_empty() {
        crate::keyring::set(crate::keyring::API_TOKEN, "Cloudmail API token", token.trim()).map_err(|e| {
            Error::new(
                e.kind,
                format!(
                    "{} still holds secrets that belong in the keyring: {}",
                    path().display(),
                    e.message
                ),
            )
        })?;
    }
    save(file)?;
    Ok(true)
}

/// What this machine is called where its token is listed (`cloudmail machine list`): its hostname.
pub fn machine_name() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .chain(std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// The API token kept in the keyring, if any.
pub fn keyring_token() -> Result<Option<String>> {
    crate::keyring::get(crate::keyring::API_TOKEN)
}

/// Loads config: the URL from env (CLOUDMAIL_API_URL) over the file, the token from env (CLOUDMAIL_API_TOKEN)
/// over the keyring.
pub fn load() -> Result<Config> {
    let mut file = read_file(&path())?.unwrap_or_default();
    migrate_secrets(&mut file)?;
    let api_url = env_value(API_URL_ENV).or(file.api_url).filter(|v| !v.trim().is_empty());
    let api_token = match env_value(API_TOKEN_ENV) {
        Some(t) => Some(t),
        // Only an install that has a worker has a token to look for.
        None if api_url.is_some() => crate::keyring::get(crate::keyring::API_TOKEN)?,
        None => None,
    }
    .filter(|v| !v.trim().is_empty());

    let (api_url, api_token) = match (api_url, api_token) {
        (Some(url), Some(token)) => Ok((url, token)),
        (url, _) => Err(Error::new(
            ErrorKind::Config,
            format!(
                "cloudmail isn't configured: {} (or set CLOUDMAIL_API_URL / CLOUDMAIL_API_TOKEN); `cloudmail connect <invite link>` or `cloudmail setup` sets both",
                if url.is_none() {
                    format!("api_url is missing from {}", path().display())
                } else {
                    "the API token isn't in the keyring".to_string()
                }
            ),
        )),
    }?;
    Ok(Config {
        api_url,
        api_token,
        poll_seconds: file.poll_seconds.unwrap_or(DEFAULT_POLL_SECONDS).max(10),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_read_but_never_written() {
        let old = FileConfig::parse(
            "# comment\napi_url = \"https://x\" # inline\napi_token = 't'\npoll_seconds = 30\nunknown = true\n",
        )
        .unwrap();
        assert_eq!(old.api_url.as_deref(), Some("https://x"));
        assert_eq!(
            old.api_token.as_deref(),
            Some("t"),
            "an older file's token can be moved"
        );
        assert_eq!(old.poll_seconds, Some(30));
        let text = old.to_toml();
        assert!(!text.contains("api_token"), "{text}");
        let round = FileConfig::parse(&text).unwrap();
        assert_eq!(round.api_url.as_deref(), Some("https://x"));
        assert_eq!(round.poll_seconds, Some(30));
        assert!(FileConfig::parse("not toml").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn write_private_replaces_atomically_and_never_follows_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("cloudmail-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = dir.join("nested").join("config.toml");
        let victim = dir.join("victim");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&victim, "untouched").unwrap();
        symlink(&victim, &cfg).unwrap();

        write_private(&cfg, "api_url = \"https://example.org\"\n").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(!cfg.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(cfg.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            "api_url = \"https://example.org\"\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
