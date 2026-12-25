//! [`DocPlugin`]: the document store, as actions.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{action, action_returning, parse_input, ExecContext, Plugin, PluginConfig};
use crate::{DocManager, Document, Error, ListQuery, Page, Result, Scope, SearchHit};

/// Surfaces [`DocManager`] as the plugin `docs`. Its actions work on the
/// documents of whoever runs them, or on global ones. Changing schemas is left
/// out, since all namespaces share them.
pub struct DocPlugin {
    docs: Arc<dyn DocManager>,
}

impl DocPlugin {
    pub const NAME: &'static str = "docs";

    pub fn new(docs: Arc<dyn DocManager>) -> Self {
        Self { docs }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    #[serde(default)]
    scope: Scope,
    /// Generated if left out.
    #[serde(default)]
    name: Option<String>,
    /// Name of the schema that the contents must satisfy, if any.
    #[serde(default)]
    schema: Option<String>,
    contents: Value,
}

/// One document.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    #[serde(default)]
    scope: Scope,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Set {
    #[serde(default)]
    scope: Scope,
    name: String,
    contents: Value,
}

/// One field of a document.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Field {
    #[serde(default)]
    scope: Scope,
    name: String,
    /// JSON Pointer (`/address/city`) or dotted path (`address.city`).
    path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetField {
    #[serde(default)]
    scope: Scope,
    name: String,
    /// JSON Pointer (`/address/city`) or dotted path (`address.city`). For an
    /// array the last segment may be an index, or `-` to append.
    path: String,
    value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MergeUpsert {
    #[serde(default)]
    scope: Scope,
    name: String,
    /// Left out, an existing document keeps its schema.
    #[serde(default)]
    schema: Option<String>,
    /// JSON Merge Patch: objects merge, `null` deletes a key, anything else
    /// replaces.
    patch: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    query: ListQuery,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    text: String,
    #[serde(default)]
    query: ListQuery,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetSchema {
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListSchemas {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Validate {
    /// Name of the schema.
    schema: String,
    contents: Value,
}

#[async_trait]
impl Plugin for DocPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![
                action_returning::<Create, Document>(
                    "create",
                    "Store a new document",
                    &["create a document", "save a new document"],
                ),
                action_returning::<Target, Option<Document>>(
                    "get",
                    "Get a document, or null if there is none",
                    &["open a document", "show a document"],
                ),
                action_returning::<Set, Document>(
                    "set",
                    "Replace the whole contents of a document",
                    &["replace a document"],
                ),
                action_returning::<Field, Option<Value>>(
                    "get_field",
                    "Get one field of a document, or null if it is absent",
                    &["read a field of a document"],
                ),
                action_returning::<SetField, Document>(
                    "set_field",
                    "Set one field of a document",
                    &["change a field of a document"],
                ),
                action_returning::<Field, Document>(
                    "remove_field",
                    "Remove one field of a document",
                    &["remove a field from a document"],
                ),
                action_returning::<MergeUpsert, Document>(
                    "merge_upsert",
                    "Merge changes into a document, creating it if it is absent",
                    &["update a document"],
                ),
                action_returning::<Target, bool>(
                    "exists",
                    "Tell whether a document exists",
                    &["is there a document"],
                ),
                action_returning::<Target, bool>(
                    "delete",
                    "Delete a document. Returns whether there was one",
                    &["delete a document"],
                ),
                action::<Target>(
                    "verify",
                    "Check a stored document against its schema, failing if it does not match",
                    &["check a document"],
                ),
                action_returning::<List, Page<Document>>(
                    "list",
                    "List documents, with filters, sorting and paging",
                    &["list documents", "show my documents"],
                ),
                action_returning::<Search, Page<SearchHit>>(
                    "search",
                    "Find documents by the text in them",
                    &["search documents", "find a document"],
                ),
                action_returning::<GetSchema, Option<Value>>(
                    "get_schema",
                    "Get a document schema by name, or null if there is none",
                    &["show a document schema"],
                ),
                action_returning::<ListSchemas, Vec<String>>(
                    "list_schemas",
                    "List the names of the document schemas",
                    &["list document schemas"],
                ),
                action::<Validate>(
                    "validate",
                    "Check contents against a document schema without storing them, \
                     failing if they do not match",
                    &["check contents against a schema"],
                ),
            ],
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let docs = &self.docs;
        let namespace = ctx.caller();
        let output = match action {
            "create" => {
                let p: Create = parse_input(input)?;
                let schema = p.schema.as_deref();
                let document = match &p.name {
                    Some(name) => {
                        docs.create(namespace, p.scope, name, schema, p.contents)
                            .await?
                    }
                    None => {
                        docs.create_in(namespace, p.scope, schema, p.contents)
                            .await?
                    }
                };
                serde_json::to_value(document)
            }
            "get" => {
                let p: Target = parse_input(input)?;
                serde_json::to_value(docs.get(namespace, p.scope, &p.name).await?)
            }
            "set" => {
                let p: Set = parse_input(input)?;
                let document = docs
                    .set_contents(namespace, p.scope, &p.name, p.contents)
                    .await?;
                serde_json::to_value(document)
            }
            "get_field" => {
                let p: Field = parse_input(input)?;
                let value = docs.get_field(namespace, p.scope, &p.name, &p.path).await?;
                serde_json::to_value(value)
            }
            "set_field" => {
                let p: SetField = parse_input(input)?;
                let document = docs
                    .set_field(namespace, p.scope, &p.name, &p.path, p.value)
                    .await?;
                serde_json::to_value(document)
            }
            "remove_field" => {
                let p: Field = parse_input(input)?;
                let document = docs
                    .remove_field(namespace, p.scope, &p.name, &p.path)
                    .await?;
                serde_json::to_value(document)
            }
            "merge_upsert" => {
                let p: MergeUpsert = parse_input(input)?;
                let document = docs
                    .merge_upsert(namespace, p.scope, &p.name, p.schema.as_deref(), p.patch)
                    .await?;
                serde_json::to_value(document)
            }
            "exists" => {
                let p: Target = parse_input(input)?;
                serde_json::to_value(docs.exists(namespace, p.scope, &p.name).await?)
            }
            "delete" => {
                let p: Target = parse_input(input)?;
                serde_json::to_value(docs.delete(namespace, p.scope, &p.name).await?)
            }
            "verify" => {
                let p: Target = parse_input(input)?;
                serde_json::to_value(docs.verify(namespace, p.scope, &p.name).await?)
            }
            "list" => {
                let p: List = parse_input(input)?;
                serde_json::to_value(docs.list(namespace, &p.query).await?)
            }
            "search" => {
                let p: Search = parse_input(input)?;
                serde_json::to_value(docs.search(namespace, &p.text, &p.query).await?)
            }
            "get_schema" => {
                let p: GetSchema = parse_input(input)?;
                serde_json::to_value(docs.get_schema(&p.name).await?)
            }
            "list_schemas" => {
                let ListSchemas {} = parse_input(input)?;
                serde_json::to_value(docs.list_schemas().await?)
            }
            "validate" => {
                let p: Validate = parse_input(input)?;
                serde_json::to_value(docs.validate(&p.schema, &p.contents).await?)
            }
            _ => return Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        };
        Ok(output?)
    }
}
