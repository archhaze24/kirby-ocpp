//! Reading a secret (an API token or a key) from a file.

/// Largest key file that is read, in bytes.
const KEY_FILE_MAX: u64 = 64 * 1024;

/// Reads a token or key from `path`: at most 64 KiB of UTF-8, trailing line ends dropped, not
/// empty. `what` names the flag in messages. Warns when the file is readable by others.
pub fn read_key_file(path: &std::path::Path, what: &str) -> Result<String, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(KEY_FILE_MAX + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{what}: cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > KEY_FILE_MAX {
        return Err(format!(
            "{what}: {} is larger than {KEY_FILE_MAX} bytes",
            path.display()
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{what}: {} is not valid UTF-8", path.display()))?;
    let key = text.trim_end_matches(['\n', '\r']);
    if key.is_empty() {
        return Err(format!("{what}: {} is empty", path.display()));
    }
    warn_if_shared(path);
    Ok(key.to_owned())
}

/// Prints a warning when the token file can be read by the group or by others.
#[cfg(unix)]
pub fn warn_if_shared(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path)
        && meta.permissions().mode() & 0o044 != 0
    {
        eprintln!(
            "warning: {} is readable by group or others; chmod 600 it",
            path.display()
        );
    }
}

/// Prints a warning when the token file can be read by the group or by others.
#[cfg(not(unix))]
pub fn warn_if_shared(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_trimmed_bounded_and_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "secret\r\n").unwrap();
        assert_eq!(read_key_file(&path, "--token-file").unwrap(), "secret");
        std::fs::write(&path, "\n").unwrap();
        let error = read_key_file(&path, "--token-file").unwrap_err();
        assert!(error.starts_with("--token-file: ") && error.ends_with("is empty"));
        std::fs::write(&path, vec![b'a'; 64 * 1024 + 1]).unwrap();
        assert!(
            read_key_file(&path, "x")
                .unwrap_err()
                .contains("larger than")
        );
        assert!(read_key_file(&dir.path().join("missing"), "x").is_err());
    }
}
