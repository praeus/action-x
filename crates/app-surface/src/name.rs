//! Rules for the names and namespaces of documents and actions.

use crate::{Error, Result};

/// The reserved namespace of documents shared by all callers. It cannot be
/// passed as a caller's namespace; it is reached with [`Scope::Global`] and
/// [`ListScope`].
///
/// [`Scope::Global`]: crate::Scope::Global
/// [`ListScope`]: crate::ListScope
pub const GLOBAL_NAMESPACE: &str = "global";

/// Check the name of a document or action: one or more ASCII letters, digits, `-` or `_`.
pub fn validate_name(name: &str) -> Result<()> {
    validate(name, "name")
}

/// Check the namespace of a caller or an action. It follows the same rules as a name,
/// and may not be the reserved [`GLOBAL_NAMESPACE`].
pub fn validate_namespace(namespace: &str) -> Result<()> {
    if namespace == GLOBAL_NAMESPACE {
        return Err(Error::InvalidName(format!(
            "namespace `{GLOBAL_NAMESPACE}` is reserved; use the global scope instead"
        )));
    }
    validate(namespace, "namespace")
}

fn validate(text: &str, what: &str) -> Result<()> {
    if text.is_empty() {
        return Err(Error::InvalidName(format!("{what} is empty")));
    }
    if let Some(c) = text
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
    {
        return Err(Error::InvalidName(format!(
            "{what} `{text}` contains {c:?}; only letters, digits, `-` and `_` are allowed"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_letters_digits_hyphens_and_underscores() {
        for good in ["a", "Notes", "2026-12-24", "send_mail", "-", "_x"] {
            validate_name(good).unwrap();
            validate_namespace(good).unwrap();
        }
    }

    #[test]
    fn global_is_reserved_as_a_namespace_only() {
        assert!(matches!(
            validate_namespace(GLOBAL_NAMESPACE),
            Err(Error::InvalidName(_))
        ));
        validate_name(GLOBAL_NAMESPACE).unwrap();
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "", " ", "a b", "a::b", "a/b", "a.b", "a\n", "café", "😀", "a%",
        ] {
            assert!(
                matches!(validate_name(bad), Err(Error::InvalidName(_))),
                "{bad:?}"
            );
            assert!(
                matches!(validate_namespace(bad), Err(Error::InvalidName(_))),
                "{bad:?}"
            );
        }
    }
}
