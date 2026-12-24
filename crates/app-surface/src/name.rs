//! Rules for document names and namespaces.

use crate::{Error, Result};

/// The reserved namespace whose documents every caller sees: listing or
/// searching any namespace also returns the documents in this one.
pub const GLOBAL_NAMESPACE: &str = "global";

/// Check a document name: one or more ASCII letters, digits, `-` or `_`.
pub fn validate_name(name: &str) -> Result<()> {
    validate(name, "document name")
}

/// Check a namespace, which follows the same rules as a document name.
/// [`GLOBAL_NAMESPACE`] is valid: it is how shared documents are addressed.
pub fn validate_namespace(namespace: &str) -> Result<()> {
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
        for good in [
            "a",
            "Notes",
            "2026-12-24",
            "send_mail",
            "-",
            "_x",
            GLOBAL_NAMESPACE,
        ] {
            validate_name(good).unwrap();
            validate_namespace(good).unwrap();
        }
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
