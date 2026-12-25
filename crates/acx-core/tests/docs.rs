//! DocManager behaviour against a real libSQL database.

use acx_core::Scope::{self, Global, Namespace};
use acx_core::{
    DocManager, Document, Error, FieldFilter, FilterOp, ListQuery, ListScope, LocalDocManager,
    Page, SearchHit, Sort, SortKey, GLOBAL_NAMESPACE,
};
use serde_json::{json, Value};

/// The namespace used by tests that are not about namespaces.
const NS: &str = "test";

async fn db() -> LocalDocManager {
    LocalDocManager::open_in_memory().await.unwrap()
}

fn person_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string" },
            "age": { "type": "integer", "minimum": 0 },
            "address": {
                "type": "object",
                "properties": { "city": { "type": "string" } }
            },
            "tags": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["name"]
    })
}

async fn db_with_people() -> LocalDocManager {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();
    for (id, name, age, city) in [
        ("p1", "Ada Lovelace", 36, "London"),
        ("p2", "Alan Turing", 41, "Manchester"),
        ("p3", "Grace Hopper", 85, "New York"),
        ("p4", "Edsger Dijkstra", 72, "Nuenen"),
        ("p5", "Barbara Liskov", 85, "Boston"),
    ] {
        db.create(
            NS,
            Namespace,
            id,
            Some("person"),
            json!({"name": name, "age": age, "address": {"city": city}}),
        )
        .await
        .unwrap();
    }
    db
}

fn ids<T>(items: &[T], id: impl Fn(&T) -> &str) -> Vec<String> {
    items.iter().map(|i| id(i).to_owned()).collect()
}

// ----- schemas -------------------------------------------------------------

#[tokio::test]
async fn schema_put_get_list_delete() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();
    db.put_schema("note", json!({"type": "object"}))
        .await
        .unwrap();
    assert_eq!(
        db.get_schema("person").await.unwrap(),
        Some(person_schema())
    );
    assert_eq!(db.get_schema("nope").await.unwrap(), None);
    assert_eq!(db.list_schemas().await.unwrap(), vec!["note", "person"]);

    assert!(db.delete_schema("note").await.unwrap());
    assert!(!db.delete_schema("note").await.unwrap());
    assert_eq!(db.list_schemas().await.unwrap(), vec!["person"]);
}

#[tokio::test]
async fn invalid_schema_is_rejected() {
    let db = db().await;
    let err = db
        .put_schema("bad", json!({"type": "not-a-type"}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidSchema(_)), "{err:?}");
}

#[tokio::test]
async fn validate_reports_every_violation() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();
    db.validate("person", &json!({"name": "x", "age": 3}))
        .await
        .unwrap();
    match db
        .validate("person", &json!({"age": -1, "tags": [1]}))
        .await
    {
        Err(Error::Validation(errors)) => assert_eq!(errors.len(), 3, "{errors:?}"),
        other => panic!("expected validation errors, got {other:?}"),
    }
    assert!(matches!(
        db.validate("missing", &json!({})).await,
        Err(Error::SchemaNotFound(_))
    ));
}

