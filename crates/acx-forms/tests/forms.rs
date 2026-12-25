use std::sync::Arc;

use acx_core::Result;
use acx_forms::{Form, FormHost, FormsPlugin, UnavailableForms};
use acx_testing::Harness;
use async_trait::async_trait;
use serde_json::{json, Map, Value};

/// Answers with who asked, or closes a form titled "close".
struct Fake;

#[async_trait]
impl FormHost for Fake {
    async fn show(&self, plugin: &str, form: Form) -> Result<Option<Map<String, Value>>> {
        let mut values = form.values;
        values.insert("asked_by".into(), json!(plugin));
        Ok((form.title != "close").then_some(values))
    }
}

#[tokio::test]
async fn returns_the_values_or_null() {
    let forms = Harness::new(FormsPlugin::new(Arc::new(Fake))).await;
    let mut form = json!({"title": "Send", "schema": {"type": "object"}, "values": {"to": "Bob"}});
    let values = forms.run("gmail", "show", form.clone()).await.unwrap();
    assert_eq!(values, json!({"to": "Bob", "asked_by": "gmail"}));
    form["title"] = json!("close");
    assert_eq!(forms.run("gmail", "show", form).await.unwrap(), Value::Null);
}

#[tokio::test]
async fn is_unavailable_without_a_ui() {
    let forms = Harness::new(FormsPlugin::new(Arc::new(UnavailableForms))).await;
    let form = json!({"title": "Send", "schema": {}});
    let error = forms.ui("show", form).await.unwrap_err();
    assert_eq!(error.kind(), "unavailable");
}
