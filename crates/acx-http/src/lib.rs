//! The plugin `http`: one action for each HTTP method, so that a plugin can be
//! allowed to read (`http/get`) without being allowed to write (`http/post`).
//!
//! Nothing is shared between callers: there is no cookie jar, and requests and
//! responses are not logged.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use acx_surface::plugins::parse_input;
use acx_surface::{AllowedHosts, Error, ExecContext, Plugin, PluginAction, PluginConfig, Result};
use async_trait::async_trait;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{Client, Method, Url};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

const MAX_REDIRECTS: usize = 10;

/// The actions, and whether each takes a body.
const METHODS: [(&str, Method, bool, &str); 6] = [
    ("get", Method::GET, false, "Fetch a URL"),
    (
        "head",
        Method::HEAD,
        false,
        "Fetch only the status and headers of a URL",
    ),
    ("post", Method::POST, true, "Send data to a URL with POST"),
    ("put", Method::PUT, true, "Send data to a URL with PUT"),
    (
        "patch",
        Method::PATCH,
        true,
        "Send data to a URL with PATCH",
    ),
    (
        "delete",
        Method::DELETE,
        true,
        "Send a DELETE request to a URL",
    ),
];

/// Makes HTTP requests for other plugins. A response with an error status is a
/// result like any other; getting none is an [`Error::Http`].
///
/// A plugin reaches only the hosts in its `allowed_hosts`, also when redirected.
/// The UI reaches any.
pub struct HttpPlugin {
    /// One for each list of hosts, since redirects are checked by the client.
    /// `None` is for the UI.
    clients: Mutex<BTreeMap<Option<AllowedHosts>, Client>>,
}

