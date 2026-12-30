//! Turning a JSON Schema into a grammar for llama.cpp, in its GBNF format.
//!
//! llama.cpp has a converter of its own, but its code clashes with that of sherpa-onnx
//! where both are linked statically: on Linux the program crashes when it starts.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde_json::{json, Map, Value};

use crate::schema::compile;
use crate::{Error, Result};

/// Schemas nested deeper than this are refused, as are those that contain themselves
/// without end.
const MAX_DEPTH: usize = 64;

/// Schemas with more parts than this are refused, counting a part each time that it is
/// used. A small one can stand for billions of them.
const MAX_PARTS: usize = 10_000;

/// Longer limits on texts and lists are left to validation: llama.cpp writes repetitions
/// out in full.
const MAX_REPEAT: u64 = 500;

/// Rules that are the same for every schema. `space` follows each part of the JSON.
const COMMON: &str = r##"space ::= | " " | "\n"{1,2} [ \t]{0,20}
char ::= [^"\\\x7F\x00-\x1F] | [\\] (["\\bfnrt] | "u" [0-9a-fA-F]{4})
digits ::= "0" | [1-9] [0-9]{0,15}
fraction ::= ("." [0-9]{1,16})? ([eE] [-+]? [0-9]{1,3})?
string ::= "\"" char* "\"" space
integer ::= "-"? digits space
number ::= "-"? digits fraction space
boolean ::= ("true" | "false") space
null ::= "null" space
array ::= "[" space (value ("," space value)*)? "]" space
object ::= "{" space (pair ("," space pair)*)? "}" space
pair ::= string ":" space value
value ::= string | number | boolean | null | array | object
"##;

/// The grammar of the JSON that satisfies `schema`.
///
/// What it does not enforce is left to validation: limits on numbers (other than not being
/// negative), most formats, all but simple patterns, distinct items, and `not`. An object has
/// only the properties that its schema names, if it names any, starting with the required
/// ones.
pub fn from_schema(schema: &Value) -> Result<String> {
    let mut converter = Converter {
        root: schema,
        rules: Vec::new(),
        references: BTreeMap::new(),
        parts: 0,
    };
    let root = converter.visit(schema, 0)?;
    let mut grammar = format!("root ::= {root}\n{COMMON}");
    for (n, rule) in converter.rules.iter().enumerate() {
        writeln!(grammar, "r{n} ::= {rule}").expect("writing to a string");
    }
    Ok(grammar)
}

/// The grammar of one of these texts.
pub fn from_choices(choices: &[String]) -> Result<String> {
    if choices.iter().any(|choice| choice.contains(char::is_control)) {
        return Err(Error::InvalidArgument(
            "choices cannot have line breaks or other control characters".into(),
        ));
    }
    let choices: Vec<_> = choices.iter().map(|choice| literal(choice)).collect();
    Ok(format!("root ::= {}\n", choices.join(" | ")))
}

struct Converter<'a> {
    root: &'a Value,
    /// Named `r0`, `r1` and so on.
    rules: Vec<String>,
    /// The rules of the definitions that `$ref` points to.
    references: BTreeMap<String, String>,
    /// How many were read so far.
    parts: usize,
}

fn unsupported(what: impl std::fmt::Display) -> Error {
    Error::InvalidSchema(format!("no grammar for {what}"))
}

