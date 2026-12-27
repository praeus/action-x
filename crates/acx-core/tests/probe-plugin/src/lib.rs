//! A plugin whose targets try out what plugins can and cannot do. The tests in
//! `wasm.rs` write its JSON files.

wit_bindgen::generate!({ path: "../../../../wit", world: "plugin" });

use std::sync::atomic::{AtomicU32, Ordering};

use action_x::plugin::host;
use exports::action_x::plugin::guest::{Error, Guest};
use serde_json::{json, Value};

struct Probe;

export!(Probe);

static CALLS: AtomicU32 = AtomicU32::new(0);

impl Guest for Probe {
    fn exec(target: String, input: String) -> Result<String, Error> {
        let input: Value = serde_json::from_str(&input).unwrap();
        let output = match target.as_str() {
            // How often this memory has been used.
            "count" => json!(CALLS.fetch_add(1, Ordering::Relaxed) + 1),
            "config" => return Ok(host::get_config()),
            // Runs the action given in the input.
            "run" => {
                let text = |key: &str| input[key].as_str().unwrap().to_owned();
                let result = host::exec(
                    &text("plugin"),
                    &text("action"),
                    &input["input"].to_string(),
                );
                return result.map_err(|e| Error {
                    kind: e.kind,
                    message: e.message,
                });
            }
            "print" => {
                println!("printed");
                Value::Null
            }
            "panic" => panic!("on purpose"),
            "spin" => loop {
                std::hint::black_box(0);
            },
            "fill_memory" => {
                let mut blocks = Vec::new();
                loop {
                    blocks.push(std::hint::black_box(vec![1u8; 16 << 20]));
                }
            }
            "use_memory" => {
                let bytes = (input["mb"].as_u64().unwrap() as usize) << 20;
                json!(std::hint::black_box(vec![1u8; bytes]).len() >> 20)
            }
            "file" => json!(std::fs::read_dir("/").is_ok()),
            "network" => {
                json!(std::net::TcpStream::connect(input["address"].as_str().unwrap()).is_ok())
            }
            "environment" => json!(std::env::vars().count()),
            "not_json" => return Ok("oops".into()),
            "unknown_kind" => {
                return Err(Error {
                    kind: "odd".into(),
                    message: "something odd".into(),
                })
            }
            _ => unreachable!("{target}"),
        };
        Ok(output.to_string())
    }
}