/// The config of each action, which `plugins.json` can set.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Covers the whole request, redirects and response body included.
    timeout_seconds: u64,
    /// Longer responses fail.
    max_response_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout_seconds: 30,
            max_response_bytes: 10 * 1024 * 1024,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    /// An `http` or `https` URL.
    url: String,
    /// Added to the URL's own query.
    #[serde(default)]
    query: BTreeMap<String, String>,
    /// Redirects to another host repeat these, except for `Authorization` and
    /// `Cookie`.
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequestWithBody {
    /// An `http` or `https` URL.
    url: String,
    /// Added to the URL's own query.
    #[serde(default)]
    query: BTreeMap<String, String>,
    /// Redirects to another host repeat these, except for `Authorization` and
    /// `Cookie`. `Content-Type` is set from the body unless given here.
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<Body>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Body {
    Json(Value),
    /// Fields of an HTML form, sent URL-encoded.
    Form(BTreeMap<String, String>),
    Text(String),
    /// Any bytes, as standard Base64.
    Base64(String),
}

#[derive(Serialize, JsonSchema)]
struct Response {
    status: u16,
    /// Where the response came from, after redirects.
    url: String,
    /// By lowercase name. A header can be sent more than once.
    headers: BTreeMap<String, Vec<String>>,
    body: ResponseBody,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ResponseBody {
    Text(String),
    /// A body that is not UTF-8, as standard Base64.
    Base64(String),
}

impl HttpPlugin {
    pub const NAME: &'static str = "http";

    pub fn new() -> Result<Self> {
        let ui = build_client(None)?;
        Ok(Self {
            clients: Mutex::new(BTreeMap::from([(None, ui)])),
        })
    }

    fn client(&self, hosts: Option<&AllowedHosts>) -> Result<Client> {
        let hosts = hosts.cloned();
        let mut clients = self.clients.lock().unwrap();
        if let Some(client) = clients.get(&hosts) {
            return Ok(client.clone());
        }
        let client = build_client(hosts.clone())?;
        clients.insert(hosts, client.clone());
        Ok(client)
    }

    async fn send(
        &self,
        ctx: &ExecContext,
        config: Config,
        method: Method,
        request: RequestWithBody,
    ) -> Result<Response> {
        let url = parse_url(&request.url, &request.query)?;
        let hosts = ctx.allowed_hosts();
        let http_error = |e| http_error(e, ctx.caller_name());
        check_host(hosts, &url).map_err(|e| e.by(ctx.caller_name()))?;
        let mut headers = parse_headers(&request.headers)?;
        let body = request.body.map(encode).transpose()?;
        let mut builder = self
            .client(hosts)?
            .request(method, url)
            .timeout(Duration::from_secs(config.timeout_seconds));
        if let Some((content_type, bytes)) = body {
            if let Some(content_type) = content_type {
                headers
                    .entry(CONTENT_TYPE)
                    .or_insert(HeaderValue::from_static(content_type));
            }
            builder = builder.body(bytes);
        }
        let mut response = builder.headers(headers).send().await.map_err(http_error)?;

        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(http_error)? {
            if bytes.len() + chunk.len() > config.max_response_bytes {
                return Err(Error::Http(format!(
                    "the response is longer than {} bytes",
                    config.max_response_bytes
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut headers = BTreeMap::<String, Vec<String>>::new();
        for (name, value) in response.headers() {
            headers
                .entry(name.as_str().to_owned())
                .or_default()
                .push(String::from_utf8_lossy(value.as_bytes()).into_owned());
        }
        Ok(Response {
            status: response.status().as_u16(),
            url: response.url().to_string(),
            headers,
            body: match String::from_utf8(bytes) {
                Ok(text) => ResponseBody::Text(text),
                Err(e) => ResponseBody::Base64(BASE64_STANDARD.encode(e.as_bytes())),
            },
        })
    }
}

fn build_client(hosts: Option<AllowedHosts>) -> Result<Client> {
    let redirects = Policy::custom(move |attempt: Attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        match check_host(hosts.as_ref(), attempt.url()) {
            Ok(()) => attempt.follow(),
            Err(e) => attempt.error(e),
        }
    });
    Client::builder()
        .user_agent(concat!("action-x/", env!("CARGO_PKG_VERSION")))
        .redirect(redirects)
        .build()
        .map_err(|e| Error::Http(e.to_string()))
}

/// A host that the caller's `allowed_hosts` do not include.
#[derive(Debug)]
struct HostRefused(String);

impl fmt::Display for HostRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`allowed_hosts` do not include {}", self.0)
    }
}

impl std::error::Error for HostRefused {}

impl HostRefused {
    fn by(&self, caller: &str) -> Error {
        Error::HostNotAllowed {
            caller: caller.to_owned(),
            host: self.0.clone(),
        }
    }
}

fn check_host(hosts: Option<&AllowedHosts>, url: &Url) -> Result<(), HostRefused> {
    let Some(hosts) = hosts else { return Ok(()) };
    // Both are there in any `http` or `https` URL.
    let host = url.host_str().unwrap_or_default();
    let port = url.port_or_known_default().unwrap_or_default();
    match hosts.allows(host, port) {
        true => Ok(()),
        // An entry without a port stands for these two.
        false if matches!(port, 80 | 443) => Err(HostRefused(host.to_owned())),
        false => Err(HostRefused(format!("{host}:{port}"))),
    }
}

fn parse_url(url: &str, query: &BTreeMap<String, String>) -> Result<Url> {
    let mut url = Url::parse(url).map_err(|e| Error::InvalidArgument(format!("bad URL: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::InvalidArgument(format!(
            "bad URL: `{}` is not http or https",
            url.scheme()
        )));
    }
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url)
}

/// Errors name the header but not its value, which may be a secret.
fn parse_headers(headers: &BTreeMap<String, String>) -> Result<HeaderMap> {
    headers
        .iter()
        .map(|(name, value)| {
            let parsed = name.parse::<HeaderName>().ok().zip(value.parse().ok());
            parsed.ok_or_else(|| Error::InvalidArgument(format!("bad header `{name}`")))
        })
        .collect()
}

/// The content type and bytes of a body.
fn encode(body: Body) -> Result<(Option<&'static str>, Vec<u8>)> {
    Ok(match body {
        Body::Json(value) => (Some("application/json"), serde_json::to_vec(&value)?),
        Body::Form(fields) => {
            let mut form = Url::parse("form:").expect("a valid URL");
            form.query_pairs_mut().extend_pairs(fields);
            let encoded = form.query().unwrap_or_default().to_owned();
            (
                Some("application/x-www-form-urlencoded"),
                encoded.into_bytes(),
            )
        }
        Body::Text(text) => (Some("text/plain; charset=utf-8"), text.into_bytes()),
        Body::Base64(text) => {
            let bytes = BASE64_STANDARD
                .decode(text)
                .map_err(|e| Error::InvalidArgument(format!("bad Base64 body: {e}")))?;
            (None, bytes)
        }
    })
}

/// Leaves out the URL, whose query may hold a secret.
fn http_error(error: reqwest::Error, caller: &str) -> Error {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        if let Some(refused) = cause.downcast_ref::<HostRefused>() {
            return refused.by(caller);
        }
        message.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    Error::Http(message)
}

#[async_trait]
impl Plugin for HttpPlugin {
    fn get_config(&self) -> PluginConfig {
        let config = serde_json::to_value(Config::default()).expect("plain values");
        let actions = METHODS.map(|(name, _, has_body, description)| {
            let action = match has_body {
                true => PluginAction::taking::<RequestWithBody>(name, description),
                false => PluginAction::taking::<Request>(name, description),
            };
            let action = match has_body || name == "delete" {
                true => action,
                false => action.read_only(),
            };
            action
                .returning::<Response>()
                .config(config.clone())
                .created_at(CREATED_AT)
        });
        PluginConfig {
            name: Self::NAME.into(),
            actions: actions.into(),
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let (_, method, has_body, _) = METHODS
            .into_iter()
            .find(|(name, ..)| *name == action)
            .ok_or_else(|| Error::NotFound(format!("action `{}/{action}`", Self::NAME)))?;
        let request = match has_body {
            true => parse_input(input)?,
            false => {
                let Request {
                    url,
                    query,
                    headers,
                } = parse_input(input)?;
                RequestWithBody {
                    url,
                    query,
                    headers,
                    body: None,
                }
            }
        };
        let config = parse_input(ctx.config().clone())?;
        Ok(serde_json::to_value(
            self.send(ctx, config, method, request)
                .await?,
        )?)
    }
}
