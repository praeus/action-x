//! Finds values that the model made up, by looking for them in the request. Models
//! rather invent a value than say that it is missing.

use serde_json::{Map, Value};

use super::words::{alike, meaningful};
use crate::Action;

/// Words that can stand for a number, a date or a time.
const WHEN_OR_HOW_MANY: &str = "one two three four five six seven eight nine ten eleven twelve \
    fifteen twenty thirty forty fifty sixty half quarter hour hours minute dozen couple noon \
    midnight morning afternoon evening tonight today tomorrow yesterday day week weekend month \
    year monday tuesday wednesday thursday friday saturday sunday january february march april \
    may june july august september october november december christmas easter";

/// Remove the values that the request does not give, and return the names of those that
/// the action requires.
///
/// A value counts as given if it shares a word with the request that the action's own
/// name and description do not have. Numbers only need some number or time in the
/// request. Choices, flags and nested values are not checked.
pub fn remove_made_up(
    request: &str,
    action: &Action,
    input: &mut Map<String, Value>,
) -> Vec<String> {
    let schema = &action.spec.input_schema;
    let required = |name: &str| {
        let names = schema["required"].as_array();
        names.is_some_and(|names| names.iter().any(|n| n == name))
    };
    let asked = meaningful(request);
    // "Delete a document" does not name the document.
    let name = action.name.replace(['_', '-'], " ");
    let about = meaningful(&format!("{name} {}", action.spec.description));
    let given: Vec<&String> = asked
        .iter()
        .filter(|word| !about.iter().any(|a| alike(a, word)))
        .collect();

    let mut made_up = Vec::new();
    let mut texts = Vec::new();
    for (name, value) in &*input {
        match kind(value, &schema["properties"][name]) {
            Kind::Other => {}
            Kind::Number => {
                if !asked.iter().any(|word| hints_at_number(word)) {
                    made_up.push(name.clone());
                }
            }
            Kind::Text(text) => {
                let words = meaningful(text);
                let used: Vec<_> = given
                    .iter()
                    .copied()
                    .filter(|g| words.iter().any(|w| alike(w, g)))
                    .collect();
                // "titled Hello" says which parameter Hello is for.
                let named = asked.iter().any(|word| alike(word, name)) as u8 as f64;
                let fit = used.len() as f64 / words.len().max(1) as f64 + named;
                texts.push(Text {
                    name,
                    required: required(name),
                    used,
                    fit,
                });
            }
        }
    }
    // Each word counts for one required value: the name in "Email Karen" is not also the
    // body. Those that fit best choose first, and then those that need the least, so that
    // a body which repeats the whole request leaves the name to the recipient.
    texts.sort_by(|a, b| {
        (b.fit.total_cmp(&a.fit)).then(a.used.len().cmp(&b.used.len()))
    });
    let mut taken: Vec<&String> = Vec::new();
    for text in texts {
        let mut free = text.used;
        if text.required {
            free.retain(|word| !taken.contains(word));
            taken.extend(&free);
        }
        if free.is_empty() {
            made_up.push(text.name.to_owned());
        }
    }

    input.retain(|name, _| !made_up.contains(name));
    made_up.retain(|name| required(name));
    made_up
}

/// A text that the model gave as a value.
struct Text<'a> {
    name: &'a str,
    required: bool,
    /// The words of the request that are in it.
    used: Vec<&'a String>,
    /// How much of it comes from the request.
    fit: f64,
}

enum Kind<'a> {
    Text(&'a str),
    /// A number, a date or a time.
    Number,
    /// Not checked.
    Other,
}

fn kind<'a>(value: &'a Value, schema: &Value) -> Kind<'a> {
    match value {
        Value::Number(_) => Kind::Number,
        // The model has to pick one of these, and "post it publicly" gives `public`.
        Value::String(_) if !is_free_text(schema) => Kind::Other,
        Value::String(text) if is_date_or_time(text) => Kind::Number,
        Value::String(text) => Kind::Text(text),
        _ => Kind::Other,
    }
}

/// Whether a parameter can be any text, rather than one of a few choices.
fn is_free_text(schema: &Value) -> bool {
    let takes_text = match schema.get("type") {
        Some(Value::Array(types)) => types.iter().any(|t| t == "string"),
        Some(one) => one == "string",
        None => true,
    };
    let choices = ["enum", "const", "$ref", "oneOf", "anyOf"];
    takes_text && !choices.iter().any(|key| schema.get(key).is_some())
}

