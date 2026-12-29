//! LocalActionManager: the action registry, its filters and its search.

use acx_core::{
    Action, ActionDef, ActionManager, ActionQuery, ActionSortKey, ActionSpec, AllowedActions, Error,
    LocalActionManager, MatchWords, Page, SortDirection,
};
use serde_json::{json, Value};

fn no_input() -> Value {
    json!({"type": "object"})
}

fn send_mail() -> ActionSpec {
    ActionSpec::new(
        "Send an email to a contact",
        json!({
            "type": "object",
            "properties": {"to": {"type": "string"}, "body": {"type": "string"}},
            "required": ["to"]
        }),
    )
    .phrase("send an email")
    .phrase("email someone")
    .output(json!({"type": "string"}))
    .created_at(1_766_620_800_000)
}

/// Actions in `gmail`, `reddit` and `system`.
fn defs() -> Vec<ActionDef> {
    vec![
        ActionDef::new("gmail", "send_mail", send_mail()).config(json!({"account": "secret-key"})),
        ActionDef::new(
            "gmail",
            "read_mail",
            ActionSpec::new("Read the inbox", no_input()).phrase("check my mail"),
        ),
        ActionDef::new(
            "reddit",
            "send_message",
            ActionSpec::new("Message a user on Reddit", no_input()).phrase("send a message"),
        ),
        ActionDef::new(
            "system",
            "help",
            ActionSpec::new("Show what can be done, such as to send mail", no_input()),
        ),
        ActionDef::new(
            "system",
            "set_timer",
            ActionSpec::new("Start a countdown", no_input()).phrase("remind me later"),
        ),
    ]
}

async fn registry() -> LocalActionManager {
    LocalActionManager::open(defs()).await.unwrap()
}

fn key(action: &Action) -> String {
    format!("{}/{}", action.namespace, action.name)
}

async fn listed(actions: &LocalActionManager, query: &ActionQuery) -> Vec<String> {
    let page: Page<Action> = actions.list(query).await.unwrap();
    page.items.iter().map(key).collect()
}

async fn found(actions: &LocalActionManager, text: &str, query: &ActionQuery) -> Vec<String> {
    let page = actions.search(text, query).await.unwrap();
    assert_eq!(page.total, page.items.len() as u64);
    page.items.iter().map(|hit| key(&hit.action)).collect()
}

#[tokio::test]
async fn startup_actions_are_registered() {
    let actions = registry().await;
    let action = actions.get("gmail", "send_mail").await.unwrap().unwrap();
    assert_eq!(key(&action), "gmail/send_mail");
    assert_eq!(action.spec, send_mail());
}

