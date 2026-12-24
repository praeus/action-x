//! DBManager behaviour against a real libSQL database.

use app_core::{
    DBManager, Error, FieldFilter, FilterOp, ListQuery, LocalDBManager, Sort, SortKey,
};
use serde_json::{json, Value};

async fn db() -> LocalDBManager {
    LocalDBManager::open_in_memory().await.unwrap()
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

async fn db_with_people() -> LocalDBManager {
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
    db.put_schema("note", json!({"type": "object"})).await.unwrap();
    assert_eq!(db.get_schema("person").await.unwrap(), Some(person_schema()));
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
    match db.validate("person", &json!({"age": -1, "tags": [1]})).await {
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
    db.verify("p1").await.unwrap();
    // Tighten the schema: existing data no longer fits.
    let mut stricter = person_schema();
    stricter["properties"]["age"]["maximum"] = json!(50);
    db.put_schema("person", stricter).await.unwrap();
    db.verify("p1").await.unwrap();
    assert!(matches!(db.verify("p3").await, Err(Error::Validation(_))));
    assert!(matches!(db.verify("zzz").await, Err(Error::NotFound(_))));
}

// ----- create / get / set --------------------------------------------------

#[tokio::test]
async fn create_and_get() {
    let db = db().await;
    let e = db.create_in(None, None, json!({"title": "hello"})).await.unwrap();
    assert_eq!(e.name.as_str().len(), 36, "uuid id");
    assert_eq!(e.schema, None);
    assert!(e.created_at > 0 && e.created_at == e.updated_at);

    assert_eq!(db.get(e.name.as_str()).await.unwrap(), Some(e.clone()));
    assert_eq!(
        db.get_contents(e.name.as_str()).await.unwrap(),
        Some(json!({"title": "hello"}))
    );
    assert_eq!(db.get("missing").await.unwrap(), None);
    assert_eq!(db.get_contents("missing").await.unwrap(), None);
}

#[tokio::test]
async fn create_validates_against_schema() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();
    let err = db
        .create_in(None, Some("person"), json!({"age": 3}))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert!(matches!(
        db.create_in(None, Some("nope"), json!({})).await,
        Err(Error::SchemaNotFound(_))
    ));
    let e = db
        .create_in(None, Some("person"), json!({"name": "Ada"}))
        .await
        .unwrap();
    assert_eq!(e.schema.as_deref(), Some("person"));
}

#[tokio::test]
async fn create_with_id_rejects_duplicates() {
    let db = db().await;
    db.create("a", None, json!(1)).await.unwrap();
    assert!(matches!(
        db.create("a", None, json!(2)).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        db.create("", None, json!(2)).await,
        Err(Error::InvalidName(_))
    ));
}

#[tokio::test]
async fn set_contents_replaces_and_validates() {
    let db = db_with_people().await;
    let before = db.get("p1").await.unwrap().unwrap();
    let after = db
        .set_contents("p1", json!({"name": "Augusta Ada King"}))
        .await
        .unwrap();
    assert_eq!(after.contents, json!({"name": "Augusta Ada King"}));
    assert_eq!(after.created_at, before.created_at);
    assert!(after.updated_at >= before.updated_at);

    assert!(matches!(
        db.set_contents("p1", json!({"age": 1})).await,
        Err(Error::Validation(_))
    ));
    // The failed write left the stored document alone.
    assert_eq!(db.get("p1").await.unwrap().unwrap().contents, after.contents);
    assert!(matches!(
        db.set_contents("missing", json!({})).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn exists_and_delete() {
    let db = db_with_people().await;
    assert!(db.exists("p1").await.unwrap());
    assert!(!db.exists("nope").await.unwrap());
    assert!(db.delete("p1").await.unwrap());
    assert!(!db.delete("p1").await.unwrap());
    assert!(!db.exists("p1").await.unwrap());
}

// ----- fields ----------------------------------------------------------------

#[tokio::test]
async fn get_field() {
    let db = db_with_people().await;
    assert_eq!(
        db.get_field("p1", "/address/city").await.unwrap(),
        Some(json!("London"))
    );
    assert_eq!(
        db.get_field("p1", "address.city").await.unwrap(),
        Some(json!("London"))
    );
    assert_eq!(db.get_field("p1", "").await.unwrap().unwrap()["age"], json!(36));
    assert_eq!(db.get_field("p1", "/address/zip").await.unwrap(), None);
    assert!(matches!(
        db.get_field("nope", "/name").await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn set_field_creates_paths_and_validates() {
    let db = db_with_people().await;
    let e = db.set_field("p1", "/age", json!(37)).await.unwrap();
    assert_eq!(e.contents["age"], json!(37));

    let e = db.set_field("p1", "address.zip", json!("NW1")).await.unwrap();
    assert_eq!(e.contents["address"], json!({"city": "London", "zip": "NW1"}));

    db.set_field("p1", "/tags", json!(["math"])).await.unwrap();
    let e = db.set_field("p1", "/tags/-", json!("poetry")).await.unwrap();
    assert_eq!(e.contents["tags"], json!(["math", "poetry"]));

    // Schema violation: nothing is written.
    assert!(matches!(
        db.set_field("p1", "/age", json!("old")).await,
        Err(Error::Validation(_))
    ));
    assert_eq!(db.get_field("p1", "/age").await.unwrap(), Some(json!(37)));

    // Path through a scalar.
    assert!(matches!(
        db.set_field("p1", "/age/years", json!(1)).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        db.set_field("nope", "/a", json!(1)).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn remove_field() {
    let db = db_with_people().await;
    let e = db.remove_field("p1", "/address").await.unwrap();
    assert_eq!(e.contents, json!({"name": "Ada Lovelace", "age": 36}));
    // Removing a required field breaks the schema.
    assert!(matches!(
        db.remove_field("p1", "/name").await,
        Err(Error::Validation(_))
    ));
    // Absent field: unchanged.
    let same = db.remove_field("p1", "/nope").await.unwrap();
    assert_eq!(same.updated_at, e.updated_at);
}

// ----- merge upsert ------------------------------------------------------------

#[tokio::test]
async fn merge_upsert_creates_then_merges() {
    let db = db().await;
    db.put_schema("person", person_schema()).await.unwrap();

    let created = db
        .merge_upsert(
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
        .merge_upsert("x", None, json!({"address": null}))
        .await
        .unwrap();
    assert_eq!(merged.contents, json!({"name": "Ada L.", "age": 36}));

    // A merge that breaks the schema is refused.
    assert!(matches!(
        db.merge_upsert("x", None, json!({"name": null})).await,
        Err(Error::Validation(_))
    ));
    assert_eq!(db.get_field("x", "/name").await.unwrap(), Some(json!("Ada L.")));
}

// ----- list ----------------------------------------------------------------------

#[tokio::test]
async fn list_paginates_in_id_order_by_default() {
    let db = db_with_people().await;
    let page = db.list(&ListQuery::new().page(0, 2)).await.unwrap();
    assert_eq!(page.total, 5);
    assert_eq!(ids(&page.items, |e| e.name.as_str()), ["p1", "p2"]);
    assert!(page.has_more());

    let page = db.list(&ListQuery::new().page(4, 2)).await.unwrap();
    assert_eq!(ids(&page.items, |e| e.name.as_str()), ["p5"]);
    assert!(!page.has_more());

    assert!(matches!(
        db.list(&ListQuery::new().page(0, 0)).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn list_sorts_by_fields() {
    let db = db_with_people().await;
    let q = ListQuery::new()
        .sort(Sort::desc(SortKey::Field("/age".into())))
        .sort(Sort::asc(SortKey::Field("name".into())));
    let page = db.list(&q).await.unwrap();
    // Two 85-year-olds, ordered by name.
    assert_eq!(ids(&page.items, |e| e.name.as_str()), ["p5", "p3", "p4", "p2", "p1"]);

    let q = ListQuery::new().sort(Sort::asc(SortKey::Field("/address/city".into())));
    let page = db.list(&q).await.unwrap();
    assert_eq!(ids(&page.items, |e| e.name.as_str()), ["p5", "p1", "p2", "p3", "p4"]);

    assert!(matches!(
        db.list(&ListQuery::new().sort(Sort::asc(SortKey::Rank))).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn list_filters_by_field() {
    let db = db_with_people().await;
    db.create("n1", None, json!({"text": "not a person"}))
        .await
        .unwrap();

    let list = |q: ListQuery| {
        let db = &db;
        async move { ids(&db.list(&q).await.unwrap().items, |e| e.name.as_str()) }
    };

    assert_eq!(list(ListQuery::new().schema("person")).await.len(), 5);
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("/name", FilterOp::Contains, "an")))
            .await,
        ["p2"], // "Alan Turing"; matching is case-insensitive but needs the substring
    );
    assert_eq!(
        list(ListQuery::new().filter(FieldFilter::new("name", FilterOp::Contains, "RA")))
            .await,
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
        list(ListQuery::new().filter(FieldFilter::new("/age", FilterOp::Eq, Value::Null)))
            .await,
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
    db.create("a", None, json!({"done": true})).await.unwrap();
    db.create("b", None, json!({"done": false})).await.unwrap();
    let page = db
        .list(&ListQuery::new().filter(FieldFilter::new("/done", FilterOp::Eq, true)))
        .await
        .unwrap();
    assert_eq!(ids(&page.items, |e| e.name.as_str()), ["a"]);
}

// ----- search ----------------------------------------------------------------------

async fn db_with_notes() -> LocalDBManager {
    let db = db().await;
    db.put_schema("note", json!({"type": "object"})).await.unwrap();
    for (id, title, body, pinned) in [
        ("n1", "Groceries", "milk, eggs and bread", false),
        ("n2", "Recipe", "bread dough: flour, water, salt, yeast", true),
        ("n3", "Travel", "Train to Zürich, then the café", false),
        ("n4", "Ideas", "a bread-themed app? Bread bread bread", true),
    ] {
        db.create(
            id,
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
    let page = db.search("bread", &ListQuery::new()).await.unwrap();
    assert_eq!(page.total, 3);
    // Ranked: the note that is mostly about bread comes first.
    assert_eq!(page.items[0].entity.name, "n4");
    assert!(page.items[0].snippet.contains("[bread]") || page.items[0].snippet.contains("[Bread]"));

    // Nested arrays are indexed too.
    let page = db.search("travel", &ListQuery::new()).await.unwrap();
    assert_eq!(ids(&page.items, |h| h.entity.name.as_str()), ["n3"]);
}

#[tokio::test]
async fn search_handles_prefixes_diacritics_and_punctuation() {
    let db = db_with_notes().await;
    let hits = |page: app_core::Page<app_core::SearchHit>| ids(&page.items, |h| h.entity.name.as_str());
    // Last word is a prefix (search as you type).
    assert_eq!(hits(db.search("yea", &ListQuery::new()).await.unwrap()), ["n2"]);
    // All words must match.
    assert_eq!(
        hits(db.search("bread flour", &ListQuery::new()).await.unwrap()),
        ["n2"]
    );
    // Diacritics are folded.
    assert_eq!(hits(db.search("zurich", &ListQuery::new()).await.unwrap()), ["n3"]);
    assert_eq!(hits(db.search("CAFE", &ListQuery::new()).await.unwrap()), ["n3"]);
    // FTS syntax characters are taken literally rather than failing.
    assert!(db.search("\"AND (OR* -", &ListQuery::new()).await.is_ok());
    assert!(matches!(
        db.search("   ", &ListQuery::new()).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn search_combines_with_filters_sorting_and_paging() {
    let db = db_with_notes().await;
    let q = ListQuery::new()
        .schema("note")
        .filter(FieldFilter::new("/pinned", FilterOp::Eq, true));
    let page = db.search("bread", &q).await.unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(ids(&page.items, |h| h.entity.name.as_str()), ["n4", "n2"]);

    let q = ListQuery::new()
        .sort(Sort::asc(SortKey::Field("/title".into())))
        .page(1, 1);
    let page = db.search("bread", &q).await.unwrap();
    assert_eq!(page.total, 3);
    // Groceries, Ideas, Recipe -> second is Ideas.
    assert_eq!(ids(&page.items, |h| h.entity.name.as_str()), ["n4"]);
}

#[tokio::test]
async fn search_index_follows_updates_and_deletes() {
    let db = db_with_notes().await;
    db.set_field("n1", "/body", json!("apples and pears"))
        .await
        .unwrap();
    let page = db.search("bread", &ListQuery::new()).await.unwrap();
    assert_eq!(page.total, 2);
    let page = db.search("pears", &ListQuery::new()).await.unwrap();
    assert_eq!(ids(&page.items, |h| h.entity.name.as_str()), ["n1"]);

    db.delete("n1").await.unwrap();
    assert_eq!(db.search("pears", &ListQuery::new()).await.unwrap().total, 0);

    db.merge_upsert("n9", None, json!({"title": "pears again"}))
        .await
        .unwrap();
    assert_eq!(db.search("pears", &ListQuery::new()).await.unwrap().total, 1);
}

// ----- persistence and concurrency ---------------------------------------------------

#[tokio::test]
async fn data_persists_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("app.db");
    {
        let db = LocalDBManager::open(&path).await.unwrap();
        db.put_schema("person", person_schema()).await.unwrap();
        db.create("p", Some("person"), json!({"name": "Ada"}))
            .await
            .unwrap();
    }
    let db = LocalDBManager::open(&path).await.unwrap();
    assert_eq!(db.get_field("p", "/name").await.unwrap(), Some(json!("Ada")));
    assert!(matches!(
        db.set_field("p", "/age", json!(-5)).await,
        Err(Error::Validation(_))
    ));
    assert_eq!(db.search("ada", &ListQuery::new()).await.unwrap().total, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_field_updates_are_not_lost() {
    let db = std::sync::Arc::new(db().await);
    db.create("c", None, json!({})).await.unwrap();
    let tasks: Vec<_> = (0..50)
        .map(|i| {
            let db = db.clone();
            tokio::spawn(async move {
                db.set_field("c", &format!("/k{i}"), json!(i)).await.unwrap();
                db.merge_upsert("c", None, json!({ format!("m{i}"): i }))
                    .await
                    .unwrap();
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let contents = db.get_contents("c").await.unwrap().unwrap();
    assert_eq!(contents.as_object().unwrap().len(), 100);
}

// ----- names and namespaces ------------------------------------------------------------

#[tokio::test]
async fn entities_are_addressed_by_namespaced_name() {
    let db = db().await;
    let e = db
        .create("acme::people::ada", None, json!({"name": "Ada"}))
        .await
        .unwrap();
    assert_eq!(e.name, "acme::people::ada");
    assert_eq!(e.name.name(), "ada");
    assert_eq!(e.name.namespace(), Some("acme::people"));

    // The same short name in another namespace is a different entity.
    db.create("acme::robots::ada", None, json!({"name": "Ada bot"}))
        .await
        .unwrap();
    db.create("ada", None, json!({"name": "root Ada"})).await.unwrap();

    assert_eq!(
        db.get_field("acme::people::ada", "/name").await.unwrap(),
        Some(json!("Ada"))
    );
    db.set_field("acme::robots::ada", "/name", json!("Ada 2"))
        .await
        .unwrap();
    assert_eq!(
        db.get_contents("acme::robots::ada").await.unwrap(),
        Some(json!({"name": "Ada 2"}))
    );
    assert_eq!(
        db.get_field("ada", "/name").await.unwrap(),
        Some(json!("root Ada"))
    );
    assert!(!db.exists("acme::ada").await.unwrap());
    assert!(db.delete("acme::people::ada").await.unwrap());
    assert!(db.exists("acme::robots::ada").await.unwrap());
}

#[tokio::test]
async fn malformed_names_are_rejected_everywhere() {
    let db = db().await;
    for bad in ["", "a::", "::a", "a:::b", "a b", "a:b"] {
        assert!(
            matches!(db.create(bad, None, json!({})).await, Err(Error::InvalidName(_))),
            "create {bad:?}"
        );
        assert!(matches!(db.get(bad).await, Err(Error::InvalidName(_))), "get {bad:?}");
        assert!(
            matches!(db.set_contents(bad, json!({})).await, Err(Error::InvalidName(_))),
            "set {bad:?}"
        );
        assert!(
            matches!(
                db.merge_upsert(bad, None, json!({})).await,
                Err(Error::InvalidName(_))
            ),
            "upsert {bad:?}"
        );
        assert!(matches!(db.exists(bad).await, Err(Error::InvalidName(_))));
    }
    assert!(matches!(
        db.create_in(Some("a::"), None, json!({})).await,
        Err(Error::InvalidName(_))
    ));
}

#[tokio::test]
async fn create_in_generates_names_inside_the_namespace() {
    let db = db().await;
    let e = db.create_in(Some("inbox"), None, json!({})).await.unwrap();
    assert_eq!(e.name.namespace(), Some("inbox"));
    assert_eq!(e.name.name().len(), 36);
    let root = db.create_in(None, None, json!({})).await.unwrap();
    assert_eq!(root.name.namespace(), None);
}

#[tokio::test]
async fn list_and_search_by_namespace() {
    let db = db().await;
    for name in [
        "top",
        "acme::a",
        "acme::b",
        "acme::people::ada",
        "acme::people::alan",
        "acme::people::staff::grace",
        "acmeco::x", // shares a prefix with `acme` but is not inside it
    ] {
        db.create(name, None, json!({"text": format!("note {name}")}))
            .await
            .unwrap();
    }
    let names = |page: app_core::Page<app_core::Entity>| ids(&page.items, |e| e.name.as_str());

    assert_eq!(
        names(db.list(&ListQuery::new().namespace("acme")).await.unwrap()),
        ["acme::a", "acme::b"]
    );
    assert_eq!(
        names(db.list(&ListQuery::new().within("acme::people")).await.unwrap()),
        ["acme::people::ada", "acme::people::alan", "acme::people::staff::grace"]
    );
    assert_eq!(
        db.list(&ListQuery::new().within("acme")).await.unwrap().total,
        5
    );
    assert_eq!(
        names(db.list(&ListQuery::new().namespace("")).await.unwrap()),
        ["top"]
    );
    assert_eq!(db.list(&ListQuery::new().within("")).await.unwrap().total, 7);
    assert!(matches!(
        db.list(&ListQuery::new().namespace("acme::")).await,
        Err(Error::InvalidName(_))
    ));

    let hits = db
        .search("note", &ListQuery::new().within("acme::people"))
        .await
        .unwrap();
    assert_eq!(hits.total, 3);

    let sorted = db
        .list(&ListQuery::new().within("acme").sort(Sort::desc(SortKey::Name)))
        .await
        .unwrap();
    assert_eq!(sorted.items[0].name, "acme::people::staff::grace");
}
