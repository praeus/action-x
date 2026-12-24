//! Entity names: `name`, `namespace::name`, `outer::inner::name`, ...

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Error, Result};

/// The key of an entity: a name, optionally inside nested namespaces, written
/// `outer::inner::name`.
///
/// Each segment must be non-empty and may not contain `:`, whitespace or
/// control characters. Names compare and sort as their full text.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityName {
    full: String,
    /// Byte offset where the last segment starts (0 when there is no namespace).
    name_start: usize,
}

impl EntityName {
    pub const SEPARATOR: &'static str = "::";

    /// Parse `outer::inner::name`.
    pub fn parse(text: &str) -> Result<Self> {
        validate_path(text, "entity name")?;
        let name_start = text.rfind(Self::SEPARATOR).map_or(0, |i| i + 2);
        Ok(Self {
            full: text.to_owned(),
            name_start,
        })
    }

    /// `name` inside `namespace` (`None` or `""` for the root).
    pub fn new(namespace: Option<&str>, name: &str) -> Result<Self> {
        match namespace.filter(|ns| !ns.is_empty()) {
            Some(ns) => {
                validate_path(ns, "namespace")?;
                validate_segment(name, name)?;
                Self::parse(&format!("{ns}{}{name}", Self::SEPARATOR))
            }
            None => Self::parse(name),
        }
    }

    /// The full text, `outer::inner::name`.
    pub fn as_str(&self) -> &str {
        &self.full
    }

    /// The last segment.
    pub fn name(&self) -> &str {
        &self.full[self.name_start..]
    }

    /// Everything before the last segment (`outer::inner`), or `None` at the
    /// root.
    pub fn namespace(&self) -> Option<&str> {
        (self.name_start > 0).then(|| &self.full[..self.name_start - 2])
    }

    /// Every segment, outermost first.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.full.split(Self::SEPARATOR)
    }

    /// Whether this name sits in `namespace` or in a namespace nested inside
    /// it. Every name is within the root namespace `""`.
    pub fn is_within(&self, namespace: &str) -> bool {
        namespace.is_empty()
            || self.namespace().is_some_and(|ns| {
                ns == namespace
                    || ns
                        .strip_prefix(namespace)
                        .is_some_and(|rest| rest.starts_with(Self::SEPARATOR))
            })
    }
}

/// Check a namespace path such as `outer::inner` (the root, `""`, is
/// accepted by the callers that allow it, not here).
pub fn validate_namespace(namespace: &str) -> Result<()> {
    if namespace.is_empty() {
        return Ok(());
    }
    validate_path(namespace, "namespace")
}

fn validate_path(text: &str, what: &str) -> Result<()> {
    if text.is_empty() {
        return Err(Error::InvalidName(format!("{what} is empty")));
    }
    for segment in text.split(EntityName::SEPARATOR) {
        validate_segment(segment, text)?;
    }
    Ok(())
}

fn validate_segment(segment: &str, whole: &str) -> Result<()> {
    if segment.is_empty() {
        return Err(Error::InvalidName(format!(
            "`{whole}` has an empty segment"
        )));
    }
    if let Some(c) = segment
        .chars()
        .find(|c| *c == ':' || c.is_whitespace() || c.is_control())
    {
        return Err(Error::InvalidName(format!(
            "`{whole}` contains {c:?}; segments may not contain `:`, whitespace or control characters"
        )));
    }
    Ok(())
}

impl fmt::Display for EntityName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full)
    }
}

impl fmt::Debug for EntityName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EntityName({:?})", self.full)
    }
}

impl FromStr for EntityName {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl TryFrom<&str> for EntityName {
    type Error = Error;
    fn try_from(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl AsRef<str> for EntityName {
    fn as_ref(&self) -> &str {
        &self.full
    }
}

impl PartialEq<str> for EntityName {
    fn eq(&self, other: &str) -> bool {
        self.full == other
    }
}

impl PartialEq<&str> for EntityName {
    fn eq(&self, other: &&str) -> bool {
        self.full == *other
    }
}

impl Serialize for EntityName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.full)
    }
}

impl<'de> Deserialize<'de> for EntityName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_namespaces() {
        let n = EntityName::parse("org::team::alice").unwrap();
        assert_eq!(n.name(), "alice");
        assert_eq!(n.namespace(), Some("org::team"));
        assert_eq!(n.segments().collect::<Vec<_>>(), ["org", "team", "alice"]);
        assert_eq!(n.to_string(), "org::team::alice");

        let root = EntityName::parse("alice").unwrap();
        assert_eq!(root.name(), "alice");
        assert_eq!(root.namespace(), None);

        assert_eq!(
            EntityName::new(Some("org::team"), "bob").unwrap(),
            "org::team::bob"
        );
        assert_eq!(EntityName::new(None, "bob").unwrap(), "bob");
        assert_eq!(EntityName::new(Some(""), "bob").unwrap(), "bob");
    }

    #[test]
    fn rejects_bad_names() {
        for bad in [
            "", "::a", "a::", "a::::b", "a:b", "a b", "a::b c", "a\n", ":::",
        ] {
            assert!(
                matches!(EntityName::parse(bad), Err(Error::InvalidName(_))),
                "{bad:?} should be rejected"
            );
        }
        assert!(EntityName::new(Some("ns"), "a::b").is_err());
        assert!(EntityName::new(Some("ns::"), "a").is_err());
        // Anything else goes, including unicode and punctuation.
        EntityName::parse("café::v1.2-beta_3::😀").unwrap();
    }

    #[test]
    fn namespace_membership_is_by_segment() {
        let n = EntityName::parse("org::team::alice").unwrap();
        assert!(n.is_within(""));
        assert!(n.is_within("org"));
        assert!(n.is_within("org::team"));
        assert!(!n.is_within("org::te"));
        assert!(!n.is_within("org::team::alice"));
        assert!(!EntityName::parse("alice").unwrap().is_within("org"));
    }

    #[test]
    fn serializes_as_a_string() {
        let n = EntityName::parse("a::b").unwrap();
        assert_eq!(serde_json::to_string(&n).unwrap(), "\"a::b\"");
        let back: EntityName = serde_json::from_str("\"a::b\"").unwrap();
        assert_eq!(back, n);
        assert!(serde_json::from_str::<EntityName>("\"a:::b\"").is_err());
    }
}