#[tokio::test]
async fn bad_startup_actions_are_named_in_the_error() {
    let mut twice = defs();
    twice.push(twice[0].clone());
    match LocalActionManager::open(twice).await.err() {
        Some(Error::AlreadyExists(m)) => {
            assert_eq!(m, "action `send_mail` in namespace `gmail`")
        }
        other => panic!("{other:?}"),
    }

    let bad = ActionSpec::new("x", json!({"type": "nonsense"}));
    match LocalActionManager::open(vec![ActionDef::new("gmail", "bad", bad)])
        .await
        .err()
    {
        Some(Error::InvalidSchema(m)) => {
            assert!(m.starts_with("the input schema of action `bad` in namespace `gmail`"))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn add_is_all_or_nothing() {
    let actions = registry().await;
    let new = |name| ActionDef::new("notes", name, ActionSpec::new("New", no_input()));
    let taken = ActionDef::new("gmail", "send_mail", send_mail());
    assert!(matches!(
        actions.add(vec![new("a"), taken]).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        actions.add(vec![new("a"), new("b c")]).await,
        Err(Error::InvalidName(_))
    ));
    let notes = ActionQuery::new().namespace("notes");
    assert!(listed(&actions, &notes).await.is_empty());
    assert!(found(&actions, "new", &notes).await.is_empty());

    actions.add(vec![new("a"), new("b")]).await.unwrap();
    assert_eq!(listed(&actions, &notes).await, ["notes/a", "notes/b"]);
}

#[tokio::test]
async fn the_same_name_can_be_used_in_several_namespaces() {
    let actions = registry().await;
    let def = |namespace| ActionDef::new(namespace, "send_mail", send_mail());
    assert!(matches!(
        actions.add(vec![def("gmail")]).await,
        Err(Error::AlreadyExists(_))
    ));
    actions.add(vec![def("work")]).await.unwrap();
    let work = ActionQuery::new().namespace("work");
    assert_eq!(found(&actions, "email", &work).await, ["work/send_mail"]);
}

#[tokio::test]
async fn invalid_specs_and_configs_are_rejected() {
    let actions = registry().await;
    let specs = [
        (ActionSpec::new(" ", no_input()), "invalid_argument"),
        (
            ActionSpec::new("x", no_input()).phrase(""),
            "invalid_argument",
        ),
        (
            ActionSpec::new("x", json!({"type": "string"})),
            "invalid_schema",
        ),
        (ActionSpec::new("x", json!({})), "invalid_schema"),
        (ActionSpec::new("x", json!(true)), "invalid_schema"),
        (
            ActionSpec::new("x", no_input()).output(json!({"type": 5})),
            "invalid_schema",
        ),
        // Schemas must be self-contained.
        (
            ActionSpec::new("x", no_input()).output(json!({"$ref": "person"})),
            "invalid_schema",
        ),
    ];
    for (spec, kind) in specs {
        let error = actions
            .add(vec![ActionDef::new("gmail", "x", spec.clone())])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{spec:?}");
    }
    let def = ActionDef::new("gmail", "x", send_mail()).config(json!([1]));
    assert!(matches!(
        actions.add(vec![def]).await,
        Err(Error::InvalidArgument(_))
    ));
    assert_eq!(actions.get("gmail", "x").await.unwrap(), None);
}

#[tokio::test]
async fn config_is_returned_by_get_config() {
    let actions = registry().await;
    assert_eq!(
        actions.get_config("gmail", "send_mail").await.unwrap(),
        Some(json!({"account": "secret-key"}))
    );
    assert_eq!(
        actions.get_config("gmail", "read_mail").await.unwrap(),
        Some(json!({}))
    );
    assert_eq!(actions.get_config("gmail", "nope").await.unwrap(), None);
}

#[tokio::test]
async fn config_is_never_in_results() {
    let actions = registry().await;
    let query = ActionQuery::new();
    let get = actions.get("gmail", "send_mail").await.unwrap();
    let list = actions.list(&query).await.unwrap();
    let search = actions.search("email", &query).await.unwrap();
    assert_eq!(search.total, 1);
    for json in [
        serde_json::to_string(&get).unwrap(),
        serde_json::to_string(&list).unwrap(),
        serde_json::to_string(&search).unwrap(),
    ] {
        assert!(json.contains("send_mail"));
        assert!(!json.contains("secret-key") && !json.contains("config"));
    }
    assert!(found(&actions, "secret", &query).await.is_empty());
}

#[tokio::test]
async fn list_and_search_cover_all_namespaces_unless_filtered() {
    let actions = registry().await;
    let all = ActionQuery::new();
    assert_eq!(
        listed(&actions, &all).await,
        [
            "system/help",
            "gmail/read_mail",
            "gmail/send_mail",
            "reddit/send_message",
            "system/set_timer"
        ]
    );
    let mut hits = found(&actions, "send", &all).await;
    hits.sort();
    assert_eq!(
        hits,
        ["gmail/send_mail", "reddit/send_message", "system/help"]
    );

    let gmail = ActionQuery::new().namespace("gmail");
    assert_eq!(
        listed(&actions, &gmail).await,
        ["gmail/read_mail", "gmail/send_mail"]
    );
    assert_eq!(found(&actions, "send", &gmail).await, ["gmail/send_mail"]);
    // Namespaces are case-sensitive.
    let other = ActionQuery::new().namespace("Gmail");
    assert!(listed(&actions, &other).await.is_empty());
}

#[tokio::test]
async fn global_and_malformed_names_are_rejected_everywhere() {
    let actions = registry().await;
    for (namespace, name) in [("global", "x"), ("a b", "x"), ("", "x"), ("ok", "a.b")] {
        let def = ActionDef::new(namespace, name, send_mail());
        let mut errors = vec![
            actions.add(vec![def]).await.err(),
            actions.get(namespace, name).await.err(),
            actions.get_config(namespace, name).await.err(),
        ];
        if namespace != "ok" {
            let query = ActionQuery::new().namespace(namespace);
            errors.push(actions.list(&query).await.err());
            errors.push(actions.search("x", &query).await.err());
        }
        for error in errors {
            assert!(
                matches!(error, Some(Error::InvalidName(_))),
                "{namespace:?} {name:?} {error:?}"
            );
        }
    }
}

#[tokio::test]
async fn list_sorts_and_paginates() {
    let actions = registry().await;
    let by_namespace = ActionQuery::new().sort(ActionSortKey::Namespace, SortDirection::Desc);
    assert_eq!(
        listed(&actions, &by_namespace).await,
        [
            "system/help",
            "system/set_timer",
            "reddit/send_message",
            "gmail/read_mail",
            "gmail/send_mail"
        ]
    );

    let page = actions.list(&ActionQuery::new().page(1, 2)).await.unwrap();
    assert_eq!(
        page.items.iter().map(key).collect::<Vec<_>>(),
        ["gmail/read_mail", "gmail/send_mail"]
    );
    assert_eq!(page.total, 5);
    assert!(page.has_more());

    for query in [
        ActionQuery::new().page(0, 0),
        ActionQuery::new().page(0, 1001),
        ActionQuery::new().sort(ActionSortKey::Rank, SortDirection::Asc),
    ] {
        assert!(matches!(
            actions.list(&query).await,
            Err(Error::InvalidArgument(_))
        ));
    }
}

#[tokio::test]
async fn list_and_search_sort_by_creation_time() {
    let def = |name, created_at: Option<i64>| {
        let mut spec = ActionSpec::new("Play a song", no_input());
        spec.created_at = created_at;
        ActionDef::new("music", name, spec)
    };
    let actions = LocalActionManager::open(vec![
        def("a", None),
        def("b", Some(2_000)),
        def("c", Some(1_000)),
        def("d", Some(2_000)),
    ])
    .await
    .unwrap();
    let b = actions.get("music", "b").await.unwrap().unwrap();
    assert_eq!(b.spec.created_at, Some(2_000));

    // Ties go by name, and undated actions come last either way.
    for (direction, expected) in [
        (
            SortDirection::Asc,
            ["music/c", "music/b", "music/d", "music/a"],
        ),
        (
            SortDirection::Desc,
            ["music/b", "music/d", "music/c", "music/a"],
        ),
    ] {
        let query = ActionQuery::new().sort(ActionSortKey::CreatedAt, direction);
        assert_eq!(listed(&actions, &query).await, expected);
        assert_eq!(found(&actions, "song", &query).await, expected);
    }
}

#[tokio::test]
async fn a_spoken_sentence_finds_its_action() {
    let actions = registry().await;
    let said = "Please send an email to Bob, about lunch!";
    let all = ActionQuery::new();
    assert!(found(&actions, said, &all).await.is_empty());

    let any = ActionQuery::new().match_words(MatchWords::Any);
    let hits = found(&actions, said, &any).await;
    assert_eq!(hits[0], "gmail/send_mail");
}

#[tokio::test]
async fn matching_any_word_also_matches_its_other_forms() {
    let spec = ActionSpec::new("Creating backups", no_input()).phrase("save my files");
    let actions = LocalActionManager::open(vec![ActionDef::new("disk", "backup", spec)])
        .await
        .unwrap();
    let all = ActionQuery::new();
    let any = all.clone().match_words(MatchWords::Any);
    assert_eq!(found(&actions, "saving a file", &any).await, ["disk/backup"]);
    assert!(found(&actions, "saving", &all).await.is_empty());
    // Typing a word finds it at every letter.
    assert_eq!(found(&actions, "creati", &all).await, ["disk/backup"]);
}

#[tokio::test]
async fn search_matches_names_and_prefixes_and_ranks_phrases_first() {
    let word = |name: &str, spec| ActionDef::new("music", name, spec);
    let actions = LocalActionManager::open(vec![
        word(
            "a",
            ActionSpec::new("Resume the track", no_input()).phrase("go on"),
        ),
        word(
            "b",
            ActionSpec::new("Go on", no_input()).phrase("resume the track"),
        ),
        word("c", ActionSpec::new("Louder", no_input())),
        word("volume_up", ActionSpec::new("Quieter", no_input())),
        word("e", ActionSpec::new("Skip", no_input())),
    ])
    .await
    .unwrap();
    let query = ActionQuery::new();
    assert_eq!(
        found(&actions, "resume", &query).await,
        ["music/b", "music/a"]
    );
    assert_eq!(found(&actions, "vol", &query).await, ["music/volume_up"]);
    let any = query.clone().match_words(MatchWords::Any);
    assert!(found(&actions, "vol", &any).await.is_empty());

    let page = actions
        .search("resume", &query.clone().page(1, 1))
        .await
        .unwrap();
    assert_eq!((page.total, page.items.len()), (2, 1));
    assert_eq!(page.items[0].action.name, "a");
    assert!(matches!(
        actions.search("  ", &query).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[test]
fn definitions_and_queries_have_plain_json() {
    let def: ActionDef = serde_json::from_value(json!({
        "namespace": "gmail",
        "name": "read_mail",
        "description": "Read the inbox",
        "input_schema": {"type": "object"}
    }))
    .unwrap();
    assert_eq!(
        def,
        ActionDef::new(
            "gmail",
            "read_mail",
            ActionSpec::new("Read the inbox", no_input())
        )
    );

    let query: ActionQuery = serde_json::from_value(json!({
        "namespace": "gmail",
        "match": "any",
        "sort": [{"key": "created_at", "direction": "desc"}]
    }))
    .unwrap();
    assert_eq!(
        query,
        ActionQuery::new()
            .namespace("gmail")
            .match_words(MatchWords::Any)
            .sort(ActionSortKey::CreatedAt, SortDirection::Desc)
    );
    assert_eq!(
        serde_json::from_value::<ActionQuery>(json!({})).unwrap(),
        ActionQuery::new()
    );
}

#[tokio::test]
async fn an_allow_list_limits_listing_and_search() {
    let actions = registry().await;
    let allow = |entries: &[&str]| ActionQuery::new().allowed(AllowedActions::parse(entries).unwrap());

    let some = allow(&["gmail/*", "system/help", "reddit/nope", "absent/*"]);
    assert_eq!(
        listed(&actions, &some).await,
        ["system/help", "gmail/read_mail", "gmail/send_mail"]
    );
    // Search text that also matches `reddit/send_message`.
    let any = some.clone().match_words(MatchWords::Any);
    let mut hits = found(&actions, "send", &any).await;
    hits.sort();
    assert_eq!(hits, ["gmail/send_mail", "system/help"]);

    // Totals count only what is allowed, on every page.
    let page = actions.list(&some.clone().page(2, 1)).await.unwrap();
    assert_eq!((page.total, key(&page.items[0]).as_str()), (3, "gmail/send_mail"));

    // Both filters apply, and an empty list allows nothing.
    assert_eq!(listed(&actions, &some.namespace("system")).await, ["system/help"]);
    assert!(listed(&actions, &allow(&[])).await.is_empty());
}

#[tokio::test]
async fn an_allow_list_can_be_long() {
    let actions = registry().await;
    let mut entries: Vec<String> = (0..50_000).map(|i| format!("p{i}/x")).collect();
    entries.push("gmail/send_mail".into());
    let query = ActionQuery::new().allowed(AllowedActions::parse(entries).unwrap());
    assert_eq!(listed(&actions, &query).await, ["gmail/send_mail"]);
}
