//! Grammars for the three calls.

use llama_cpp_2::json_schema_to_grammar;
use serde_json::{json, Map, Value};

/// Two to four short search queries.
pub fn queries() -> String {
    grammar(&json!({
        "type": "array", "minItems": 2, "maxItems": 4,
        "items": { "type": "string", "minLength": 3, "maxLength": 40 }
    }))
}

/// The number of one of the candidates, or `none`.
pub fn choice(candidates: usize) -> String {
    let numbers: Vec<_> = (1..=candidates).map(|n| format!("\"{n}\"")).collect();
    format!("root ::= {} | \"none\"", numbers.join(" | "))
}

/// Either `{"input": ...}` or, for required parameters that the request does not
/// give, `{"missing": [...]}`.
pub fn fill(input_schema: &Value) -> String {
    let mut input = input_schema.clone();
    fix(&mut input);
    let object = input.as_object_mut().expect("an object schema");
    // References start from the root, so the definitions have to move there.
    let defs = object.remove("$defs").unwrap_or_else(|| json!({}));
    let required = object.get("required").cloned().unwrap_or_else(|| json!([]));
    let mut options = vec![only("input", input)];
    if required.as_array().is_some_and(|r| !r.is_empty()) {
        options.push(only("missing", some_of(required.as_array().unwrap())));
    }
    grammar(&json!({ "oneOf": options, "$defs": defs }))
}

/// Lists of these names, each at most once. Without that, a model may repeat them
/// until it runs out of tokens.
fn some_of(names: &[Value]) -> Value {
    if names.len() > 5 {
        return json!({ "type": "array", "minItems": 1, "maxItems": names.len(), "items": { "enum": names } });
    }
    let lists = (1..1usize << names.len()).map(|chosen| {
        let list = names.iter().enumerate().filter(|(n, _)| chosen >> n & 1 == 1);
        Value::Array(list.map(|(_, name)| name.clone()).collect())
    });
    json!({ "enum": lists.collect::<Vec<_>>() })
}

fn only(key: &str, schema: Value) -> Value {
    json!({ "type": "object", "properties": { key: schema }, "required": [key], "additionalProperties": false })
}

fn grammar(schema: &Value) -> String {
    json_schema_to_grammar(&schema.to_string()).unwrap_or_else(|e| panic!("{e} for {schema}"))
}

/// Replace the schema `true`, which llama.cpp refuses, by `{}`, which means the same.
fn fix(schema: &mut Value) {
    if *schema == Value::Bool(true) {
        *schema = json!({});
    }
    let Value::Object(object) = schema else { return };
    for (key, value) in object {
        match (key.as_str(), value) {
            ("properties" | "$defs", Value::Object(schemas)) => schemas.values_mut().for_each(fix),
            ("anyOf" | "oneOf" | "allOf", Value::Array(schemas)) => schemas.iter_mut().for_each(fix),
            ("items" | "additionalProperties", value) => fix(value),
            _ => {}
        }
    }
}

/// The schema as the model sees it, without what does not help it.
pub fn for_prompt(schema: &Value) -> Value {
    let Value::Object(object) = schema else { return schema.clone() };
    let kept = object.iter().filter(|(k, _)| !matches!(k.as_str(), "$schema" | "title"));
    // At the root only: a parameter may be called `title`.
    Value::Object(kept.map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>())
}
