//! Receiver-side sanitizing of the relative paths a sender offers.
//!
//! A sender's `rel_path` is untrusted. [`sanitize_rel_path`] turns it into
//! components that are safe to join onto the save folder on every OS, or
//! rejects it.

use unicode_normalization::UnicodeNormalization;

use crate::text::is_invisible_format;

/// Longest allowed path component, in bytes.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Most components a relative path may have.
pub const MAX_DEPTH: usize = 64;

/// Why a relative path was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("path is empty")]
    Empty,
    #[error("absolute paths and drive letters are not allowed")]
    Absolute,
    #[error("`.` and `..` components are not allowed")]
    Traversal,
    #[error("path has an empty component")]
    EmptyComponent,
    #[error("path contains a control character")]
    ControlChar,
    #[error("a path component is longer than 255 bytes")]
    TooLong,
    #[error("path is deeper than 64 components")]
    TooDeep,
}

/// Splits `raw` on `/` and `\` and sanitizes every component.
///
/// Rejects empty paths, absolute paths, drive letters, `.`/`..`, empty
/// components and control characters. Normalizes to Unicode NFC, drops
/// invisible format characters (bidi overrides and the like), replaces
/// characters Windows forbids (`< > : " | ? *`) with `_`, strips trailing
/// dots and spaces, and prefixes Windows reserved names (`CON`, `NUL`,
/// `COM1`, ...) with `_`.
pub fn sanitize_rel_path(raw: &str) -> Result<Vec<String>, PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    if raw.starts_with(['/', '\\']) {
        return Err(PathError::Absolute);
    }
    let parts: Vec<&str> = raw.split(['/', '\\']).collect();
    if parts.len() > MAX_DEPTH {
        return Err(PathError::TooDeep);
    }
    if parts.first().is_some_and(|p| is_drive_prefix(p)) {
        return Err(PathError::Absolute);
    }
    parts.into_iter().map(sanitize_component).collect()
}

/// Sanitizes one path component. See [`sanitize_rel_path`].
pub fn sanitize_component(part: &str) -> Result<String, PathError> {
    if part.is_empty() {
        return Err(PathError::EmptyComponent);
    }
    if part == "." || part == ".." {
        return Err(PathError::Traversal);
    }
    if part.chars().any(char::is_control) {
        return Err(PathError::ControlChar);
    }
    let mut s: String = part
        .nfc()
        .filter(|c| !is_invisible_format(*c))
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect();
    let kept = s.trim_end_matches(['.', ' ']).len();
    s.truncate(kept);
    if s.is_empty() {
        return Err(PathError::EmptyComponent);
    }
    if is_windows_reserved(&s) {
        s.insert(0, '_');
    }
    if s.len() > MAX_COMPONENT_BYTES {
        return Err(PathError::TooLong);
    }
    Ok(s)
}

