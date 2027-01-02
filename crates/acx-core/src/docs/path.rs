//! Field paths into JSON documents.
//!
//! A path is either a JSON Pointer (RFC 6901, `/a/b/0`, with `~1` for `/` and
//! `~0` for `~`) or a dotted shorthand (`a.b.0`). The empty string is the whole
//! document.

use crate::{Error, Result};

/// Split a path into its segments.
pub fn parse(path: &str) -> Result<Vec<String>> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(rest) = path.strip_prefix('/') {
        return Ok(rest
            .split('/')
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect());
    }
    let segments: Vec<String> = path.split('.').map(str::to_owned).collect();
    if segments.iter().any(String::is_empty) {
        return Err(Error::InvalidPath(path.to_owned()));
    }
    Ok(segments)
}

fn index(segment: &str) -> Option<usize> {
    // RFC 6901: no leading zeros.
    if segment == "0" || (!segment.starts_with('0') && !segment.is_empty()) {
        segment.parse().ok()
    } else {
        None
    }
}

/// Convert segments to an SQLite JSON path such as `$."a"."b"[0]`.
/// Numeric segments are array indices.
pub fn to_sqlite(segments: &[String], path: &str) -> Result<String> {
    let mut out = String::from("$");
    for seg in segments {
        if let Some(i) = index(seg) {
            out.push_str(&format!("[{i}]"));
        } else if seg.contains('"') {
            return Err(Error::InvalidPath(format!(
                "{path}: keys containing `\"` cannot be queried"
            )));
        } else {
            out.push_str(&format!(".\"{seg}\""));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Vec<String> {
        parse(s).unwrap()
    }

    #[test]
    fn parses_both_syntaxes() {
        assert_eq!(p(""), Vec::<String>::new());
        assert_eq!(p("/a/b/0"), vec!["a", "b", "0"]);
        assert_eq!(p("a.b.0"), vec!["a", "b", "0"]);
        assert_eq!(p("/a~1b/c~0d"), vec!["a/b", "c~d"]);
        assert!(parse("a..b").is_err());
    }

    #[test]
    fn sqlite_paths() {
        assert_eq!(to_sqlite(&p("a.b.2"), "").unwrap(), "$.\"a\".\"b\"[2]");
        assert_eq!(to_sqlite(&p(""), "").unwrap(), "$");
    }
}
