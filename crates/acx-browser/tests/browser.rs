use std::sync::{Arc, Mutex};

use acx_browser::{BrowserHost, BrowserPlugin, Page, UnavailableBrowser};
use acx_testing::Harness;
use app_core::Result;
use async_trait::async_trait;
use serde_json::{json, Value};

/// Notes what it is asked to do.
#[derive(Default)]
struct Fake(Mutex<Vec<String>>);

impl Fake {
    fn note(&self, text: String) -> Result<()> {
        self.0.lock().unwrap().push(text);
        Ok(())
    }
}

#[async_trait]
impl BrowserHost for Fake {
    async fn open(&self, plugin: &str, url: &str) -> Result<()> {
        self.note(format!("{plugin} open {url}"))
    }

    async fn read(&self, plugin: &str) -> Result<Page> {
        Ok(Page {
            url: "https://example.com/".into(),
            title: plugin.into(),
            text: String::new(),
        })
    }

    async fn click(&self, plugin: &str, selector: &str) -> Result<()> {
        self.note(format!("{plugin} click {selector}"))
    }

    async fn fill(&self, plugin: &str, selector: &str, text: &str) -> Result<()> {
        self.note(format!("{plugin} fill {selector} {text}"))
    }

    async fn close(&self, plugin: &str) -> Result<()> {
        self.note(format!("{plugin} close"))
    }
}

fn calls() -> [(&'static str, Value); 5] {
    [
        ("open", json!({"url": "https://example.com"})),
        ("click", json!({"selector": "#a"})),
        ("fill", json!({"selector": "#b", "text": "hi"})),
        ("read", json!({})),
        ("close", json!({})),
    ]
}

#[tokio::test]
async fn acts_on_the_callers_window() {
    let host = Arc::<Fake>::default();
    let browser = Harness::new(BrowserPlugin::new(host.clone())).await;
    for (action, input) in calls() {
        let output = browser.run("gmail", action, input).await.unwrap();
        if action == "read" {
            assert_eq!(output["title"], "gmail");
        }
    }
    let expected = [
        "gmail open https://example.com",
        "gmail click #a",
        "gmail fill #b hi",
        "gmail close",
    ];
    assert_eq!(*host.0.lock().unwrap(), expected);
}

#[tokio::test]
async fn is_unavailable_without_a_ui() {
    let browser = Harness::new(BrowserPlugin::new(Arc::new(UnavailableBrowser))).await;
    for (action, input) in calls() {
        let error = browser.ui(action, input).await.unwrap_err();
        assert_eq!(error.kind(), "unavailable", "{action}");
    }
}
