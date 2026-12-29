//! Turning a JSON Schema into a grammar for llama.cpp.

use llama_cpp_2::json_schema_to_grammar;
use serde_json::{json, Value};

use crate::{Error, Result};

/// The grammar of the JSON that satisfies `schema`, as far as llama.cpp can express
/// that: it ignores limits on numbers, `format: email` and a few other keywords.
pub fn from_schema(schema: &Value) -> Result<String> {
    let mut schema = schema.clone();
    replace_true(&mut schema);
    json_schema_to_grammar(&schema.to_string()).map_err(|e| {
        Error::InvalidSchema(format!("the answer cannot be held to it: {e}"))
    })
}

/// Replace the schema `true`, which llama.cpp refuses, by `{}`, which means the same.
/// It is what a `serde_json::Value` gets.
fn replace_true(schema: &mut Value) {
    if *schema == Value::Bool(true) {
        *schema = json!({});
    }
    let Value::Object(object) = schema else {
        return;
    };
    for (key, value) in object {
        match (key.as_str(), value) {
            ("properties" | "$defs" | "definitions", Value::Object(schemas)) => {
                schemas.values_mut().for_each(replace_true)
            }
            ("anyOf" | "oneOf" | "allOf" | "prefixItems", Value::Array(schemas)) => {
                schemas.iter_mut().for_each(replace_true)
            }
            ("items" | "additionalProperties", value) => replace_true(value),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_that_allow_anything_are_accepted() {
        let schema = json!({
            "type": "object",
            "properties": {
                "contents": true,
                "all": { "type": "array", "items": true },
                "pet": { "$ref": "#/$defs/Pet" }
            },
            "required": ["contents"],
            "$defs": { "Pet": { "anyOf": [true, { "type": "null" }] } }
        });
        let grammar = from_schema(&schema).unwrap();
        assert!(grammar.contains("root ::="), "{grammar}");
    }

    #[test]
    fn values_that_look_like_schemas_are_left_alone() {
        let mut schema = json!({ "properties": { "on": { "enum": [true, false], "default": true } } });
        let before = schema.clone();
        replace_true(&mut schema);
        assert_eq!(schema, before);
    }

    #[test]
    fn a_schema_that_llama_cpp_refuses_is_an_error() {
        let schema = json!({ "$ref": "#/$defs/Nothing" });
        assert!(matches!(from_schema(&schema), Err(Error::InvalidSchema(_))));
    }
}