#[tokio::test]
async fn schema_in_use_cannot_be_deleted() {
    let db = db_with_people().await;
    assert!(matches!(
        db.delete_schema("person").await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn verify_rechecks_after_schema_change() {
    let db = db_with_people().await;
    db.verify(NS, Namespace, "p1").await.unwrap();
    // Tighten the schema: existing data no longer fits.
    let mut stricter = person_schema();
    stricter["properties"]["age"]["maximum"] = json!(50);
    db.put_schema("person", stricter).await.unwrap();
    db.verify(NS, Namespace, "p1").await.unwrap();
    assert!(matches!(
        db.verify(NS, Namespace, "p3").await,
        Err(Error::Validation(_))
    ));
    assert!(matches!(
        db.verify(NS, Namespace, "zzz").await,
        Err(Error::NotFound(_))
    ));
}

// ----- create / get / set --------------------------------------------------

#[tokio::test]
async fn create_and_get() {
    let db = db().await;
    let e = db
        .create_in(NS, Namespace, None, json!({"title": "hello"}))
        .await
        .unwrap();
    assert_eq!(e.name.len(), 36, "uuid name");
    assert_eq!(e.schema, None);
    assert!(e.created_at > 0 && e.created_at == e.updated_at);

    assert_eq!(
        db.get(NS, Namespace, &e.name).await.unwrap(),
        Some(e.clone())
    );
    assert_eq!(
        db.get_contents(NS, Namespace, &e.name).await.unwrap(),
        Some(json!({"title": "hello"}))
    );
    assert_eq!(db.get(NS, Namespace, "missing").await.unwrap(), None);
    assert_eq!(
        db.get_contents(NS, Namespace, "missing").await.unwrap(),
        None
    );
}

#[tokio::test]
async fn create_validates_against_schema() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();
    let err = db
        .create_in(NS, Namespace, Some("person"), json!({"age": 3}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert!(matches!(
        db.create_in(NS, Namespace, Some("nope"), json!({})).await,
        Err(Error::SchemaNotFound(_))
    ));
    let e = db
        .create_in(NS, Namespace, Some("person"), json!({"name": "Ada"}))
        .await
        .unwrap();
    assert_eq!(e.schema.as_deref(), Some("person"));
}

#[tokio::test]
async fn create_rejects_duplicates() {
    let db = db().await;
    db.create(NS, Namespace, "a", None, json!(1)).await.unwrap();
    assert!(matches!(
        db.create(NS, Namespace, "a", None, json!(2)).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        db.create(NS, Namespace, "", None, json!(2)).await,
        Err(Error::InvalidName(_))
    ));
}

#[tokio::test]
async fn set_contents_replaces_and_validates() {
    let db = db_with_people().await;
    let before = db.get(NS, Namespace, "p1").await.unwrap().unwrap();
    let after = db
        .set_contents(NS, Namespace, "p1", json!({"name": "Augusta Ada King"}))
        .await
        .unwrap();
    assert_eq!(after.contents, json!({"name": "Augusta Ada King"}));
    assert_eq!(after.created_at, before.created_at);
    assert!(after.updated_at >= before.updated_at);

    assert!(matches!(
        db.set_contents(NS, Namespace, "p1", json!({"age": 1}))
            .await,
        Err(Error::Validation(_))
    ));
    // The failed write left the stored document alone.
    assert_eq!(
        db.get(NS, Namespace, "p1").await.unwrap().unwrap().contents,
        after.contents
    );
    assert!(matches!(
        db.set_contents(NS, Namespace, "missing", json!({})).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn exists_and_delete() {
    let db = db_with_people().await;
    assert!(db.exists(NS, Namespace, "p1").await.unwrap());
    assert!(!db.exists(NS, Namespace, "nope").await.unwrap());
    assert!(db.delete(NS, Namespace, "p1").await.unwrap());
    assert!(!db.delete(NS, Namespace, "p1").await.unwrap());
    assert!(!db.exists(NS, Namespace, "p1").await.unwrap());
}

// ----- fields ----------------------------------------------------------------

#[tokio::test]
async fn get_field() {
    let db = db_with_people().await;
    assert_eq!(
        db.get_field(NS, Namespace, "p1", "/address/city")
            .await
            .unwrap(),
        Some(json!("London"))
    );
    assert_eq!(
        db.get_field(NS, Namespace, "p1", "address.city")
            .await
            .unwrap(),
        Some(json!("London"))
    );
    assert_eq!(
        db.get_field(NS, Namespace, "p1", "")
            .await
            .unwrap()
            .unwrap()["age"],
        json!(36)
    );
    assert_eq!(
        db.get_field(NS, Namespace, "p1", "/address/zip")
            .await
            .unwrap(),
        None
    );
    assert!(matches!(
        db.get_field(NS, Namespace, "nope", "/name").await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn set_field_creates_paths_and_validates() {
    let db = db_with_people().await;
    let e = db
        .set_field(NS, Namespace, "p1", "/age", json!(37))
        .await
        .unwrap();
    assert_eq!(e.contents["age"], json!(37));

    let e = db
        .set_field(NS, Namespace, "p1", "address.zip", json!("NW1"))
        .await
        .unwrap();
    assert_eq!(
        e.contents["address"],
        json!({"city": "London", "zip": "NW1"})
    );

    db.set_field(NS, Namespace, "p1", "/tags", json!(["math"]))
        .await
        .unwrap();
    let e = db
        .set_field(NS, Namespace, "p1", "/tags/-", json!("poetry"))
        .await
        .unwrap();
    assert_eq!(e.contents["tags"], json!(["math", "poetry"]));

    // Schema violation: nothing is written.
    assert!(matches!(
        db.set_field(NS, Namespace, "p1", "/age", json!("old"))
            .await,
        Err(Error::Validation(_))
    ));
    assert_eq!(
        db.get_field(NS, Namespace, "p1", "/age").await.unwrap(),
        Some(json!(37))
    );

    // Path through a scalar.
    assert!(matches!(
        db.set_field(NS, Namespace, "p1", "/age/years", json!(1))
            .await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        db.set_field(NS, Namespace, "nope", "/a", json!(1)).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn remove_field() {
    let db = db_with_people().await;
    let e = db
        .remove_field(NS, Namespace, "p1", "/address")
        .await
        .unwrap();
    assert_eq!(e.contents, json!({"name": "Ada Lovelace", "age": 36}));
    // Removing a required field breaks the schema.
    assert!(matches!(
        db.remove_field(NS, Namespace, "p1", "/name").await,
        Err(Error::Validation(_))
    ));
    // Absent field: unchanged.
    let same = db.remove_field(NS, Namespace, "p1", "/nope").await.unwrap();
    assert_eq!(same.updated_at, e.updated_at);
}

// ----- merge upsert ------------------------------------------------------------

#[tokio::test]
async fn merge_upsert_creates_then_merges() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();

    let created = db
        .merge_upsert(
            NS,
            Namespace,
            "x",
            Some("person"),
            json!({"name": "Ada", "address": {"city": "London"}, "drop": null}),
        )
        .await
        .unwrap();
    assert_eq!(
        created.contents,
        json!({"name": "Ada", "address": {"city": "London"}})
    );

    let merged = db
        .merge_upsert(
            NS,
            Namespace,
            "x",
            None,
            json!({"age": 36, "address": {"zip": "NW1"}, "name": "Ada L."}),
        )
        .await
        .unwrap();
    assert_eq!(
        merged.contents,
        json!({"name": "Ada L.", "age": 36, "address": {"city": "London", "zip": "NW1"}})
    );
    assert_eq!(merged.schema.as_deref(), Some("person"));
    assert_eq!(merged.created_at, created.created_at);

    // null deletes a key.
    let merged = db
        .merge_upsert(NS, Namespace, "x", None, json!({"address": null}))
        .await
        .unwrap();
    assert_eq!(merged.contents, json!({"name": "Ada L.", "age": 36}));

    // A merge that breaks the schema is refused.
    assert!(matches!(
        db.merge_upsert(NS, Namespace, "x", None, json!({"name": null}))
            .await,
        Err(Error::Validation(_))
    ));
    assert_eq!(
        db.get_field(NS, Namespace, "x", "/name").await.unwrap(),
        Some(json!("Ada L."))
    );
}

// ----- list ----------------------------------------------------------------------

#[tokio::test]
async fn list_paginates_in_name_order_by_default() {
    let db = db_with_people().await;
    let page = db.list(NS, &ListQuery::new().page(0, 2)).await.unwrap();
    assert_eq!(page.total, 5);
    assert_eq!(ids(&page.items, |e| &e.name), ["p1", "p2"]);
    assert!(page.has_more());

    let page = db.list(NS, &ListQuery::new().page(4, 2)).await.unwrap();
    assert_eq!(ids(&page.items, |e| &e.name), ["p5"]);
    assert!(!page.has_more());

    assert!(matches!(
        db.list(NS, &ListQuery::new().page(0, 0)).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn list_sorts_by_fields() {
    let db = db_with_people().await;
    let q = ListQuery::new()
        .sort(Sort::desc(SortKey::Field("/age".into())))
        .sort(Sort::asc(SortKey::Field("name".into())));
    let page = db.list(NS, &q).await.unwrap();
    // Two 85-year-olds, ordered by name.
    assert_eq!(
        ids(&page.items, |e| &e.name),
        ["p5", "p3", "p4", "p2", "p1"]
    );

    let q = ListQuery::new().sort(Sort::asc(SortKey::Field("/address/city".into())));
    let page = db.list(NS, &q).await.unwrap();
    assert_eq!(
        ids(&page.items, |e| &e.name),
        ["p5", "p1", "p2", "p3", "p4"]
    );

    assert!(matches!(
        db.list(NS, &ListQuery::new().sort(Sort::asc(SortKey::Rank)))
            .await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn list_filters_by_field() {
    let db = db_with_people().await;
    db.create(NS, Namespace, "n1", None, json!({"text": "not a person"}))
        .await
        .unwrap();

    let list = |q: ListQuery| {
        let db = &db;
        async move { ids(&db.list(NS, &q).await.unwrap().items, |e| &e.name) }
    };

    assert_eq!(list(ListQuery::new().schema("person")).await.len(), 5);
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/name", FilterOp::Contains, "an"))).await,
        ["p2"], // "Alan Turing"; matching is case-insensitive but needs the substring
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("name", FilterOp::Contains, "RA"))).await,
        ["p3", "p4", "p5"],
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new(
            "/address/city",
            FilterOp::StartsWith,
            "new"
        )))
        .await,
        ["p3"],
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/age", FilterOp::Eq, 85))).await,
        ["p3", "p5"],
    );
    assert_eq!(
        list(
            ListQuery::new()
                .filter(FieldFilter::new("/age", FilterOp::Gte, 41))
                .filter(FieldFilter::new("/age", FilterOp::Lt, 85))
        )
        .await,
        ["p2", "p4"],
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/age", FilterOp::Ne, 85))).await,
        ["n1", "p1", "p2", "p4"],
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/text", FilterOp::Exists, Value::Null)))
            .await,
        ["n1"],
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/age", FilterOp::Eq, Value::Null))).await,
        ["n1"],
    );
    // LIKE wildcards in the needle are literal.
    assert!(
        list(ListQuery::new().filter(FieldFilter::new("/name", FilterOp::Contains, "%")))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn list_filters_booleans() {
    let db = db().await;
    db.create(NS, Namespace, "a", None, json!({"done": true}))
        .await
        .unwrap();
    db.create(NS, Namespace, "b", None, json!({"done": false}))
        .await
        .unwrap();
    let page = db
        .list(
            NS,
            &ListQuery::new().filter(FieldFilter::new("/done", FilterOp::Eq, true)),
        )
        .await
        .unwrap();
    assert_eq!(ids(&page.items, |e| &e.name), ["a"]);
}

// ----- search ----------------------------------------------------------------------

async fn db_with_notes() -> LocalDocManager {
    let db = db().await;
    db.put_schema("note", json!({"type": "object"}))
        .await
        .unwrap();
    for (id, title, body, pinned) in [
        ("n1", "Groceries", "milk, eggs and bread", false),
        (
            "n2",
            "Recipe",
            "bread dough: flour, water, salt, yeast",
            true,
        ),
        ("n3", "Travel", "Train to Zürich, then the café", false),
        ("n4", "Ideas", "a bread-themed app? Bread bread bread", true),
    ] {
        db.create(
            NS, Namespace, id,
            Some("note"),
            json!({"title": title, "body": body, "pinned": pinned, "meta": {"tags": [title.to_lowercase()]}}),
        )
        .await
        .unwrap();
    }
    db
}

#[tokio::test]
async fn search_finds_text_anywhere_in_the_document() {
    let db = db_with_notes().await;
    let page = db.search(NS, "bread", &ListQuery::new()).await.unwrap();
    assert_eq!(page.total, 3);
    // Ranked: the note that is mostly about bread comes first.
    assert_eq!(page.items[0].document.name, "n4");
    assert!(page.items[0].snippet.contains("[bread]") || page.items[0].snippet.contains("[Bread]"));

    // Nested arrays are indexed too.
    let page = db.search(NS, "travel", &ListQuery::new()).await.unwrap();
    assert_eq!(ids(&page.items, |h| &h.document.name), ["n3"]);
}

#[tokio::test]
async fn search_handles_prefixes_diacritics_and_punctuation() {
    let db = db_with_notes().await;
    let hits = |page: Page<SearchHit>| ids(&page.items, |h| &h.document.name);
    // Last word is a prefix (search as you type).
    assert_eq!(
        hits(db.search(NS, "yea", &ListQuery::new()).await.unwrap()),
        ["n2"]
    );
    // All words must match.
    assert_eq!(
        hits(
            db.search(NS, "bread flour", &ListQuery::new())
                .await
                .unwrap()
        ),
        ["n2"]
    );
    // Diacritics are folded.
    assert_eq!(
        hits(db.search(NS, "zurich", &ListQuery::new()).await.unwrap()),
        ["n3"]
    );
    assert_eq!(
        hits(db.search(NS, "CAFE", &ListQuery::new()).await.unwrap()),
        ["n3"]
    );
    // FTS syntax characters are taken literally rather than failing.
    assert!(db
        .search(NS, "\"AND (OR* -", &ListQuery::new())
        .await
        .is_ok());
    assert!(matches!(
        db.search(NS, "   ", &ListQuery::new()).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn search_combines_with_filters_sorting_and_paging() {
    let db = db_with_notes().await;
    let q = ListQuery::new()
        .schema("note")
        .filter(FieldFilter::new("/pinned", FilterOp::Eq, true));
    let page = db.search(NS, "bread", &q).await.unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(ids(&page.items, |h| &h.document.name), ["n4", "n2"]);

    let q = ListQuery::new()
        .sort(Sort::asc(SortKey::Field("/title".into())))
        .page(1, 1);
    let page = db.search(NS, "bread", &q).await.unwrap();
    assert_eq!(page.total, 3);
    // Groceries, Ideas, Recipe -> second is Ideas.
    assert_eq!(ids(&page.items, |h| &h.document.name), ["n4"]);
}

#[tokio::test]
async fn search_index_follows_updates_and_deletes() {
    let db = db_with_notes().await;
    db.set_field(NS, Namespace, "n1", "/body", json!("apples and pears"))
        .await
        .unwrap();
    let page = db.search(NS, "bread", &ListQuery::new()).await.unwrap();
    assert_eq!(page.total, 2);
    let page = db.search(NS, "pears", &ListQuery::new()).await.unwrap();
    assert_eq!(ids(&page.items, |h| &h.document.name), ["n1"]);

    db.delete(NS, Namespace, "n1").await.unwrap();
    assert_eq!(
        db.search(NS, "pears", &ListQuery::new())
            .await
            .unwrap()
            .total,
        0
    );

    db.merge_upsert(NS, Namespace, "n9", None, json!({"title": "pears again"}))
        .await
        .unwrap();
    assert_eq!(
        db.search(NS, "pears", &ListQuery::new())
            .await
            .unwrap()
            .total,
        1
    );
}

// ----- persistence and concurrency ---------------------------------------------------

#[tokio::test]
async fn data_persists_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("app.db");
    {
        let db = LocalDocManager::open(&path).await.unwrap();
        db.put_schema("person", person_schema()).await.unwrap();
        db.create(NS, Namespace, "p", Some("person"), json!({"name": "Ada"}))
            .await
            .unwrap();
    }
    let db = LocalDocManager::open(&path).await.unwrap();
    assert_eq!(
        db.get_field(NS, Namespace, "p", "/name").await.unwrap(),
        Some(json!("Ada"))
    );
    assert!(matches!(
        db.set_field(NS, Namespace, "p", "/age", json!(-5)).await,
        Err(Error::Validation(_))
    ));
    assert_eq!(
        db.search(NS, "ada", &ListQuery::new()).await.unwrap().total,
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_field_updates_are_not_lost() {
    let db = std::sync::Arc::new(db().await);
    db.create(NS, Namespace, "c", None, json!({}))
        .await
        .unwrap();
    let tasks: Vec<_> = (0..50)
        .map(|i| {
            let db = db.clone();
            tokio::spawn(async move {
                db.set_field(NS, Namespace, "c", &format!("/k{i}"), json!(i))
                    .await
                    .unwrap();
                db.merge_upsert(NS, Namespace, "c", None, json!({ format!("m{i}"): i }))
                    .await
                    .unwrap();
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let contents = db.get_contents(NS, Namespace, "c").await.unwrap().unwrap();
    assert_eq!(contents.as_object().unwrap().len(), 100);
}

// ----- names and namespaces ------------------------------------------------------------

/// `namespace/name` of each document on a page.
fn keys(page: &Page<Document>) -> Vec<String> {
    page.items
        .iter()
        .map(|d| format!("{}/{}", d.namespace, d.name))
        .collect()
}

fn hit_keys(page: &Page<SearchHit>) -> Vec<String> {
    page.items
        .iter()
        .map(|h| format!("{}/{}", h.document.namespace, h.document.name))
        .collect()
}

/// Documents called `shared` and one named after the namespace, in two
/// ordinary namespaces and the global one.
async fn db_with_namespaces() -> LocalDocManager {
    let db = db().await;
    let places = [
        ("home", "home", Namespace),
        ("work", "work", Namespace),
        ("global", "home", Global),
    ];
    for (i, (label, ns, scope)) in places.into_iter().enumerate() {
        for name in ["shared", &format!("only-{label}")] {
            db.create(
                ns,
                scope,
                name,
                None,
                json!({"text": format!("note from {label}"), "n": i}),
            )
            .await
            .unwrap();
        }
    }
    db
}

#[tokio::test]
async fn the_same_name_in_two_namespaces_is_two_documents() {
    let db = db_with_namespaces().await;
    let d = db.get("home", Namespace, "shared").await.unwrap().unwrap();
    assert_eq!((d.namespace.as_str(), d.name.as_str()), ("home", "shared"));

    db.set_field("home", Namespace, "shared", "/n", json!(10))
        .await
        .unwrap();
    db.merge_upsert("home", Namespace, "shared", None, json!({"extra": true}))
        .await
        .unwrap();
    assert!(db.delete("work", Namespace, "shared").await.unwrap());

    assert_eq!(
        db.get_contents("home", Namespace, "shared").await.unwrap(),
        Some(json!({"text": "note from home", "n": 10, "extra": true}))
    );
    assert_eq!(
        db.get_contents("home", Global, "shared").await.unwrap(),
        Some(json!({"text": "note from global", "n": 2}))
    );
    assert!(!db.exists("work", Namespace, "shared").await.unwrap());
}

#[tokio::test]
async fn list_covers_the_namespace_and_global_by_default() {
    let db = db_with_namespaces().await;
    let all = ListQuery::new();
    let page = db.list("home", &all).await.unwrap();
    assert_eq!(page.total, 4);
    assert_eq!(
        keys(&page),
        [
            "global/only-global",
            "home/only-home",
            "global/shared",
            "home/shared"
        ]
    );
    // An unknown namespace still sees the global documents.
    assert_eq!(
        keys(&db.list("empty", &all).await.unwrap()),
        ["global/only-global", "global/shared"]
    );
}

#[tokio::test]
async fn search_covers_the_namespace_and_global_by_default() {
    let db = db_with_namespaces().await;
    let by_key = ListQuery::new()
        .sort(Sort::asc(SortKey::Namespace))
        .sort(Sort::asc(SortKey::Name));
    let page = db.search("work", "note", &by_key).await.unwrap();
    assert_eq!(page.total, 4);
    assert_eq!(
        hit_keys(&page),
        [
            "global/only-global",
            "global/shared",
            "work/only-work",
            "work/shared"
        ]
    );
    // Text that exists only in another namespace is not found.
    assert_eq!(db.search("work", "home", &by_key).await.unwrap().total, 0);
}

#[tokio::test]
async fn list_and_search_can_cover_one_scope() {
    let db = db_with_namespaces().await;
    for (scope, expected) in [
        (ListScope::Namespace, ["work/only-work", "work/shared"]),
        (ListScope::Global, ["global/only-global", "global/shared"]),
    ] {
        let q = ListQuery::new().scope(scope).sort(Sort::asc(SortKey::Name));
        let page = db.list("work", &q).await.unwrap();
        assert_eq!(
            (page.total, keys(&page)),
            (2, expected.map(String::from).to_vec())
        );
        let page = db.search("work", "note", &q).await.unwrap();
        assert_eq!(
            (page.total, hit_keys(&page)),
            (2, expected.map(String::from).to_vec())
        );
    }
}

#[tokio::test]
async fn every_operation_can_act_on_the_global_scope() {
    let db = db().await;
    db.put_schema("any", json!({"type": "object"}))
        .await
        .unwrap();
    // A document of the same name in the caller's namespace stays as it is.
    let own = db
        .create("home", Namespace, "d", None, json!({"own": true}))
        .await
        .unwrap();

    let d = db
        .create("home", Global, "d", Some("any"), json!({"a": 1}))
        .await
        .unwrap();
    assert_eq!(d.namespace, GLOBAL_NAMESPACE);
    let generated = db.create_in("home", Global, None, json!({})).await.unwrap();
    assert_eq!(generated.namespace, GLOBAL_NAMESPACE);

    // Every caller reaches the same global document.
    assert_eq!(db.get("work", Global, "d").await.unwrap(), Some(d));
    db.set_contents("work", Global, "d", json!({"b": 1}))
        .await
        .unwrap();
    db.set_field("work", Global, "d", "/c", json!(2))
        .await
        .unwrap();
    db.merge_upsert("work", Global, "d", None, json!({"e": 3}))
        .await
        .unwrap();
    db.remove_field("work", Global, "d", "/b").await.unwrap();
    assert_eq!(
        db.get_contents("home", Global, "d").await.unwrap(),
        Some(json!({"c": 2, "e": 3}))
    );
    assert_eq!(
        db.get_field("home", Global, "d", "/c").await.unwrap(),
        Some(json!(2))
    );
    db.verify("home", Global, "d").await.unwrap();
    assert!(db.exists("home", Global, "d").await.unwrap());
    assert!(db.delete("home", Global, "d").await.unwrap());
    assert!(!db.exists("home", Global, "d").await.unwrap());

    assert_eq!(db.get("home", Namespace, "d").await.unwrap(), Some(own));
}

#[test]
fn scopes_have_defaults_and_plain_names_in_json() {
    let q: ListQuery = serde_json::from_value(json!({})).unwrap();
    assert_eq!(q.scope, ListScope::Both);
    let q: ListQuery = serde_json::from_value(json!({"scope": "namespace"})).unwrap();
    assert_eq!(q.scope, ListScope::Namespace);
    assert_eq!(
        serde_json::from_value::<Scope>(json!("global")).unwrap(),
        Global
    );
    assert_eq!(Scope::default(), Namespace);
}

#[tokio::test]
async fn filters_and_paging_stay_inside_the_namespace() {
    let db = db_with_namespaces().await;
    // n is 0 in home, 1 in work and 2 in global.
    let q = ListQuery::new().filter(FieldFilter::new("/n", FilterOp::Gte, 1));
    assert_eq!(
        keys(&db.list("home", &q).await.unwrap()),
        ["global/only-global", "global/shared"]
    );
    let q = ListQuery::new()
        .filter(FieldFilter::new("/n", FilterOp::Ne, 2))
        .sort(Sort::desc(SortKey::Field("/n".into())));
    assert_eq!(
        hit_keys(&db.search("work", "note", &q).await.unwrap()),
        ["work/only-work", "work/shared"]
    );
    let page = db.list("home", &ListQuery::new().page(3, 5)).await.unwrap();
    assert_eq!(page.total, 4);
    assert_eq!(keys(&page), ["home/shared"]);
}

#[tokio::test]
async fn get_does_not_fall_back_to_global() {
    let db = db_with_namespaces().await;
    assert_eq!(
        db.get("home", Namespace, "only-global").await.unwrap(),
        None
    );
    assert!(!db.exists("home", Namespace, "only-global").await.unwrap());
    assert!(!db.delete("home", Namespace, "only-global").await.unwrap());
    assert!(matches!(
        db.set_contents("home", Namespace, "only-global", json!({}))
            .await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn namespaces_are_matched_exactly() {
    let db = db().await;
    // `_` is a wildcard in LIKE, and case matters.
    for ns in ["a_b", "axb", "A_B", "a_b_c", "Global"] {
        db.create(ns, Namespace, "d", None, json!({"text": "hello"}))
            .await
            .unwrap();
    }
    let q = ListQuery::new();
    assert_eq!(keys(&db.list("a_b", &q).await.unwrap()), ["a_b/d"]);
    assert_eq!(
        hit_keys(&db.search("a_b", "hello", &q).await.unwrap()),
        ["a_b/d"]
    );
}

#[tokio::test]
async fn invalid_names_are_rejected_everywhere() {
    let db = db().await;
    let q = ListQuery::new();
    for bad in ["", "a b", "a::b", "a.b", "a/b", "é", "a%", GLOBAL_NAMESPACE] {
        for (ns, scope, name) in [
            (bad, Namespace, "ok"),
            (bad, Global, "ok"),
            ("ok", Namespace, bad),
            ("ok", Global, bad),
        ] {
            if name == GLOBAL_NAMESPACE {
                continue; // reserved as a namespace, fine as a name
            }
            macro_rules! rejected {
                ($call:expr) => {
                    assert!(
                        matches!($call.await, Err(Error::InvalidName(_))),
                        "{ns:?} {scope:?} {name:?}: {}",
                        stringify!($call)
                    )
                };
            }
            rejected!(db.create(ns, scope, name, None, json!({})));
            rejected!(db.get(ns, scope, name));
            rejected!(db.get_contents(ns, scope, name));
            rejected!(db.set_contents(ns, scope, name, json!({})));
            rejected!(db.get_field(ns, scope, name, "/a"));
            rejected!(db.set_field(ns, scope, name, "/a", json!(1)));
            rejected!(db.remove_field(ns, scope, name, "/a"));
            rejected!(db.merge_upsert(ns, scope, name, None, json!({})));
            rejected!(db.exists(ns, scope, name));
            rejected!(db.delete(ns, scope, name));
            rejected!(db.verify(ns, scope, name));
        }
        assert!(matches!(
            db.create_in(bad, Namespace, None, json!({})).await,
            Err(Error::InvalidName(_))
        ));
        assert!(matches!(db.list(bad, &q).await, Err(Error::InvalidName(_))));
        assert!(matches!(
            db.search(bad, "x", &q).await,
            Err(Error::InvalidName(_))
        ));
    }
}
