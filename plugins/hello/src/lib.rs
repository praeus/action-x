//! A sample action-x plugin. `actions.json` declares its actions, and names the
//! target of each that `exec` gets.

wit_bindgen::generate!({ path: "../../wit", world: "plugin" });

use action_x::plugin::host::{self, Level};
use exports::action_x::plugin::guest::{Error, Guest};
use serde_json::{json, Value};

struct Hello;

export!(Hello);

impl Guest for Hello {
    fn exec(target: String, input: String) -> Result<String, Error> {
        let input = parse(&input)?;
        let output = match target.as_str() {
            "greet" => json!(greeting(&input)?),
            "save_greeting" => save_greeting(&input)?,
            _ => return Err(error("not_found", format!("target `{target}`"))),
        };
        Ok(output.to_string())
    }
}

/// The greeting for the `name` in the input, worded by the config.
fn greeting(input: &Value) -> Result<String, Error> {
    let config = parse(&host::get_config())?;
    let greeting = config["greeting"].as_str().unwrap_or("Hello");
    // The app has checked the input against the action's schema.
    let name = input["name"].as_str().unwrap_or_default();
    host::log(Level::Info, &format!("greeting {name}"));
    Ok(format!("{greeting}, {name}!"))
}

/// Store the greeting as a document, by running an action of the `docs` plugin.
/// The document is in this plugin's namespace, `hello`.
fn save_greeting(input: &Value) -> Result<Value, Error> {
    let document = json!({ "contents": { "text": greeting(input)? } });
    let created = host::exec("docs", "create", &document.to_string()).map_err(|e| Error {
        kind: e.kind,
        message: e.message,
    })?;
    Ok(parse(&created)?["name"].take())
}

fn parse(json: &str) -> Result<Value, Error> {
    serde_json::from_str(json).map_err(|e| error("invalid_argument", e.to_string()))
}

fn error(kind: &str, message: String) -> Error {
    Error {
        kind: kind.into(),
        message,
    }
}
