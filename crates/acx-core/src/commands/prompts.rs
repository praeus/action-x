//! What the model is asked, and the JSON Schemas of its answers. The wording was tried
//! out with `tools/command-bench`; measure again after changing it.

use chrono::{Days, NaiveDate};
use serde_json::{json, Map, Value};

use super::local::id;
use super::reply::Earlier;
use crate::{Action, GenerateOptions};

/// A question for the model: the prompt and how to generate the answer.
pub type Question = (String, GenerateOptions);

fn question(system: impl Into<String>, user: String, schema: Value, max_tokens: u32) -> Question {
    let options = GenerateOptions::deterministic()
        .system(system)
        .json_schema(schema)
        .max_tokens(max_tokens);
    (user, options)
}

/// What the user wants.
#[derive(Clone, Copy)]
pub struct Asked<'a> {
    pub request: &'a str,
    /// What the request is a reply to.
    pub earlier: Option<&'a Earlier>,
}

impl Asked<'_> {
    /// The end of a question.
    fn text(self) -> String {
        let request = self.request;
        match self.earlier {
            None => format!("Request: {request}"),
            Some(earlier) => format!(
                "{}\n\nThe request is a reply to that, and may refer to it.\nRequest: {request}",
                earlier.text
            ),
        }
    }
}

/// Asks for a list of search queries.
pub fn queries(asked: Asked) -> Question {
    let system = "You turn a user's request into search queries for a list of app actions. \
        Reply with a JSON array of 2 to 4 short queries. Each names the kind of action, with \
        different words, and leaves out names and details.\n\
        Example: \"Tell Bob I'm sick\" -> [\"send message\", \"send email\", \"write to someone\"]";
    let schema = json!({
        "type": "array", "minItems": 2, "maxItems": 4,
        "items": { "type": "string", "minLength": 3, "maxLength": 40 }
    });
    let user = match asked.earlier {
        None => asked.request.to_owned(),
        Some(_) => asked.text(),
    };
    question(system, user, schema, 250)
}

/// What the model says to answer the user itself: see [`choice`].
pub const ANSWER: &str = "answer";

/// Asks for the number of one of the actions, from 1, or [`ANSWER`], or `none`. This is no
/// JSON: held to `"none"` with its quotes, models that mean `none` often pick a number
/// instead.
pub fn choice(asked: Asked, actions: &[Action]) -> Question {
    let system = "You pick the action that does what the user asks. Reply with its number only. \
        If no action does it, reply with answer if words are all that the user wants, and you \
        can give them yourself, or else with none.";
    let mut user = String::from("Actions:\n");
    for (n, action) in actions.iter().enumerate() {
        let spec = &action.spec;
        user += &format!("{}. {}: {}", n + 1, id(action), shorten(&spec.description));
        if !spec.phrases.is_empty() {
            let phrases: Vec<_> = spec.phrases.iter().take(2).map(|p| shorten(p)).collect();
            user += &format!(" (e.g. {})", phrases.join("; "));
        }
        user.push('\n');
    }
    user += &format!(
        "{ANSWER}. No action is needed: a question, a text to write or small talk\n\
        none. It needs an action or information that is not here\n\n{}",
        asked.text()
    );
    let numbers = (1..=actions.len()).map(|n| n.to_string());
    let options = GenerateOptions::deterministic()
        .system(system)
        .choices(numbers.chain([ANSWER, "none"].map(str::to_owned)))
        .max_tokens(8);
    (user, options)
}

/// Asks whether the model can answer a request that no action fits: [`ANSWER`] or `none`.
/// Models that see actions often say `none` to a question that they could answer.
pub fn can_answer(asked: Asked, today: NaiveDate) -> Question {
    let system = format!(
        "You decide whether you can reply to a request in words. {}\n\
        Reply with none if it asks for something to be done, such as buying, sending, playing, \
        saving or changing something, if it changes or repeats an earlier request for that, or \
        if it takes news or facts about the user that are not written here.\n\
        Reply with answer to everything else: any other question, a text to write, or small \
        talk. That includes what is asked about an earlier result, even if only its start is \
        written here.",
        days(today)
    );
    let options = GenerateOptions::deterministic()
        .system(system)
        .choices([ANSWER, "none"].map(str::to_owned))
        .max_tokens(8);
    (asked.text(), options)
}

/// The most tokens that an answer in words has.
pub const MAX_ANSWER: u32 = 700;

/// Asks for an answer in words, which nothing holds to a form.
pub fn answer(asked: Asked, today: NaiveDate) -> Question {
    let system = format!(
        "You answer the user in plain text without Markdown, in the language of the request \
        and in a few sentences, unless it asks for more. {}\n\
        Use your general knowledge, and what is written here. You cannot look anything up or \
        do anything, and nothing has been done for this request. If it asks for something to \
        be done, say only that you found no action for it. If you do not know something, say \
        so. \
        Begin with the answer itself. \
        If an earlier result ends with \"…\", you see only its start: say that too.",
        days(today)
    );
    let options = GenerateOptions::deterministic().system(system).max_tokens(MAX_ANSWER);
    (asked.text(), options)
}

