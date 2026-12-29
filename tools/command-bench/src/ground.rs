//! Finds values that the model made up, by looking for them in the request.

use acx_core::Action;
use serde_json::{json, Value};

use crate::words::{alike, meaningful};

/// Words that can stand for a number, a date or a time.
const WHEN_OR_HOW_MANY: &str = "one two three four five six seven eight nine ten eleven twelve fifteen \
    twenty thirty forty fifty sixty half quarter hour hours minute dozen couple noon midnight \
    morning afternoon evening tonight today tomorrow yesterday day week weekend month year monday tuesday wednesday \
    thursday friday saturday sunday january february march april may june july august september \
    october november december christmas easter";

/// Remove optional values that the request does not give. If it does not give a
/// required one, return `{"missing": [...]}` instead.
pub fn check(request: &str, action: &Action, answer: &Value) -> Value {
    let Some(input) = answer.get("input").and_then(Value::as_object) else { return answer.clone() };
    let schema = &action.spec.input_schema;
    let required = |name: &str| {
        schema["required"].as_array().is_some_and(|r| r.iter().any(|n| n == name))
    };
    let asked = meaningful(request);
    // "Delete a document" does not name the document.
    let about = meaningful(&format!("{} {}", action.name.replace('_', " "), action.spec.description));
    let given: Vec<&String> = asked.iter().filter(|w| !about.iter().any(|a| alike(a, w))).collect();

    let mut made_up = Vec::new();
    // Texts: name, the words of the request they use, and how well they fit.
    let mut texts: Vec<(&String, Vec<&String>, f64)> = Vec::new();
    for (name, value) in input {
        match kind(value, &schema["properties"][name]) {
            Kind::Other => {}
            Kind::Number => {
                let hints = |w: &String| {
                    w.chars().any(|c| c.is_ascii_digit()) || WHEN_OR_HOW_MANY.split_whitespace().any(|h| h == w)
                };
                if !asked.iter().any(hints) {
                    made_up.push(name);
                }
            }
            Kind::Text(text) => {
                let words = meaningful(&text);
                let used: Vec<_> = given.iter().copied().filter(|g| words.iter().any(|w| alike(w, g))).collect();
                // "titled Hello" says which parameter Hello is for.
                let named = asked.iter().any(|w| alike(w, name)) as u8 as f64;
                let fit = used.len() as f64 / words.len().max(1) as f64 + named;
                texts.push((name, used, fit));
            }
        }
    }
    // A word counts for one parameter: the name in "Email Karen" is not also the body.
    // Required ones come first, and of two that fit as well, the shorter: a body that
    // repeats the whole request leaves the name to the recipient.
    texts.sort_by(|a, b| {
        let first = |t: &(&String, Vec<&String>, f64)| (!required(t.0), t.1.len());
        let (a_first, b_first) = (first(a), first(b));
        a_first.0.cmp(&b_first.0).then(b.2.total_cmp(&a.2)).then(a_first.1.cmp(&b_first.1))
    });
    let mut taken: Vec<&String> = Vec::new();
    for (name, used, _) in texts {
        if !required(name) {
            // An optional subject may repeat words of the body.
            if used.is_empty() {
                made_up.push(name);
            }
            continue;
        }
        let free: Vec<_> = used.into_iter().filter(|w| !taken.contains(w)).collect();
        if free.is_empty() {
            made_up.push(name);
        } else {
            taken.extend(free);
        }
    }

    let missing: Vec<_> = made_up.iter().filter(|n| required(n)).collect();
    if !missing.is_empty() {
        return json!({ "missing": missing });
    }
    let kept = input.iter().filter(|(name, _)| !made_up.contains(name));
    json!({ "input": kept.map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<_, _>>() })
}

enum Kind {
    Text(String),
    /// A number, a date or a time.
    Number,
    /// Not checked: choices, flags, null and nested settings.
    Other,
}

fn kind(value: &Value, schema: &Value) -> Kind {
    let text = |t: &Value| t == "string";
    let free_text = schema.get("enum").is_none()
        && schema.get("type").is_none_or(|t| text(t) || t.as_array().is_some_and(|t| t.iter().any(text)));
    match value {
        // One of a few choices, which the grammar already limits.
        Value::String(_) if !free_text || schema.get("$ref").is_some() => Kind::Other,
        Value::Number(_) => Kind::Number,
        Value::String(s) if s.chars().all(|c| c.is_ascii_digit() || "-:".contains(c)) => Kind::Number,
        Value::String(s) => Kind::Text(s.clone()),
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use acx_core::ActionDef;

    use super::*;

    fn action(id: &str) -> Action {
        let all: Vec<ActionDef> = serde_json::from_str(include_str!("../actions.json")).unwrap();
        let found = all.into_iter().find(|d| format!("{}/{}", d.action.namespace, d.action.name) == id);
        found.unwrap().action
    }

    #[test]
    fn finds_values_that_models_made_up() {
        for (request, id, input, missing) in [
            ("Send an email to Karen", "gmail/send_mail",
             json!({"to": "Karen", "body": "Hello Karen, I hope you are doing well.", "subject": "Email from System"}), "body"),
            ("Start a timer", "timer/start", json!({"minutes": 10}), "minutes"),
            ("Add a haircut to my calendar", "calendar/create_event",
             json!({"title": "haircut", "date": "2026-12-28", "time": "09:00"}), "date"),
            ("post something on reddit titled Hello", "reddit/post",
             json!({"title": "Hello", "subreddit": "r/Hello", "text": "Hello world!"}), "subreddit"),
        ] {
            let checked = check(request, &action(id), &json!({ "input": input }));
            assert_eq!(checked, json!({ "missing": [missing] }), "{request}");
        }
    }

    #[test]
    fn keeps_values_that_the_request_gives() {
        for (request, id, input) in [
            ("let tom know by mail that the meeting is cancelled", "gmail/send_mail",
             json!({"to": "Tom", "body": "The meeting is cancelled."})),
            ("email bob@example.com that I'll be ten minutes late", "gmail/send_mail",
             json!({"to": "bob@example.com", "body": "I'll be ten minutes late"})),
            ("remind me in an hour, just run a timer", "timer/start", json!({"minutes": 60})),
            ("let tom know by mail that the meeting is cancelled", "gmail/send_mail",
             json!({"to": "tom", "body": "Hi Tom, the meeting is cancelled.", "subject": "Meeting Cancelled"})),
            ("Put a public status on facebook: garage sale this weekend", "facebook/post",
             json!({"text": "garage sale this weekend", "audience": "public"})),
            ("Drop Helen a line that the keys are under the mat", "gmail/send_mail",
             json!({"to": "Helen", "body": "Drop Helen a line that the keys are under the mat"})),
            ("Say hello to Alice", "hello/greet", json!({"name": "Alice"})),
            ("Post on Facebook that we moved to Denver", "facebook/post", json!({"text": "We moved to Denver!"})),
        ] {
            let answer = json!({ "input": input });
            assert_eq!(check(request, &action(id), &answer), answer, "{request}");
        }
    }

    #[test]
    fn drops_optional_values_that_the_request_does_not_give() {
        let input = json!({"to": "Maria", "body": "The package arrived", "subject": "Good news"});
        let checked = check("Send an email to Maria saying the package arrived", &action("gmail/send_mail"), &json!({ "input": input }));
        assert_eq!(checked, json!({ "input": {"to": "Maria", "body": "The package arrived"} }));
    }
}
