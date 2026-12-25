//! LocalActionManager: the action registry, its scopes and its search.

use app_core::{
    Action, ActionDef, ActionManager, ActionQuery, ActionSortKey, ActionSpec, Error, ListScope,
    LocalActionManager, MatchWords, Page, Scope, SortDirection, GLOBAL_NAMESPACE,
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
}

/// Actions in `gmail`, `reddit` and the global namespace.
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
            GLOBAL_NAMESPACE,
            "help",
            ActionSpec::new("Show what can be done, such as to send mail", no_input()),
        ),
        ActionDef::new(
            GLOBAL_NAMESPACE,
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

async fn listed(actions: &LocalActionManager, namespace: &str, query: &ActionQuery) -> Vec<String> {
    let page: Page<Action> = actions.list(namespace, query).await.unwrap();
    page.items.iter().map(key).collect()
}

async fn found(
    actions: &LocalActionManager,
    namespace: &str,
    text: &str,
    query: &ActionQuery,
) -> Vec<String> {
    let page = actions.search(namespace, text, query).await.unwrap();
    assert_eq!(page.total, page.items.len() as u64);
    page.items.iter().map(|hit| key(&hit.action)).collect()
}

#[tokio::test]
async fn startup_actions_are_registered() {
    let actions = registry().await;
    let action = actions
        .get("gmail", Scope::Namespace, "send_mail")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key(&action), "gmail/send_mail");
    assert_eq!(action.spec, send_mail());
    assert!(actions
        .get("gmail", Scope::Global, "help")
        .await
        .unwrap()
        .is_some());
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
    let own = ActionQuery::new().scope(ListScope::Namespace);
    assert!(listed(&actions, "notes", &own).await.is_empty());
    assert!(found(&actions, "notes", "new", &own).await.is_empty());

    actions.add(vec![new("a"), new("b")]).await.unwrap();
    assert_eq!(
        listed(&actions, "notes", &own).await,
        ["notes/a", "notes/b"]
    );
}

#[tokio::test]
async fn create_rejects_duplicates_within_a_namespace_only() {
    let actions = registry().await;
    let create =
        |namespace, scope| actions.create(namespace, scope, "send_mail", send_mail(), json!({}));
    assert!(matches!(
        create("gmail", Scope::Namespace).await,
        Err(Error::AlreadyExists(_))
    ));
    assert_eq!(
        key(&create("work", Scope::Namespace).await.unwrap()),
        "work/send_mail"
    );
    assert_eq!(
        key(&create("work", Scope::Global).await.unwrap()),
        "global/send_mail"
    );
}

#[tokio::test]
async fn invalid_specs_are_rejected_by_create_and_set() {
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
        let created = actions
            .create("gmail", Scope::Namespace, "x", spec.clone(), json!({}))
            .await;
        assert_eq!(created.unwrap_err().kind(), kind, "{spec:?}");
        let set = actions
            .set("gmail", Scope::Namespace, "send_mail", spec.clone())
            .await;
        assert_eq!(set.unwrap_err().kind(), kind, "{spec:?}");
    }
    let kept = actions
        .get("gmail", Scope::Namespace, "send_mail")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.spec, send_mail());
}

