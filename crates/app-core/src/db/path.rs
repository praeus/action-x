//! Field paths into JSON documents.
//!
//! A path is either a JSON Pointer (RFC 6901, `/a/b/0`, with `~1` for `/` and
//! `~0` for `~`) or a dotted shorthand (`a.b.0`). The empty string is the whole
//! document.

use serde_json::{Map, Value};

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

pub fn get<'a>(doc: &'a Value, segments: &[String]) -> Option<&'a Value> {
    segments.iter().try_fold(doc, |node, seg| match node {
        Value::Object(map) => map.get(seg),
        Value::Array(items) => index(seg).and_then(|i| items.get(i)),
        _ => None,
    })
}

/// Set the value at `segments`, creating missing objects on the way.
pub fn set(doc: &mut Value, segments: &[String], value: Value, path: &str) -> Result<()> {
    let Some((last, parents)) = segments.split_last() else {
        *doc = value;
        return Ok(());
    };
    let mut node = doc;
    for seg in parents {
        node = match node {
            Value::Object(map) => map
                .entry(seg.clone())
                .or_insert_with(|| Value::Object(Map::new())),
            Value::Array(items) => {
                let i = index(seg).ok_or_else(|| Error::InvalidPath(path.to_owned()))?;
                items
                    .get_mut(i)
                    .ok_or_else(|| Error::InvalidPath(format!("{path}: index {i} out of range")))?
            }
            Value::Null => {
                *node = Value::Object(Map::new());
                node.as_object_mut()
                    .unwrap()
                    .entry(seg.clone())
                    .or_insert_with(|| Value::Object(Map::new()))
            }
            _ => {
                return Err(Error::InvalidPath(format!(
                    "{path}: `{seg}` is inside a scalar value"
                )))
            }
        };
    }
    match node {
        Value::Object(map) => {
            map.insert(last.clone(), value);
        }
        Value::Array(items) => {
            if last == "-" {
                items.push(value);
            } else {
                let i = index(last).ok_or_else(|| Error::InvalidPath(path.to_owned()))?;
                match i.cmp(&items.len()) {
                    std::cmp::Ordering::Less => items[i] = value,
                    std::cmp::Ordering::Equal => items.push(value),
                    std::cmp::Ordering::Greater => {
                        return Err(Error::InvalidPath(format!(
                            "{path}: index {i} out of range"
                        )))
                    }
                }
            }
        }
        Value::Null => {
            let mut map = Map::new();
            map.insert(last.clone(), value);
            *node = Value::Object(map);
        }
        _ => {
            return Err(Error::InvalidPath(format!(
                "{path}: `{last}` is inside a scalar value"
            )))
        }
    }
    Ok(())
}

/// Remove the value at `segments`. Returns whether something was removed.
pub fn remove(doc: &mut Value, segments: &[String], path: &str) -> Result<bool> {
    let Some((last, parents)) = segments.split_last() else {
        return Err(Error::InvalidPath(format!(
            "{path}: cannot remove the whole document"
        )));
    };
    let mut node = doc;
    for seg in parents {
        let next = match node {
            Value::Object(map) => map.get_mut(seg),
            Value::Array(items) => index(seg).and_then(|i| items.get_mut(i)),
            _ => None,
        };
        match next {
            Some(n) => node = n,
            None => return Ok(false),
        }
    }
    Ok(match node {
        Value::Object(map) => map.remove(last).is_some(),
        Value::Array(items) => match index(last) {
            Some(i) if i < items.len() => {
                items.remove(i);
                true
            }
            _ => false,
        },
        _ => false,
    })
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
    use serde_json::json;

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
    fn get_set_remove() {
        let mut doc = json!({"a": {"list": [1, 2]}});
        assert_eq!(get(&doc, &p("/a/list/1")), Some(&json!(2)));
        assert_eq!(get(&doc, &p("/a/missing")), None);

        set(&mut doc, &p("/x/y/z"), json!(true), "/x/y/z").unwrap();
        assert_eq!(doc["x"]["y"]["z"], json!(true));

        set(&mut doc, &p("/a/list/-"), json!(3), "").unwrap();
        set(&mut doc, &p("/a/list/0"), json!(0), "").unwrap();
        assert_eq!(doc["a"]["list"], json!([0, 2, 3]));
        assert!(set(&mut doc, &p("/a/list/9"), json!(0), "").is_err());
        assert!(set(&mut doc, &p("/x/y/z/w"), json!(0), "").is_err());

        assert!(remove(&mut doc, &p("/a/list/0"), "").unwrap());
        assert_eq!(doc["a"]["list"], json!([2, 3]));
        assert!(!remove(&mut doc, &p("/nope/x"), "").unwrap());
    }

    #[test]
    fn sqlite_paths() {
        assert_eq!(to_sqlite(&p("a.b.2"), "").unwrap(), "$.\"a\".\"b\"[2]");
        assert_eq!(to_sqlite(&p(""), "").unwrap(), "$");
    }
}
