use acx_core::{
    AllowedActions, AllowedHosts, AssistantSettings, Error, PluginManager, PluginSettings,
};
use acx_http::HttpPlugin;
use acx_testing::Harness;
use serde_json::{json, Value};
use wiremock::matchers::{body_json, body_string, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn start() -> (MockServer, Harness) {
    let http = Harness::new(HttpPlugin::new().unwrap()).await;
    (MockServer::start().await, http)
}

fn settings(config: Value) -> PluginSettings {
    serde_json::from_value(json!({ "config": config })).unwrap()
}

#[tokio::test]
async fn sends_queries_and_headers_and_returns_the_response() {
    let (server, http) = start().await;
    let response = ResponseTemplate::new(404)
        .append_header("X-Many", "1")
        .append_header("X-Many", "2")
        .set_body_string("héllo");
    Mock::given(method("GET"))
        .and(path("/a"))
        .and(query_param("x", "1"))
        .and(query_param("q", "a b&c"))
        .and(header("x-key", "k"))
        .respond_with(response)
        .expect(1)
        .mount(&server)
        .await;
    let input = json!({
        "url": format!("{}/a?x=1", server.uri()),
        "query": {"q": "a b&c"},
        "headers": {"X-Key": "k"}
    });
    let response = http.ui("get", input).await.unwrap();
    assert_eq!(response["status"], 404);
    assert_eq!(response["headers"]["x-many"], json!(["1", "2"]));
    assert_eq!(response["body"], json!({"text": "héllo"}));
}

#[tokio::test]
async fn sends_each_kind_of_body_with_each_method() {
    let (server, http) = start().await;
    let kinds = [
        ("json", json!({"a": [1, null]}), "application/json"),
        (
            "form",
            json!({"a b": "c&d"}),
            "application/x-www-form-urlencoded",
        ),
        ("text", json!("hi"), "text/plain; charset=utf-8"),
    ];
    for (kind, body, content_type) in kinds {
        for name in ["post", "put", "patch", "delete"] {
            let mock = Mock::given(method(name.to_uppercase()))
                .and(path(format!("/{kind}")))
                .and(header("content-type", content_type));
            let mock = match kind {
                "json" => mock.and(body_json(&body)),
                "form" => mock.and(body_string("a+b=c%26d")),
                _ => mock.and(body_string("hi")),
            };
            mock.respond_with(ResponseTemplate::new(201))
                .expect(1)
                .mount(&server)
                .await;
            let input = json!({"url": format!("{}/{kind}", server.uri()), "body": {kind: body}});
            assert_eq!(
                http.ui(name, input).await.unwrap()["status"],
                201,
                "{name} {kind}"
            );
        }
    }
}

#[tokio::test]
async fn bytes_go_both_ways_as_base64() {
    let (server, http) = start().await;
    Mock::given(method("POST"))
        .and(header("content-type", "image/png"))
        .respond_with(|request: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_bytes(request.body.clone())
        })
        .mount(&server)
        .await;
    let input = json!({
        "url": server.uri(),
        "headers": {"Content-Type": "image/png"},
        "body": {"base64": "/wAB"}
    });
    let response = http.ui("post", input).await.unwrap();
    assert_eq!(response["body"], json!({"base64": "/wAB"}));
}

#[tokio::test]
async fn cookies_are_not_kept_for_the_next_caller() {
    let (server, http) = start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).append_header("Set-Cookie", "session=gmail"))
        .mount(&server)
        .await;
    // With the same hosts they share a client.
    let host = server.address().to_string();
    for caller in ["one", "two"] {
        http.add_caller(caller, &[&host]).await;
        http.run(caller, "get", json!({"url": server.uri()}))
            .await
            .unwrap();
    }
    for request in server.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("cookie"));
    }
}

#[tokio::test]
async fn refuses_bad_requests() {
    let (_, http) = start().await;
    for (action, input) in [
        ("get", json!({"url": "nonsense"})),
        ("get", json!({"url": "file:///etc/passwd"})),
        (
            "get",
            json!({"url": "http://localhost", "headers": {"a b": "c"}}),
        ),
        (
            "get",
            json!({"url": "http://localhost", "headers": {"a": "se\ncret"}}),
        ),
        (
            "post",
            json!({"url": "http://localhost", "body": {"base64": "%"}}),
        ),
    ] {
        let error = http.ui(action, input.clone()).await.unwrap_err();
        assert_eq!(error.kind(), "invalid_argument", "{input}: {error}");
        assert!(!error.to_string().contains("cret"), "{error}");
    }
    let body = json!({"url": "http://localhost", "body": {"text": "x"}});
    assert_eq!(http.ui("get", body).await.unwrap_err().kind(), "validation");
}