fn is_date_or_time(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | 'Z' | '.' | '+'))
}

fn hints_at_number(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit())
        || WHEN_OR_HOW_MANY.split_whitespace().any(|hint| hint == word)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ActionSpec;

    fn action(id: &str) -> Action {
        let text = json!({"type": "string"});
        let (description, properties, required) = match id {
            "gmail/send_mail" => (
                "Send an email",
                json!({"to": text, "subject": text, "body": text}),
                json!(["to", "body"]),
            ),
            "timer/start" => (
                "Start a timer",
                json!({"minutes": {"type": "number"}}),
                json!(["minutes"]),
            ),
            "calendar/create_event" => (
                "Add an event to the calendar",
                json!({"title": text, "date": text, "time": text}),
                json!(["title", "date"]),
            ),
            "reddit/post" => (
                "Post to a subreddit",
                json!({"subreddit": text, "title": text, "text": text}),
                json!(["subreddit", "title"]),
            ),
            "facebook/post" => (
                "Post a status on Facebook",
                json!({"text": text, "audience": {"enum": ["public", "friends"]}}),
                json!(["text"]),
            ),
            _ => unreachable!(),
        };
        let schema = json!({"type": "object", "properties": properties, "required": required});
        let (namespace, name) = id.split_once('/').unwrap();
        Action {
            namespace: namespace.into(),
            name: name.into(),
            spec: ActionSpec::new(description, schema),
        }
    }

    /// What is left of the input, and what is missing.
    fn check(request: &str, id: &str, input: Value) -> (Value, Vec<String>) {
        let mut input = input.as_object().unwrap().clone();
        let missing = remove_made_up(request, &action(id), &mut input);
        (input.into(), missing)
    }

    #[test]
    fn required_values_that_were_made_up_are_missing() {
        for (request, id, input, missing) in [
            (
                "Send an email to Karen",
                "gmail/send_mail",
                json!({"to": "Karen", "body": "Hello Karen, I hope you are doing well."}),
                "body",
            ),
            ("Start a timer", "timer/start", json!({"minutes": 10}), "minutes"),
            (
                "Add a haircut to my calendar",
                "calendar/create_event",
                json!({"title": "haircut", "date": "2026-12-28", "time": "09:00"}),
                "date",
            ),
            (
                "post something on reddit titled Hello",
                "reddit/post",
                json!({"title": "Hello", "subreddit": "r/Hello", "text": "Hello world!"}),
                "subreddit",
            ),
        ] {
            let (left, found) = check(request, id, input);
            assert_eq!(found, [missing], "{request}");
            assert!(left.get(missing).is_none(), "{request}: {left}");
        }
    }

    #[test]
    fn values_from_the_request_are_kept() {
        for (request, id, input) in [
            (
                "email bob@example.com that I'll be ten minutes late",
                "gmail/send_mail",
                json!({"to": "bob@example.com", "body": "I'll be ten minutes late"}),
            ),
            (
                "remind me in an hour, just run a timer",
                "timer/start",
                json!({"minutes": 60}),
            ),
            // The optional subject repeats the body.
            (
                "let tom know by mail that the meeting is cancelled",
                "gmail/send_mail",
                json!({"to": "tom", "body": "Hi Tom, the meeting is cancelled.",
                       "subject": "Meeting Cancelled"}),
            ),
            (
                "Drop Helen a line that the keys are under the mat",
                "gmail/send_mail",
                json!({"to": "Helen", "body": "Drop Helen a line that the keys are under the mat"}),
            ),
            (
                "Tell everyone on facebook: garage sale this weekend",
                "facebook/post",
                json!({"text": "garage sale this weekend", "audience": "public"}),
            ),
        ] {
            assert_eq!(check(request, id, input.clone()), (input, vec![]), "{request}");
        }
    }

    #[test]
    fn optional_values_that_were_made_up_are_dropped() {
        let input = json!({"to": "Maria", "body": "The package arrived", "subject": "Good news"});
        let request = "Send an email to Maria saying the package arrived";
        let left = json!({"to": "Maria", "body": "The package arrived"});
        assert_eq!(check(request, "gmail/send_mail", input), (left, vec![]));
    }
}