/// A string literal of GBNF.
fn literal(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The literal of a value written as JSON.
fn constant(value: &Value) -> String {
    format!("{} space", literal(&value.to_string()))
}

impl<'a> Converter<'a> {
    /// Add a rule and return its name.
    fn rule(&mut self, body: String) -> String {
        self.rules.push(body);
        format!("r{}", self.rules.len() - 1)
    }

    /// The name of a rule for `schema`.
    fn visit(&mut self, schema: &Value, depth: usize) -> Result<String> {
        if depth > MAX_DEPTH {
            return Err(unsupported("a schema nested this deep"));
        }
        self.parts += 1;
        if self.parts > MAX_PARTS {
            return Err(unsupported("a schema this large"));
        }
        let depth = depth + 1;
        let schema = match schema {
            Value::Bool(true) => return Ok("value".into()),
            Value::Object(schema) => schema,
            other => return Err(unsupported(format!("the schema `{other}`"))),
        };
        if let Some(Value::String(reference)) = schema.get("$ref") {
            return self.reference(reference, depth);
        }
        if let Some(value) = schema.get("const") {
            return Ok(self.rule(constant(value)));
        }
        if let Some(Value::Array(values)) = schema.get("enum") {
            if values.is_empty() {
                return Err(unsupported("an empty `enum`"));
            }
            let values: Vec<_> = values.iter().map(constant).collect();
            return Ok(self.rule(values.join(" | ")));
        }
        if let Some(Value::Array(parts)) = schema.get("allOf") {
            let mut all = without(schema, "allOf");
            for part in parts {
                self.merge(&mut all, part, depth)?;
            }
            return self.visit(&all.into(), depth);
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(Value::Array(options)) = schema.get(key) {
                let shared = without(schema, key);
                return self.any_of(options, &shared, depth);
            }
        }
        match schema.get("type") {
            Some(Value::Array(types)) => {
                let mut names = Vec::new();
                for one in types {
                    let mut schema = schema.clone();
                    schema.insert("type".into(), one.clone());
                    names.push(self.visit(&schema.into(), depth)?);
                }
                Ok(self.rule(names.join(" | ")))
            }
            Some(Value::String(one)) => self.typed(one, schema, depth),
            Some(other) => Err(unsupported(format!("the type `{other}`"))),
            None if schema.contains_key("properties") => self.object(schema, depth),
            None if schema.contains_key("items") => self.array(schema, depth),
            None => Ok("value".into()),
        }
    }

    /// `shared` is what the schema says besides its options. If that describes an object,
    /// each option adds to it.
    fn any_of(
        &mut self,
        options: &[Value],
        shared: &Map<String, Value>,
        depth: usize,
    ) -> Result<String> {
        if options.is_empty() {
            return Err(unsupported("no options"));
        }
        let mut names = Vec::new();
        for option in options {
            names.push(if shared.contains_key("properties") {
                let mut all = shared.clone();
                self.merge(&mut all, option, depth)?;
                self.visit(&all.into(), depth)?
            } else {
                self.visit(option, depth)?
            });
        }
        Ok(self.rule(names.join(" | ")))
    }

    /// Have `all` also satisfy `schema`: their properties are put together, and for the
    /// rest `schema` wins.
    fn merge(&self, all: &mut Map<String, Value>, schema: &Value, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(unsupported("a schema that contains itself"));
        }
        let Value::Object(schema) = schema else {
            return Ok(());
        };
        for (key, value) in schema {
            match (key.as_str(), value, all.get_mut(key)) {
                ("$ref", Value::String(reference), _) => {
                    self.merge(all, self.find(reference)?, depth + 1)?;
                }
                ("properties", Value::Object(more), Some(Value::Object(properties))) => {
                    properties.extend(more.clone());
                }
                ("required", Value::Array(more), Some(Value::Array(required))) => {
                    required.extend(more.iter().cloned());
                }
                _ => {
                    all.insert(key.clone(), value.clone());
                }
            }
        }
        Ok(())
    }

    fn find(&self, reference: &str) -> Result<&'a Value> {
        let pointer = reference.strip_prefix('#');
        let found = pointer.and_then(|pointer| self.root.pointer(pointer));
        found.ok_or_else(|| unsupported(format!("the reference `{reference}`")))
    }

    fn reference(&mut self, reference: &str, depth: usize) -> Result<String> {
        if let Some(name) = self.references.get(reference) {
            return Ok(name.clone());
        }
        let schema = self.find(reference)?;
        // Named before its schema is read, which may refer to itself.
        let name = self.rule(String::new());
        self.references.insert(reference.to_owned(), name.clone());
        let place = self.rules.len() - 1;
        self.rules[place] = self.visit(schema, depth)?;
        Ok(name)
    }

    fn typed(&mut self, one: &str, schema: &Map<String, Value>, depth: usize) -> Result<String> {
        match one {
            "object" => self.object(schema, depth),
            "array" => self.array(schema, depth),
            "string" => Ok(self.string(schema)),
            "integer" | "number" => {
                let least = schema.get("minimum").and_then(Value::as_f64);
                Ok(match (one, least.is_some_and(|least| least >= 0.0)) {
                    ("integer", true) => self.rule("digits space".into()),
                    ("number", true) => self.rule("digits fraction space".into()),
                    _ => one.to_owned(),
                })
            }
            "boolean" | "null" => Ok(one.to_owned()),
            _ => Err(unsupported(format!("the type `{one}`"))),
        }
    }

    fn string(&mut self, schema: &Map<String, Value>) -> String {
        let date = r#"[0-9]{4} "-" ("0" [1-9] | "1" [0-2]) "-" ("0" [1-9] | [12] [0-9] | "3" [01])"#;
        let time = r#"([01] [0-9] | "2" [0-3]) ":" [0-5] [0-9] ":" [0-5] [0-9] ("." [0-9]{3})? ("Z" | [+-] ([01] [0-9] | "2" [0-3]) ":" [0-5] [0-9])"#;
        let pattern = schema.get("pattern").and_then(Value::as_str);
        let pattern = pattern.and_then(simple_pattern);
        let body = match schema.get("format").and_then(Value::as_str) {
            Some("date") => date.to_owned(),
            Some("time") => time.to_owned(),
            Some("date-time") => format!("{date} \"T\" {time}"),
            _ if pattern.is_some() => pattern.unwrap_or_default(),
            _ => match repeat(schema, "minLength", "maxLength") {
                (0, None) => return "string".into(),
                (least, most) => format!("char{}", times(least, most)),
            },
        };
        self.rule(format!(r#""\"" {body} "\"" space"#))
    }

    fn array(&mut self, schema: &Map<String, Value>, depth: usize) -> Result<String> {
        if schema.contains_key("prefixItems") {
            return Err(unsupported("`prefixItems`"));
        }
        let item = match schema.get("items") {
            Some(items) => self.visit(items, depth)?,
            None => "value".into(),
        };
        let (least, most) = repeat(schema, "minItems", "maxItems");
        if most == Some(0) {
            return Ok(self.rule(r#""[" space "]" space"#.into()));
        }
        let more = times(least.saturating_sub(1), most.map(|most| most - 1));
        let items = match most {
            Some(1) => item,
            _ => format!(r#"{item} ("," space {item}){more}"#),
        };
        let items = if least == 0 {
            format!("({items})?")
        } else {
            items
        };
        Ok(self.rule(format!(r#""[" space {items} "]" space"#)))
    }

    fn object(&mut self, schema: &Map<String, Value>, depth: usize) -> Result<String> {
        let none = Map::new();
        let properties = schema.get("properties").and_then(Value::as_object);
        let properties = properties.unwrap_or(&none);
        let mut required: Vec<&str> = Vec::new();
        for name in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
            let name = name.as_str().unwrap_or_default();
            if !required.contains(&name) {
                required.push(name);
            }
        }
        if properties.is_empty() && required.is_empty() {
            return match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => Ok(self.rule(r#""{" space "}" space"#.into())),
                Some(values) if values.is_object() => {
                    let value = self.visit(values, depth)?;
                    let pair = self.rule(format!(r#"string ":" space {value}"#));
                    Ok(self.rule(format!(
                        r#""{{" space ({pair} ("," space {pair})*)? "}}" space"#
                    )))
                }
                _ => Ok("object".into()),
            };
        }

        let mut pair = |name: &str| -> Result<String> {
            let value = match properties.get(name) {
                Some(schema) => self.visit(schema, depth)?,
                None => "value".into(),
            };
            let key = literal(&json!(name).to_string());
            Ok(self.rule(format!(r#"{key} space ":" space {value}"#)))
        };
        // Required ones in the order of the properties, like the others.
        let order = |name: &&str| properties.keys().position(|key| key == name);
        required.sort_by_key(|name| order(name).unwrap_or(usize::MAX));
        let first = required.iter().map(|name| pair(name));
        let first = first.collect::<Result<Vec<_>>>()?;
        let optional = properties
            .keys()
            .filter(|name| !required.contains(&name.as_str()))
            .map(|name| pair(name))
            .collect::<Result<Vec<_>>>()?;

        // Any of the optional ones after another, each with the comma before it.
        let mut after = vec![String::new(); optional.len() + 1];
        for n in (0..optional.len()).rev() {
            let rest = &after[n + 1];
            let body = format!(r#"("," space {})? {rest}"#, optional[n]);
            after[n] = self.rule(body.trim_end().to_owned());
        }
        let members = if first.is_empty() {
            // The first one that is there has no comma.
            let starts: Vec<_> = (0..optional.len())
                .map(|n| format!("{} {}", optional[n], after[n + 1]))
                .collect();
            format!("({})?", starts.join(" | "))
        } else {
            format!("{} {}", first.join(r#" "," space "#), after[0])
        };
        Ok(self.rule(format!(r#""{{" space {members} "}}" space"#)))
    }
}

fn without(schema: &Map<String, Value>, key: &str) -> Map<String, Value> {
    let mut schema = schema.clone();
    schema.remove(key);
    schema
}

/// The body of a rule for a regular expression that covers the whole text and has only
/// plain characters, classes, groups and repetitions, such as `^\d{4}-\d\d$`.
fn simple_pattern(pattern: &str) -> Option<String> {
    let inside = pattern.strip_prefix('^')?.strip_suffix('$')?;
    let mut body = String::new();
    let mut groups = 0;
    let mut chars = inside.chars().peekable();
    while let Some(c) = chars.next() {
        let repeats = matches!(c, '?' | '*' | '+' | '{');
        if repeats && (body.is_empty() || body.ends_with(['(', '|'])) {
            return None;
        }
        match c {
            '\\' => match chars.next()? {
                'd' => body.push_str(" [0-9]"),
                'w' => body.push_str(" [a-zA-Z0-9_]"),
                c if c.is_ascii_punctuation() && !matches!(c, '"' | '\\') => {
                    body.push_str(&format!(" \"{c}\""));
                }
                _ => return None,
            },
            '[' => {
                let mut class = String::new();
                loop {
                    match chars.next()? {
                        ']' if !class.is_empty() => break,
                        '\\' if chars.next()? == 'd' => class.push_str("0-9"),
                        c if c.is_ascii_alphanumeric() || " -_.,:+@/".contains(c) => class.push(c),
                        _ => return None,
                    }
                }
                body.push_str(&format!(" [{class}]"));
            }
            '(' => {
                if chars.next_if_eq(&'?').is_some() && chars.next()? != ':' {
                    return None;
                }
                groups += 1;
                body.push_str(" (");
            }
            ')' => {
                groups -= 1;
                body.push(')');
            }
            '|' if groups > 0 => body.push_str(" |"),
            '?' | '*' | '+' => body.push(c),
            '{' => {
                let count: String = chars.by_ref().take_while(|c| *c != '}').collect();
                let short = |n: &str| n.is_empty() || n.parse().is_ok_and(|n: u64| n <= MAX_REPEAT);
                if !count.starts_with(|c: char| c.is_ascii_digit()) || !count.split(',').all(short) {
                    return None;
                }
                body.push_str(&format!("{{{count}}}"));
            }
            c if c.is_ascii_alphanumeric() || " -_,:@/".contains(c) => {
                body.push_str(&format!(" \"{c}\""));
            }
            _ => return None,
        }
    }
    // It may not be a regular expression at all.
    let valid = compile(&json!({ "pattern": pattern })).is_ok();
    (valid && groups == 0 && !body.is_empty()).then(|| body.trim_start().to_owned())
}

/// The limits on a length, without those that are too long for a grammar.
fn repeat(schema: &Map<String, Value>, least: &str, most: &str) -> (u64, Option<u64>) {
    let limit = |key| schema.get(key).and_then(Value::as_u64);
    let limit = |key| limit(key).filter(|n| *n <= MAX_REPEAT);
    (limit(least).unwrap_or(0), limit(most))
}

/// How often something may be repeated, in GBNF.
fn times(least: u64, most: Option<u64>) -> String {
    match most {
        Some(most) => format!("{{{least},{most}}}"),
        None => format!("{{{least},}}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The grammar without the rules that are always there.
    fn rules(schema: Value) -> String {
        let grammar = from_schema(&schema).unwrap();
        grammar.replace(COMMON, "")
    }

    #[test]
    fn required_properties_come_first_and_the_others_may_be_left_out() {
        let schema = json!({
            "type": "object", "required": ["z"],
            "properties": {
                "a": { "type": "boolean" }, "b": true, "z": { "type": "string" }
            }
        });
        let expected = r#"root ::= r5
r0 ::= "\"z\"" space ":" space string
r1 ::= "\"a\"" space ":" space boolean
r2 ::= "\"b\"" space ":" space value
r3 ::= ("," space r2)?
r4 ::= ("," space r1)? r3
r5 ::= "{" space r0 r4 "}" space
"#;
        assert_eq!(rules(schema), expected);
    }

    #[test]
    fn an_object_may_have_only_optional_properties() {
        let boolean = json!({ "type": "boolean" });
        let grammar = rules(json!({ "properties": { "a": boolean, "b": boolean } }));
        assert!(grammar.contains(r#""{" space (r0 r2 | r1 )? "}" space"#), "{grammar}");
    }

    #[test]
    fn choices_are_written_as_json() {
        let grammar = rules(json!({ "enum": [1, "none", "say \"hi\"\n", null] }));
        let expected = r#"r0 ::= "1" space | "\"none\"" space | "\"say \\\"hi\\\"\\n\"" space | "null" space"#;
        assert!(grammar.contains(expected), "{grammar}");
    }

    #[test]
    fn plain_choices_have_no_quotes() {
        let grammar = from_choices(&["1".into(), "none".into()]).unwrap();
        assert_eq!(grammar, "root ::= \"1\" | \"none\"\n");
        assert!(from_choices(&["a\nb".into()]).is_err());
    }

    #[test]
    fn lengths_are_limited_unless_they_are_too_long() {
        let text = |least: u64, most: u64| {
            rules(json!({ "type": "string", "minLength": least, "maxLength": most }))
        };
        assert!(text(3, 40).contains("char{3,40}"));
        assert!(text(0, 100_000).starts_with("root ::= string\n"));
        let list = |least: u64, most: u64| {
            rules(json!({ "items": { "type": "null" }, "minItems": least, "maxItems": most }))
        };
        assert!(list(2, 4).contains(r#""[" space null ("," space null){1,3} "]""#));
        assert!(list(0, 1).contains(r#""[" space (null)? "]""#));
        assert!(list(0, 0).contains(r#""[" space "]" space"#));
    }

    #[test]
    fn simple_patterns_are_followed() {
        for (pattern, body) in [
            (r"^\d{4}-\d\d$", r#"[0-9]{4} "-" [0-9] [0-9]"#),
            (r"^([01]\d|2[0-3]):[0-5]\d$", r#"([01] [0-9] | "2" [0-3]) ":" [0-5] [0-9]"#),
            (r"^r/\w+(?:\.x)?$", r#""r" "/" [a-zA-Z0-9_]+ ("." "x")?"#),
        ] {
            assert_eq!(simple_pattern(pattern).unwrap().replace("( ", "("), body);
        }
        for pattern in ["abc", "^a|b$", "^[^a]$", r"^\s$", "^(?=a)$", "^.$", "^+$", "^a{9999}$", "^$"] {
            assert_eq!(simple_pattern(pattern), None, "{pattern}");
            let grammar = rules(json!({ "type": "string", "pattern": pattern }));
            assert_eq!(grammar, "root ::= string\n");
        }
    }

    #[test]
    fn definitions_can_refer_to_themselves() {
        let grammar = rules(json!({
            "$ref": "#/$defs/Tree",
            "$defs": { "Tree": {
                "type": "object", "required": ["children"],
                "properties": { "children": { "type": "array", "items": { "$ref": "#/$defs/Tree" } } }
            } }
        }));
        assert!(grammar.contains("root ::= r0\n"), "{grammar}");
        assert!(grammar.contains(r#""[" space (r0 ("," space r0){0,})? "]""#), "{grammar}");
    }

    #[test]
    fn options_add_to_the_properties_beside_them() {
        let option = |name: &str| json!({ "properties": { name: true }, "required": [name] });
        let grammar = rules(json!({
            "type": "object", "required": ["id"], "properties": { "id": true },
            "oneOf": [option("a"), option("b")]
        }));
        // {id, a} or {id, b}
        assert_eq!(grammar.matches(r#""\"id\"""#).count(), 2, "{grammar}");
        let all = rules(json!({ "allOf": [option("a"), option("b")] }));
        assert!(all.contains(r#""{" space r0 "," space r1  "}" space"#), "{all}");
    }

    #[test]
    fn a_schema_that_stands_for_too_much_is_refused() {
        // Each level has two options, and both are the next level.
        let mut defs = Map::new();
        for n in 0..40 {
            let next = json!({ "$ref": format!("#/$defs/{}", n + 1) });
            defs.insert(n.to_string(), json!({ "properties": {}, "oneOf": [next, next] }));
        }
        defs.insert("40".into(), json!({ "type": "object" }));
        let result = from_schema(&json!({ "$ref": "#/$defs/0", "$defs": defs }));
        assert!(matches!(result, Err(Error::InvalidSchema(_))), "{result:?}");
    }

    #[test]
    fn what_has_no_grammar_is_an_error() {
        for schema in [
            json!(false),
            json!({ "$ref": "#/$defs/Nothing" }),
            json!({ "$ref": "https://example.com/schema" }),
            json!({ "type": "text" }),
            json!({ "enum": [] }),
            json!({ "allOf": [{ "$ref": "#" }] }),
        ] {
            let result = from_schema(&schema);
            assert!(matches!(result, Err(Error::InvalidSchema(_))), "{schema}: {result:?}");
        }
    }
}
