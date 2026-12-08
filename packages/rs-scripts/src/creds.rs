//! The credentials file the scripts keep key material in: `KEY=value` lines a shell can
//! source, in a file only its owner reads. A script writes a secret here before it uses it,
//! so that what it locked or registered stays recoverable whatever happens next.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

/// Append `KEY=value` lines to the mode-600 credentials file. Creates
/// the file if absent; never truncates.
pub fn append_creds(path: &str, lines: &[(String, String)]) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("failed to open creds file {path}: {e}"))?;
    // `.mode(0o600)` only applies to a freshly created inode. If the file
    // already existed with looser permissions, tighten it to 0600 BEFORE
    // writing any secret, so a pre-existing world-readable file cannot
    // silently keep exposing the keys we are about to append.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("failed to enforce mode 600 on {path}: {e}"))?;
    for (k, v) in lines {
        writeln!(f, "{k}={v}").map_err(|e| format!("failed to write creds file: {e}"))?;
    }
    Ok(())
}

/// Read the last value for `key` from a `KEY=value` credentials file.
/// Last-wins, matching how the file is sourced by a shell.
pub fn read_creds_value(path: &str, key: &str) -> Result<Option<String>, String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read creds file {path}: {e}"))?;
    let prefix = format!("{key}=");
    Ok(contents
        .lines()
        .filter_map(|l| l.strip_prefix(&prefix))
        .next_back()
        .map(str::to_string))
}

/// Every `KEY=value` line of a credentials file, the last value of a key winning, as a shell
/// that sources the file sees it.
pub fn read_creds(path: &str) -> Result<BTreeMap<String, String>, String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read creds file {path}: {e}"))?;
    Ok(contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect())
}