#[tokio::test]
async fn limits_time_and_size() {
    let server = MockServer::start().await;
    let slow = ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(20));
    Mock::given(path("/slow"))
        .respond_with(slow)
        .mount(&server)
        .await;
    let long = ResponseTemplate::new(200).set_body_string("12345");
    Mock::given(path("/long"))
        .respond_with(long)
        .mount(&server)
        .await;

    let limits = settings(json!({"timeout_seconds": 1, "max_response_bytes": 4}));
    let http = Harness::with_settings(HttpPlugin::new().unwrap(), limits).await;
    for path in ["slow", "long"] {
        let url = format!("{}/{path}?key=secret", server.uri());
        let error = http.ui("get", json!({ "url": url })).await.unwrap_err();
        assert_eq!(error.kind(), "http", "{error}");
        assert!(!error.to_string().contains("secret"), "{error}");
    }
    let exact = settings(json!({"max_response_bytes": 5}));
    let http = Harness::with_settings(HttpPlugin::new().unwrap(), exact).await;
    let url = format!("{}/long", server.uri());
    http.ui("get", json!({ "url": url })).await.unwrap();
}

#[tokio::test]
async fn plugins_reach_only_their_allowed_hosts() {
    let (server, http) = start().await;
    let other = MockServer::start().await;
    let to = |url: String| ResponseTemplate::new(302).append_header("Location", url);
    for (from, response) in [
        ("/ok", ResponseTemplate::new(200)),
        ("/here", to("/ok".into())),
        ("/away", to(format!("{}/ok", other.uri()))),
        ("/loop", to("/loop".into())),
    ] {
        let mock = Mock::given(path(from)).respond_with(response);
        mock.mount(&server).await;
    }
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1) // Only the UI gets there.
        .mount(&other)
        .await;

    let host = server.address().to_string();
    http.add_caller("limited", &[&host]).await;
    let get = |caller: &'static str, url: String| {
        let http = &http;
        async move { http.run(caller, "get", json!({ "url": url })).await }
    };
    for path in ["ok", "here"] {
        let url = format!("{}/{path}", server.uri());
        assert_eq!(get("limited", url.clone()).await.unwrap()["status"], 200);
        // Allowed to run the action, but no hosts.
        assert_eq!(get("gmail", url).await.unwrap_err().kind(), "host_not_allowed");
    }
    for url in [
        format!("{}/away", server.uri()),
        format!("{}/ok", other.uri()),
    ] {
        let error = get("limited", url).await.unwrap_err();
        let Error::HostNotAllowed { caller, host } = &error else {
            panic!("{error}");
        };
        assert_eq!((caller.as_str(), host), ("limited", &other.address().to_string()));
    }
    let error = get("limited", format!("{}/loop", server.uri()))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("too many redirects"), "{error}");

    let away = json!({"url": format!("{}/away", server.uri())});
    assert_eq!(http.ui("get", away).await.unwrap()["status"], 200);
}

#[tokio::test]
async fn the_assistant_has_its_own_hosts() {
    let http = Harness::new(HttpPlugin::new().unwrap()).await;
    let get = json!({"url": "https://www.example.com/x"});
    let error = http.assistant("get", get).await.unwrap_err();
    let value = serde_json::to_value(&error).unwrap();
    let details = json!({"caller": "assistant", "host": "www.example.com"});
    assert_eq!((&value["kind"], &value["details"]), (&json!("host_not_allowed"), &details));
    let message = "not allowed: the assistant may not open `www.example.com`";
    assert_eq!(value["message"], message);

    let (server, http) = start().await;
    Mock::given(path("/ok")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    let settings = AssistantSettings {
        allowed_actions: AllowedActions::parse(["http/get"]).unwrap(),
        allowed_hosts: AllowedHosts::parse([server.address().to_string()]).unwrap(),
    };
    http.plugins.set_assistant(settings).await.unwrap();
    let get = json!({"url": format!("{}/ok", server.uri())});
    let response = http.plugins.exec_as_assistant("http", "get", get, false).await.unwrap();
    assert_eq!(response["status"], 200);
}