/// One line of at most 200 characters. A plugin can describe its actions at length.
fn shorten(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    words.join(" ").chars().take(200).collect()
}

/// Asks for `{"input": {...}}`, or `{"missing": [...]}` with the names of required
/// parameters that the request does not give. `problem` is what was wrong with an earlier
/// answer.
pub fn input(
    asked: Asked,
    action: &Action,
    schema: &Value,
    today: NaiveDate,
    problem: Option<&str>,
) -> Question {
    let system = format!(
        "You fill in the parameters of an action from the user's request. {}\n\
        Reply with {{\"input\": {{...}}}}, using only what the request says. Leave out optional \
        parameters that it does not mention. If it does not give a required parameter, reply \
        with {{\"missing\": [\"name\"]}} instead. Never make up a value.",
        days(today)
    );
    let mut user = format!(
        "Action: {}: {}\nParameters (JSON Schema): {}\n\n{}",
        id(action),
        action.spec.description,
        without_titles(schema),
        asked.text()
    );
    if let Some(problem) = problem {
        user += &format!("\n\nAn earlier answer was wrong: {problem}");
    }
    question(system, user, input_answer(schema), 600)
}

/// "Today is Monday 2026-12-28. Tomorrow is ...": models are bad at counting days.
fn days(today: NaiveDate) -> String {
    let day = |n: u64| (today + Days::new(n)).format("%A %Y-%m-%d").to_string();
    let next: Vec<_> = (2..6).map(day).collect();
    format!(
        "Today is {}. Tomorrow is {}, then {} and {}.",
        day(0),
        day(1),
        next.join(", "),
        day(6)
    )
}

/// The schema as the model sees it, without what does not help it.
fn without_titles(schema: &Value) -> Value {
    let Value::Object(object) = schema else {
        return schema.clone();
    };
    // At the root only: a parameter may be called `title`.
    let useful = |key: &str| !matches!(key, "$schema" | "title");
    let kept = object.iter().filter(|(key, _)| useful(key));
    kept.map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Map<_, _>>()
        .into()
}

fn input_answer(schema: &Value) -> Value {
    let mut input = schema.clone();
    let mut answer = Map::new();
    if let Value::Object(input) = &mut input {
        // References start from the root, so the definitions have to be there.
        for key in ["$defs", "definitions"] {
            if let Some(definitions) = input.remove(key) {
                answer.insert(key.into(), definitions);
            }
        }
    }
    let mut options = vec![object_with("input", input)];
    let required = schema["required"].as_array();
    if let Some(names) = required.filter(|names| !names.is_empty()) {
        options.push(object_with("missing", some_of(names)));
    }
    answer.insert("oneOf".into(), options.into());
    answer.into()
}

fn object_with(key: &str, schema: Value) -> Value {
    json!({
        "type": "object", "properties": { key: schema }, "required": [key],
        "additionalProperties": false
    })
}

/// Lists of some of these names, each once: a grammar cannot say that items must differ,
/// and models may repeat them without end. For many names the length is all that is
/// limited, as there would be too many lists.
fn some_of(names: &[Value]) -> Value {
    if names.len() > 5 {
        return json!({
            "type": "array", "minItems": 1, "maxItems": names.len(), "items": { "enum": names }
        });
    }
    let lists = (1..1_usize << names.len()).map(|chosen| {
        let chosen = names
            .iter()
            .enumerate()
            .filter(|(n, _)| chosen >> n & 1 == 1);
        chosen.map(|(_, name)| name.clone()).collect::<Value>()
    });
    json!({ "enum": lists.collect::<Vec<_>>() })
}

/// The schema of an action's input with every parameter optional.
pub fn all_optional(schema: &Value) -> Value {
    let mut schema = schema.clone();
    if let Some(schema) = schema.as_object_mut() {
        schema.remove("required");
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_coming_week_is_spelled_out() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!(
            days(today),
            "Today is Monday 2026-12-28. Tomorrow is Tuesday 2026-12-29, then Wednesday \
             2026-12-30, Thursday 2026-12-31, Friday 2027-01-01, Saturday 2027-01-02 and Sunday \
             2027-01-03."
        );
    }

    #[test]
    fn missing_names_are_listed_once_each() {
        let names = [json!("a"), json!("b")];
        let lists = json!({ "enum": [["a"], ["b"], ["a", "b"]] });
        assert_eq!(some_of(&names), lists);
    }

    #[test]
    fn definitions_move_to_the_root_of_the_answer() {
        let schema = json!({
            "type": "object", "required": ["pet"],
            "properties": { "pet": { "$ref": "#/$defs/Pet" } },
            "$defs": { "Pet": { "type": "string" } }
        });
        let answer = input_answer(&schema);
        assert_eq!(answer["$defs"], schema["$defs"]);
        let input = &answer["oneOf"][0]["properties"]["input"];
        assert!(input.get("$defs").is_none());
        let validator = crate::schema::compile(&answer).unwrap();
        assert!(validator.is_valid(&json!({ "input": { "pet": "cat" } })));
        assert!(validator.is_valid(&json!({ "missing": ["pet"] })));
        assert!(!validator.is_valid(&json!({ "missing": [] })));
    }
}
