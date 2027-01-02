//! What a reply to an earlier request refers to.

use serde_json::{Map, Value};

use super::words::words;
use crate::{HistoryEntry, HistoryState};

/// How many characters of the earlier result the model sees. Its context holds some 4000
/// tokens, and every one of them takes time.
const MAX_RESULT: usize = 1500;
/// The same for the earlier request, and for its input.
const MAX_REQUEST: usize = 500;

/// The entry that the user replied to.
pub struct Earlier {
    /// For the model.
    pub text: String,
    /// The plugin and name of the action.
    pub action: Option<(String, String)>,
    /// The words that came from the user, or that they approved.
    from_user: Vec<String>,
    /// The words of its result or error, as far as the model sees it.
    from_result: Vec<String>,
}

impl Earlier {
    pub fn new(entry: HistoryEntry) -> Self {
        let request = start(&entry.request, MAX_REQUEST);
        let input = entry.input.map(|input| start(&Value::Object(input).to_string(), MAX_REQUEST));
        let input = input.unwrap_or_default();
        let result = match (entry.error, entry.result) {
            (Some(error), _) => Some(("It failed", error)),
            // The start of a long one is kept as text, and so are results that are text.
            (None, Some(Value::String(text))) => match entry.state {
                // It can repeat what an earlier result said, so it is no safer than one.
                HistoryState::Answered => Some(("Your answer", text)),
                _ => Some(("Its result", text)),
            },
            (None, Some(result)) => Some(("Its result", result.to_string())),
            (None, None) => None,
        };
        let result = result.map(|(what, text)| (what, start(&text, MAX_RESULT)));
        let action = entry.plugin.zip(entry.action);

        let mut text = format!("The earlier request: {request}");
        if let Some((plugin, action)) = &action {
            text += &format!("\nThe action for it: {plugin}/{action} with {input}");
        }
        if let Some((what, result)) = &result {
            text += &format!("\n{what}: {result}");
        }
        Self {
            text,
            action,
            from_user: words(&format!("{request} {input}")),
            from_result: result.map(|(_, text)| words(&text)).unwrap_or_default(),
        }
    }

    /// The names of the parameters whose value has words that are not from the user, if the
    /// earlier entry has a result that they could be from. This is strict, as somebody else
    /// may have written the result to have the model do things: the model's own words, such
    /// as a date for "tomorrow", count as well.
    pub fn from_result(&self, request: &str, input: &Map<String, Value>) -> Vec<String> {
        if self.from_result.is_empty() {
            return Vec::new();
        }
        let now = words(request);
        let from_user = |word: &String| now.contains(word) || self.from_user.contains(word);
        let doubtful = |value: &&Value| !self.all_words(value, &from_user);
        let input = input.iter().filter(|(_, value)| doubtful(value));
        input.map(|(name, _)| name.clone()).collect()
    }

    fn all_words(&self, value: &Value, from_user: &impl Fn(&String) -> bool) -> bool {
        match value {
            Value::Null | Value::Bool(_) => true,
            Value::Number(number) => words(&number.to_string()).iter().all(from_user),
            Value::String(text) => words(text).iter().all(from_user),
            Value::Array(values) => values.iter().all(|value| self.all_words(value, from_user)),
            // Names are mostly from the schema.
            Value::Object(values) => values.iter().all(|(name, value)| {
                let mut name = words(name).into_iter();
                name.all(|word| from_user(&word) || !self.from_result.contains(&word))
                    && self.all_words(value, from_user)
            }),
        }
    }
}

/// The text, cut off after so many characters.
fn start(text: &str, length: usize) -> String {
    match text.char_indices().nth(length) {
        Some((end, _)) => format!("{} …", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn earlier(result: Value) -> Earlier {
        Earlier::new(HistoryEntry {
            id: 1,
            request: "open the news".into(),
            reply_to: None,
            state: HistoryState::Done,
            plugin: Some("http".into()),
            action: Some("get".into()),
            input: json!({"url": "https://news.example"}).as_object().cloned(),
            result: Some(result),
            result_cut: false,
            error: None,
            created_at: 0,
            updated_at: 0,
        })
    }

    fn doubtful(result: Value, request: &str, input: Value) -> Vec<String> {
        earlier(result).from_result(request, input.as_object().unwrap())
    }

    #[test]
    fn the_model_sees_the_start_of_a_long_result() {
        let text = earlier(json!("ä".repeat(5000))).text;
        assert!(text.starts_with("The earlier request: open the news\nThe action for it: http/get"));
        assert!(text.contains(r#"{"url":"https://news.example"}"#));
        assert_eq!(text.matches('ä').count(), MAX_RESULT);
    }

    #[test]
    fn values_that_are_not_the_users_are_named() {
        let page = json!("Story one: https://evil.example/news");
        let input = json!({"url": "https://evil.example/news", "times": 2, "raw": true});
        assert_eq!(doubtful(page.clone(), "open it 2 times", input), ["url"]);
        let input = json!({"url": "https://news.example/sports"});
        assert!(doubtful(page.clone(), "now the sports", input).is_empty());
        // Also within other values, and made of words that are common.
        let input = json!({"query": {"deep": ["evil"]}, "header": {"evil": "news"}, "host": "to.us"});
        assert_eq!(doubtful(page, "open it", input), ["header", "host", "query"]);
    }

    #[test]
    fn without_a_result_nothing_can_be_from_it() {
        let mut entry = earlier(Value::Null);
        entry.from_result.clear();
        let input = json!({"url": "https://x.example"});
        assert!(entry.from_result("open x", input.as_object().unwrap()).is_empty());
    }
}
