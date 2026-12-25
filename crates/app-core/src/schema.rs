//! JSON Schema compilation and validation.

use serde_json::Value;

use crate::{Error, Result};

pub fn compile(schema: &Value) -> Result<jsonschema::Validator> {
    jsonschema::validator_for(schema).map_err(|e| Error::InvalidSchema(e.to_string()))
}

pub fn validate_with(validator: &jsonschema::Validator, contents: &Value) -> Result<()> {
    let errors: Vec<String> = validator
        .iter_errors(contents)
        .map(|e| {
            let at = e.instance_path().to_string();
            if at.is_empty() {
                e.to_string()
            } else {
                format!("{at}: {e}")
            }
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::Validation(errors))
    }
}