fn is_drive_prefix(part: &str) -> bool {
    let b = part.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s if s.starts_with("COM") || s.starts_with("LPT") => {
            let mut rest = s[3..].chars();
            matches!(
                (rest.next(), rest.next()),
                (Some('0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(raw: &str) -> Vec<String> {
        sanitize_rel_path(raw).unwrap_or_else(|e| panic!("{raw:?} rejected: {e}"))
    }

    #[test]
    fn plain_paths_pass_through() {
        assert_eq!(ok("photo.jpg"), ["photo.jpg"]);
        assert_eq!(
            ok("Trip 2026/day 1/IMG_0001.HEIC"),
            ["Trip 2026", "day 1", "IMG_0001.HEIC"]
        );
        assert_eq!(ok(".hidden/.env"), [".hidden", ".env"]);
        assert_eq!(ok("اردو/فائل.txt"), ["اردو", "فائل.txt"]);
    }

    #[test]
    fn backslash_is_a_separator() {
        assert_eq!(ok(r"docs\notes\a.txt"), ["docs", "notes", "a.txt"]);
    }

    #[test]
    fn rejects_absolute_and_drive_paths() {
        assert_eq!(sanitize_rel_path("/etc/passwd"), Err(PathError::Absolute));
        assert_eq!(
            sanitize_rel_path(r"\\server\share"),
            Err(PathError::Absolute)
        );
        assert_eq!(sanitize_rel_path(r"C:\Windows"), Err(PathError::Absolute));
        assert_eq!(sanitize_rel_path("c:foo"), Err(PathError::Absolute));
    }

    #[test]
    fn rejects_traversal() {
        assert_eq!(sanitize_rel_path("../x"), Err(PathError::Traversal));
        assert_eq!(sanitize_rel_path("a/../../x"), Err(PathError::Traversal));
        assert_eq!(sanitize_rel_path(r"a\..\x"), Err(PathError::Traversal));
        assert_eq!(sanitize_rel_path("a/./b"), Err(PathError::Traversal));
        // "..." trims to nothing rather than escaping.
        assert_eq!(sanitize_rel_path("a/.../b"), Err(PathError::EmptyComponent));
    }

    #[test]
    fn rejects_empty_and_control() {
        assert_eq!(sanitize_rel_path(""), Err(PathError::Empty));
        assert_eq!(sanitize_rel_path("a//b"), Err(PathError::EmptyComponent));
        assert_eq!(sanitize_rel_path("a/"), Err(PathError::EmptyComponent));
        assert_eq!(sanitize_rel_path("a\0b"), Err(PathError::ControlChar));
        assert_eq!(
            sanitize_rel_path("line\nbreak"),
            Err(PathError::ControlChar)
        );
    }

    #[test]
    fn fixes_windows_unsafe_names() {
        assert_eq!(ok("what? <yes>.txt"), ["what_ _yes_.txt"]);
        assert_eq!(ok("notes. . "), ["notes"]);
        assert_eq!(ok("CON"), ["_CON"]);
        assert_eq!(ok("nul.txt"), ["_nul.txt"]);
        assert_eq!(ok("dir/Com1.log"), ["dir", "_Com1.log"]);
        assert_eq!(ok("COM10"), ["COM10"]);
        assert_eq!(ok("com0.txt"), ["_com0.txt"]);
        assert_eq!(ok("LPT0"), ["_LPT0"]);
        assert_eq!(ok("a\u{2029}b\u{3164}"), ["ab"]);
        assert_eq!(ok("CONSOLE.txt"), ["CONSOLE.txt"]);
        assert_eq!(ok("conin$"), ["_conin$"]);
        assert_eq!(ok("CONOUT$.txt"), ["_CONOUT$.txt"]);
        assert_eq!(ok("COM\u{00B9}"), ["_COM\u{00B9}"]);
        assert_eq!(ok("lpt\u{00B3}.txt"), ["_lpt\u{00B3}.txt"]);
    }

    #[test]
    fn removes_invisible_tricks_and_normalizes() {
        assert_eq!(ok("Invoice\u{202E}fdp.exe"), ["Invoicefdp.exe"]);
        assert_eq!(ok("a\u{200B}b"), ["ab"]);
        // "é" as e + combining accent becomes the single code point.
        assert_eq!(ok("cafe\u{0301}.txt"), ["caf\u{00E9}.txt"]);
        assert_eq!(
            sanitize_rel_path("\u{202E}"),
            Err(PathError::EmptyComponent)
        );
        // Hiding ".." behind an invisible character still gets nowhere.
        assert_eq!(
            sanitize_rel_path(".\u{200B}."),
            Err(PathError::EmptyComponent)
        );
    }

    #[test]
    fn enforces_limits() {
        assert_eq!(sanitize_rel_path(&"a".repeat(256)), Err(PathError::TooLong));
        assert!(sanitize_rel_path(&"a".repeat(255)).is_ok());
        let deep = vec!["d"; MAX_DEPTH + 1].join("/");
        assert_eq!(sanitize_rel_path(&deep), Err(PathError::TooDeep));
        let ok_depth = vec!["d"; MAX_DEPTH].join("/");
        assert!(sanitize_rel_path(&ok_depth).is_ok());
    }
}
