//! [`DocPlugin`]: the document store, as actions.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{action, action_returning, parse_input, ExecContext, Plugin, PluginConfig};
use crate::{
    DocManager, Document, Error, ListQuery, ListScope, Page, Result, Scope, SearchHit, ASSISTANT,
    GLOBAL_NAMESPACE,
};

/// Surfaces [`DocManager`] as the plugin `docs`. Its actions work on the
/// documents of whoever runs them, or on global ones. The assistant has no namespace,
/// so for it they work on global documents unless it names a namespace, and it lists
/// and searches every one. Changing schemas is left out, since all namespaces share
/// them.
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
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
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
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Set {
    #[serde(default)]
    scope: Scope,
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
    name: String,
    contents: Value,
}

/// One field of a document.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Field {
    #[serde(default)]
    scope: Scope,
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
    name: String,
    /// JSON Pointer (`/address/city`) or dotted path (`address.city`).
    path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetField {
    #[serde(default)]
    scope: Scope,
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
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
    /// Only for the assistant: the namespace of the document, instead of the global
    /// one.
    #[serde(default)]
    namespace: Option<String>,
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
    /// Only for the assistant: cover this namespace alone, instead of every one.
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    query: ListQuery,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    text: String,
    /// Only for the assistant: cover this namespace alone, instead of every one.
    #[serde(default)]
    namespace: Option<String>,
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

/// Where an action finds a document: what to pass to [`DocManager`]. `named` is the
/// namespace that the input gives.
fn place<'a>(
    ctx: &'a ExecContext,
    scope: Scope,
    named: &'a Option<String>,
) -> Result<(&'a str, Scope)> {
    match named.as_deref() {
        None if ctx.is_assistant() => Ok((ASSISTANT, Scope::Global)),
        None => Ok((ctx.namespace()?, scope)),
        Some(_) if !ctx.is_assistant() => Err(names_another(ctx)),
        Some(GLOBAL_NAMESPACE) => Ok((ASSISTANT, Scope::Global)),
        Some(_) if scope == Scope::Global => Err(contradiction()),
        Some(namespace) => Ok((namespace, Scope::Namespace)),
    }
}

/// The same for a listing or search. Changes the scope of the query to suit.
fn range<'a>(
    ctx: &'a ExecContext,
    query: &mut ListQuery,
    named: &'a Option<String>,
) -> Result<&'a str> {
    let (namespace, scope) = match named.as_deref() {
        None if ctx.is_assistant() => match query.scope {
            ListScope::Global => (ASSISTANT, ListScope::Global),
            _ => (ASSISTANT, ListScope::All),
        },
        None if query.scope == ListScope::All => return Err(names_another(ctx)),
        None => (ctx.namespace()?, query.scope),
        Some(_) if !ctx.is_assistant() => return Err(names_another(ctx)),
        Some(GLOBAL_NAMESPACE) => (ASSISTANT, ListScope::Global),
        Some(_) if query.scope == ListScope::Global => return Err(contradiction()),
        Some(namespace) => (namespace, ListScope::Namespace),
    };
    query.scope = scope;
    Ok(namespace)
}

fn names_another(ctx: &ExecContext) -> Error {
    Error::NotAllowed(format!(
        "`{}` can use only its own documents and the global ones",
        ctx.caller_name()
    ))
}

fn contradiction() -> Error {
    Error::InvalidArgument("the scope is global but a namespace is given".into())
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
                )
                .read_only(),
                action_returning::<Set, Document>(
                    "set",
                    "Replace the whole contents of a document",
                    &["replace a document"],
                ),
                action_returning::<Field, Option<Value>>(
                    "get_field",
                    "Get one field of a document, or null if it is absent",
                    &["read a field of a document"],
                )
                .read_only(),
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
                )
                .read_only(),
                action_returning::<Target, bool>(
                    "delete",
                    "Delete a document. Returns whether there was one",
                    &["delete a document"],
                ),
                action::<Target>(
                    "verify",
                    "Check a stored document against its schema, failing if it does not match",
                    &["check a document"],
                )
                .read_only(),
                action_returning::<List, Page<Document>>(
                    "list",
                    "List documents, with filters, sorting and paging",
                    &["list documents", "show my documents"],
                )
                .read_only(),
                action_returning::<Search, Page<SearchHit>>(
                    "search",
                    "Find documents by the text in them",
                    &["search documents", "find a document"],
                )
                .read_only(),
                action_returning::<GetSchema, Option<Value>>(
                    "get_schema",
                    "Get a document schema by name, or null if there is none",
                    &["show a document schema"],
                )
                .read_only(),
                action_returning::<ListSchemas, Vec<String>>(
                    "list_schemas",
                    "List the names of the document schemas",
                    &["list document schemas"],
                )
                .read_only(),
                action::<Validate>(
                    "validate",
                    "Check contents against a document schema without storing them, \
                     failing if they do not match",
                    &["check contents against a schema"],
                )
                .read_only(),
            ],
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let docs = &self.docs;
        let output = match action {
            "create" => {
                let p: Create = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let schema = p.schema.as_deref();
                let document = match &p.name {
                    Some(name) => {
                        docs.create(namespace, scope, name, schema, p.contents)
                            .await?
                    }
                    None => {
                        docs.create_in(namespace, scope, schema, p.contents)
                            .await?
                    }
                };
                serde_json::to_value(document)
            }
            "get" => {
                let p: Target = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                serde_json::to_value(docs.get(namespace, scope, &p.name).await?)
            }
            "set" => {
                let p: Set = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let document = docs
                    .set_contents(namespace, scope, &p.name, p.contents)
                    .await?;
                serde_json::to_value(document)
            }
            "get_field" => {
                let p: Field = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let value = docs.get_field(namespace, scope, &p.name, &p.path).await?;
                serde_json::to_value(value)
            }
            "set_field" => {
                let p: SetField = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let document = docs
                    .set_field(namespace, scope, &p.name, &p.path, p.value)
                    .await?;
                serde_json::to_value(document)
            }
            "remove_field" => {
                let p: Field = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let document = docs
                    .remove_field(namespace, scope, &p.name, &p.path)
                    .await?;
                serde_json::to_value(document)
            }
            "merge_upsert" => {
                let p: MergeUpsert = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                let document = docs
                    .merge_upsert(namespace, scope, &p.name, p.schema.as_deref(), p.patch)
                    .await?;
                serde_json::to_value(document)
            }
            "exists" => {
                let p: Target = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                serde_json::to_value(docs.exists(namespace, scope, &p.name).await?)
            }
            "delete" => {
                let p: Target = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                serde_json::to_value(docs.delete(namespace, scope, &p.name).await?)
            }
            "verify" => {
                let p: Target = parse_input(input)?;
                let (namespace, scope) = place(ctx, p.scope, &p.namespace)?;
                serde_json::to_value(docs.verify(namespace, scope, &p.name).await?)
            }
            "list" => {
                let mut p: List = parse_input(input)?;
                let namespace = range(ctx, &mut p.query, &p.namespace)?;
                serde_json::to_value(docs.list(namespace, &p.query).await?)
            }
            "search" => {
                let mut p: Search = parse_input(input)?;
                let namespace = range(ctx, &mut p.query, &p.namespace)?;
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