#[tokio::test]
async fn set_replaces_the_spec_and_keeps_the_config() {
    let actions = registry().await;
    let spec = ActionSpec::new("Compose a letter", no_input()).phrase("write to someone");
    let action = actions
        .set("gmail", Scope::Namespace, "send_mail", spec.clone())
        .await
        .unwrap();
    assert_eq!(action.spec, spec);
    let stored = actions
        .get("gmail", Scope::Namespace, "send_mail")
        .await
        .unwrap();
    assert_eq!(stored, Some(action));
    assert_eq!(
        actions
            .get_config("gmail", Scope::Namespace, "send_mail")
            .await
            .unwrap(),
        Some(json!({"account": "secret-key"}))
    );

    // The search index follows.
    let own = ActionQuery::new().scope(ListScope::Namespace);
    assert_eq!(
        found(&actions, "gmail", "letter", &own).await,
        ["gmail/send_mail"]
    );
    assert!(found(&actions, "gmail", "contact", &own).await.is_empty());

    assert!(matches!(
        actions.set("gmail", Scope::Namespace, "nope", spec).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn config_can_be_read_and_replaced() {
    let actions = registry().await;
    let ns = Scope::Namespace;
    assert_eq!(
        actions.get_config("gmail", ns, "read_mail").await.unwrap(),
        Some(json!({}))
    );
    assert_eq!(actions.get_config("gmail", ns, "nope").await.unwrap(), None);

    actions
        .set_config("gmail", ns, "read_mail", json!({"limit": 5}))
        .await
        .unwrap();
    assert_eq!(
        actions.get_config("gmail", ns, "read_mail").await.unwrap(),
        Some(json!({"limit": 5}))
    );
    assert!(matches!(
        actions
            .set_config("gmail", ns, "read_mail", json!([1]))
            .await,
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        actions.set_config("gmail", ns, "nope", json!({})).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn config_is_never_in_results() {
    let actions = registry().await;
    let query = ActionQuery::new();
    let get = actions
        .get("gmail", Scope::Namespace, "send_mail")
        .await
        .unwrap();
    let list = actions.list("gmail", &query).await.unwrap();
    let search = actions.search("gmail", "email", &query).await.unwrap();
    assert_eq!(search.total, 1);
    for json in [
        serde_json::to_string(&get).unwrap(),
        serde_json::to_string(&list).unwrap(),
        serde_json::to_string(&search).unwrap(),
    ] {
        assert!(json.contains("send_mail"));
        assert!(!json.contains("secret-key") && !json.contains("config"));
    }
    assert!(found(&actions, "gmail", "secret", &query).await.is_empty());
}

#[tokio::test]
async fn single_operations_stay_in_their_scope() {
    let actions = registry().await;
    // No fallback from the namespace to global, nor to other namespaces.
    for (namespace, scope, name) in [
        ("gmail", Scope::Namespace, "help"),
        ("gmail", Scope::Global, "send_mail"),
        ("gmail", Scope::Namespace, "send_message"),
        ("Gmail", Scope::Namespace, "send_mail"),
    ] {
        assert_eq!(actions.get(namespace, scope, name).await.unwrap(), None);
        assert_eq!(
            actions.get_config(namespace, scope, name).await.unwrap(),
            None
        );
        assert!(matches!(
            actions.set(namespace, scope, name, send_mail()).await,
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            actions.set_config(namespace, scope, name, json!({})).await,
            Err(Error::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn list_and_search_cover_the_scope_only() {
    let actions = registry().await;
    let cases = [
        (
            ListScope::Both,
            vec![
                "global/help",
                "gmail/read_mail",
                "gmail/send_mail",
                "global/set_timer",
            ],
            vec!["global/help", "gmail/send_mail"],
        ),
        (
            ListScope::Namespace,
            vec!["gmail/read_mail", "gmail/send_mail"],
            vec!["gmail/send_mail"],
        ),
        (
            ListScope::Global,
            vec!["global/help", "global/set_timer"],
            vec!["global/help"],
        ),
    ];
    for (scope, list, search) in cases {
        let query = ActionQuery::new().scope(scope);
        assert_eq!(listed(&actions, "gmail", &query).await, list);
        let mut hits = found(&actions, "gmail", "send", &query).await;
        hits.sort();
        assert_eq!(hits, search);
    }
    assert_eq!(ActionQuery::new().scope, ListScope::Both);
}

#[tokio::test]
async fn global_and_malformed_names_are_rejected_everywhere() {
    let actions = registry().await;
    let query = ActionQuery::new();
    let ns = Scope::Namespace;
    for (namespace, name) in [("global", "x"), ("a b", "x"), ("", "x"), ("ok", "a.b")] {
        let mut errors = vec![
            actions
                .create(namespace, ns, name, send_mail(), json!({}))
                .await
                .err(),
            actions.get(namespace, ns, name).await.err(),
            actions.set(namespace, ns, name, send_mail()).await.err(),
            actions.get_config(namespace, ns, name).await.err(),
            actions
                .set_config(namespace, ns, name, json!({}))
                .await
                .err(),
        ];
        if namespace != "ok" {
            errors.push(actions.list(namespace, &query).await.err());
            errors.push(actions.search(namespace, "x", &query).await.err());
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
        listed(&actions, "gmail", &by_namespace).await,
        [
            "gmail/read_mail",
            "gmail/send_mail",
            "global/help",
            "global/set_timer"
        ]
    );

    let page = actions
        .list("gmail", &ActionQuery::new().page(1, 2))
        .await
        .unwrap();
    assert_eq!(
        page.items.iter().map(key).collect::<Vec<_>>(),
        ["gmail/read_mail", "gmail/send_mail"]
    );
    assert_eq!(page.total, 4);
    assert!(page.has_more());

    for query in [
        ActionQuery::new().page(0, 0),
        ActionQuery::new().page(0, 1001),
        ActionQuery::new().sort(ActionSortKey::Rank, SortDirection::Asc),
    ] {
        assert!(matches!(
            actions.list("gmail", &query).await,
            Err(Error::InvalidArgument(_))
        ));
    }
}

#[tokio::test]
async fn a_spoken_sentence_finds_its_action() {
    let actions = registry().await;
    let said = "Please send an email to Bob, about lunch!";
    let all = ActionQuery::new();
    assert!(found(&actions, "gmail", said, &all).await.is_empty());

    let any = ActionQuery::new().match_words(MatchWords::Any);
    let hits = found(&actions, "gmail", said, &any).await;
    assert_eq!(hits[0], "gmail/send_mail");
    assert!(!hits.contains(&"reddit/send_message".to_owned()));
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
        found(&actions, "music", "resume", &query).await,
        ["music/b", "music/a"]
    );
    assert_eq!(
        found(&actions, "music", "vol", &query).await,
        ["music/volume_up"]
    );
    let any = query.clone().match_words(MatchWords::Any);
    assert!(found(&actions, "music", "vol", &any).await.is_empty());

    let page = actions
        .search("music", "resume", &query.clone().page(1, 1))
        .await
        .unwrap();
    assert_eq!((page.total, page.items.len()), (2, 1));
    assert_eq!(page.items[0].action.name, "a");
    assert!(matches!(
        actions.search("music", "  ", &query).await,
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
        "scope": "global",
        "match": "any",
        "sort": [{"key": "name", "direction": "desc"}]
    }))
    .unwrap();
    assert_eq!(
        query,
        ActionQuery::new()
            .scope(ListScope::Global)
            .match_words(MatchWords::Any)
            .sort(ActionSortKey::Name, SortDirection::Desc)
    );
    assert_eq!(
        serde_json::from_value::<ActionQuery>(json!({})).unwrap(),
        ActionQuery::new()
    );
}
