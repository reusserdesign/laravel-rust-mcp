//! Testing servers, tools, resources, and prompts without a transport. Enable the `testing`
//! feature in dev-dependencies:
//!
//! ```toml
//! [dev-dependencies]
//! laravel-mcp-server = { version = "0.2", features = ["testing"] }
//! ```
//!
//! ```ignore
//! #[laravel::test]
//! async fn the_weather_tool_reports_the_weather() {
//!     mcp::weather()
//!         .test()
//!         .tool(CurrentWeatherTool, json!({ "location": "New York City" }))
//!         .await
//!         .assert_ok()
//!         .assert_see("New York City");
//! }
//! ```
//!
//! Calls go through the server as a client's would, so a tool must be registered on the server,
//! and its `should_register` applies.

use std::any::Any;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::dispatch::Call;
use crate::protocol::{LATEST_PROTOCOL_VERSION, meta};
use crate::{Prompt, Server, Tool};

impl Server {
    /// Start a test call, to act as a user or declare client capabilities first.
    pub fn test(&self) -> PendingTest {
        PendingTest {
            server: self.clone(),
            actor: None,
            capabilities: json!({}),
        }
    }
}

/// A test call being set up.
#[must_use]
pub struct PendingTest {
    server: Server,
    actor: Option<Arc<dyn Any + Send + Sync>>,
    capabilities: Value,
}

impl PendingTest {
    /// Call as `user`, whom `Request::user` returns.
    pub fn acting_as<U: Authenticatable>(mut self, user: &U) -> Self {
        self.actor = Some(Arc::new(user.clone()));
        self
    }

    /// Declare client capabilities, such as `json!({ "elicitation": {} })`. The test client
    /// declares none by default.
    pub fn with_client_capabilities(mut self, capabilities: Value) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Call a tool registered on the server.
    pub async fn tool(self, tool: impl Tool, arguments: Value) -> TestResponse {
        self.tool_named(&tool.name(), arguments).await
    }

    /// Call a tool by name.
    pub async fn tool_named(self, name: &str, arguments: Value) -> TestResponse {
        let definition = self.definition("tools/list", "tools", "name", name).await;
        self.request("tools/call", json!({ "name": name, "arguments": arguments }))
            .await
            .describing(definition)
    }

    /// Get a prompt registered on the server.
    pub async fn prompt(self, prompt: impl Prompt, arguments: Value) -> TestResponse {
        let name = prompt.name();
        let definition = self.definition("prompts/list", "prompts", "name", &name).await;
        self.request("prompts/get", json!({ "name": name, "arguments": arguments }))
            .await
            .describing(definition)
    }

    /// Read a resource by URI.
    pub async fn resource(self, uri: &str) -> TestResponse {
        let mut definition = self.definition("resources/list", "resources", "uri", uri).await;
        if definition.is_none() {
            definition = self.templated_definition(uri).await;
        }
        self.request("resources/read", json!({ "uri": uri }))
            .await
            .describing(definition)
    }

    /// Every tool the server offers this caller, following pagination.
    pub async fn tools(self) -> TestList {
        TestList::new(self.list("tools/list", "tools").await, "name")
    }

    /// Every prompt the server offers this caller, following pagination.
    pub async fn prompts(self) -> TestList {
        TestList::new(self.list("prompts/list", "prompts").await, "name")
    }

    /// Every resource the server offers this caller, following pagination.
    pub async fn resources(self) -> TestList {
        TestList::new(self.list("resources/list", "resources").await, "uri")
    }

    /// Send any request, such as `completion/complete`.
    pub async fn request(&self, method: &str, params: Value) -> TestResponse {
        let mut params = match params {
            Value::Object(params) => params,
            _ => Map::new(),
        };
        let mut request_meta = params
            .remove("_meta")
            .and_then(|meta| meta.as_object().cloned())
            .unwrap_or_default();
        request_meta.insert(meta::PROTOCOL_VERSION.into(), LATEST_PROTOCOL_VERSION.into());
        request_meta.insert(meta::CLIENT_CAPABILITIES.into(), self.capabilities.clone());
        request_meta.insert(
            meta::CLIENT_INFO.into(),
            json!({ "name": "laravel-mcp-tests", "version": "1.0.0" }),
        );
        request_meta.entry("progressToken").or_insert_with(|| "test".into());
        params.insert("_meta".into(), Value::Object(request_meta));

        let (sender, mut receiver) = mpsc::unbounded_channel();
        let call = Call {
            http: None,
            actor: self.actor.clone(),
            notifier: Some(sender),
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let response = self.server.handle_value(message, call).await.unwrap_or(Value::Null);

        let mut notifications = Vec::new();
        while let Ok(notification) = receiver.try_recv() {
            notifications.push(notification);
        }

        TestResponse {
            response,
            notifications,
            definition: None,
        }
    }

    async fn list(&self, method: &str, key: &str) -> Vec<Value> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self.request(method, params).await;
            let result = page.result();
            items.extend(result.get(key).and_then(Value::as_array).cloned().unwrap_or_default());
            match result.get("nextCursor").and_then(Value::as_str) {
                Some(next) => cursor = Some(next.to_owned()),
                None => return items,
            }
        }
    }

    async fn definition(&self, method: &str, key: &str, field: &str, value: &str) -> Option<Value> {
        self.list(method, key)
            .await
            .into_iter()
            .find(|item| item.get(field).and_then(Value::as_str) == Some(value))
    }

    async fn templated_definition(&self, uri: &str) -> Option<Value> {
        self.list("resources/templates/list", "resourceTemplates")
            .await
            .into_iter()
            .find(|item| {
                item.get("uriTemplate")
                    .and_then(Value::as_str)
                    .is_some_and(|template| crate::UriTemplate::new(template).matches(uri).is_some())
            })
    }
}

/// The response to a test call, with the notifications it sent.
#[derive(Debug, Clone)]
pub struct TestResponse {
    response: Value,
    notifications: Vec<Value>,
    definition: Option<Value>,
}

impl TestResponse {
    fn describing(mut self, definition: Option<Value>) -> Self {
        self.definition = definition;
        self
    }

    /// The whole JSON-RPC response.
    pub fn json(&self) -> &Value {
        &self.response
    }

    /// The result, or `null` for an error response.
    pub fn result(&self) -> &Value {
        self.response.get("result").unwrap_or(&Value::Null)
    }

    /// The JSON-RPC error, if the response is one.
    pub fn error(&self) -> Option<&Value> {
        self.response.get("error")
    }

    /// The notifications the call sent, such as progress.
    pub fn notifications(&self) -> &[Value] {
        &self.notifications
    }

    pub fn structured_content(&self) -> Option<&Value> {
        self.result().get("structuredContent")
    }

    /// Every piece of text: tool content, prompt messages, resource contents, embedded resources,
    /// and error messages.
    pub fn text(&self) -> String {
        let result = self.result();
        let mut texts: Vec<String> = Vec::new();

        let blocks = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(result.get("contents").and_then(Value::as_array).into_iter().flatten())
            .chain(
                result
                    .get("messages")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|message| message.get("content")),
            );
        for block in blocks {
            let text = block.get("text").or_else(|| block.pointer("/resource/text"));
            if let Some(text) = text.and_then(Value::as_str) {
                texts.push(text.to_owned());
            }
        }
        if let Some(message) = self
            .error()
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
        {
            texts.push(message.to_owned());
        }

        texts.join("\n")
    }

    fn has_errors(&self) -> bool {
        self.error().is_some() || self.result().get("isError").and_then(Value::as_bool) == Some(true)
    }

    /// Assert that the call succeeded: no JSON-RPC error, and no tool error.
    #[track_caller]
    pub fn assert_ok(&self) -> &Self {
        assert!(
            !self.has_errors(),
            "expected the MCP call to succeed, but it failed: {}",
            self.text()
        );
        self
    }

    /// The same as [`assert_ok`](Self::assert_ok).
    #[track_caller]
    pub fn assert_has_no_errors(&self) -> &Self {
        self.assert_ok()
    }

    /// Assert that the call failed, with errors containing each of the messages given.
    #[track_caller]
    pub fn assert_has_errors(&self, messages: &[&str]) -> &Self {
        assert!(
            self.has_errors(),
            "expected the MCP call to fail, but it succeeded: {}",
            self.text()
        );
        let text = self.text();
        for message in messages {
            assert!(
                text.contains(message),
                "expected the MCP errors to contain {message:?}, but they were: {text}"
            );
        }
        self
    }

    /// Assert that the response's text contains `text`.
    #[track_caller]
    pub fn assert_see(&self, text: &str) -> &Self {
        let seen = self.searchable();
        assert!(
            seen.contains(text),
            "expected the MCP response to contain {text:?}, but it was: {seen}"
        );
        self
    }

    /// Assert that the response's text doesn't contain `text`.
    #[track_caller]
    pub fn assert_dont_see(&self, text: &str) -> &Self {
        let seen = self.searchable();
        assert!(
            !seen.contains(text),
            "expected the MCP response not to contain {text:?}, but it was: {seen}"
        );
        self
    }

    fn searchable(&self) -> String {
        let mut seen = self.text();
        if let Some(structured) = self.structured_content() {
            seen.push('\n');
            seen.push_str(&structured.to_string());
        }
        seen
    }

    /// Assert that the response is a JSON-RPC error with `code`.
    #[track_caller]
    pub fn assert_error_code(&self, code: i64) -> &Self {
        let actual = self.error().and_then(|error| error.get("code")).and_then(Value::as_i64);
        assert_eq!(
            actual,
            Some(code),
            "expected a JSON-RPC error with code {code}, got: {}",
            self.response
        );
        self
    }

    /// Assert that the structured content equals `expected` exactly.
    #[track_caller]
    pub fn assert_exact_structured_content(&self, expected: Value) -> &Self {
        assert_eq!(
            self.structured_content(),
            Some(&expected),
            "the structured content differs"
        );
        self
    }

    /// Assert that the structured content contains `expected`: every key it names, with the same
    /// values, allowing others.
    #[track_caller]
    pub fn assert_structured_content(&self, expected: Value) -> &Self {
        let actual = self.structured_content().cloned().unwrap_or(Value::Null);
        assert!(
            contains(&actual, &expected),
            "expected the structured content {actual} to contain {expected}"
        );
        self
    }

    /// Assert the value at a "dot" path of the structured content, such as `data.0.location`.
    #[track_caller]
    pub fn assert_structured_content_path(&self, path: &str, expected: impl Into<Value>) -> &Self {
        let expected = expected.into();
        let actual = self.structured_content().and_then(|content| at_path(content, path));
        assert_eq!(actual, Some(&expected), "the structured content at `{path}` differs");
        self
    }

    /// Assert that a "dot" path of the structured content doesn't exist.
    #[track_caller]
    pub fn assert_structured_content_missing_path(&self, path: &str) -> &Self {
        let actual = self.structured_content().and_then(|content| at_path(content, path));
        assert!(
            actual.is_none(),
            "expected no structured content at `{path}`, found {actual:?}"
        );
        self
    }

    /// Assert how many items the structured content holds, or the array at a path holds.
    #[track_caller]
    pub fn assert_structured_content_count(&self, count: usize, path: Option<&str>) -> &Self {
        let content = self.structured_content();
        let value = match path {
            Some(path) => content.and_then(|content| at_path(content, path)),
            None => content,
        };
        let actual = match value {
            Some(Value::Array(items)) => items.len(),
            Some(Value::Object(object)) => object.len(),
            _ => 0,
        };
        assert_eq!(actual, count, "the structured content count differs");
        self
    }

    /// Assert that the call sent a notification, with params containing `params` if given.
    #[track_caller]
    pub fn assert_sent_notification(&self, method: &str, params: Option<Value>) -> &Self {
        let sent = self.notifications.iter().any(|notification| {
            notification.get("method").and_then(Value::as_str) == Some(method)
                && params
                    .as_ref()
                    .is_none_or(|params| contains(notification.get("params").unwrap_or(&Value::Null), params))
        });
        assert!(
            sent,
            "expected a `{method}` notification, got: {:?}",
            self.notifications
        );
        self
    }

    /// Assert how many notifications the call sent.
    #[track_caller]
    pub fn assert_notification_count(&self, count: usize) -> &Self {
        assert_eq!(
            self.notifications.len(),
            count,
            "the notification count differs: {:?}",
            self.notifications
        );
        self
    }

    /// Assert that the call reported progress.
    #[track_caller]
    pub fn assert_sent_progress(&self, progress: f64, total: Option<f64>, message: Option<&str>) -> &Self {
        let mut params = json!({ "progress": progress });
        if let Some(total) = total {
            params["total"] = json!(total);
        }
        if let Some(message) = message {
            params["message"] = json!(message);
        }
        self.assert_sent_notification("notifications/progress", Some(params))
    }

    /// Assert the name the tool, prompt, or resource is advertised under.
    #[track_caller]
    pub fn assert_name(&self, name: &str) -> &Self {
        self.assert_definition("name", name)
    }

    /// Assert the title the tool, prompt, or resource is advertised with.
    #[track_caller]
    pub fn assert_title(&self, title: &str) -> &Self {
        self.assert_definition("title", title)
    }

    /// Assert the description the tool, prompt, or resource is advertised with.
    #[track_caller]
    pub fn assert_description(&self, description: &str) -> &Self {
        self.assert_definition("description", description)
    }

    #[track_caller]
    fn assert_definition(&self, field: &str, expected: &str) -> &Self {
        let definition = self
            .definition
            .as_ref()
            .expect("the server doesn't offer this primitive to this caller");
        assert_eq!(
            definition.get(field).and_then(Value::as_str),
            Some(expected),
            "the {field} differs"
        );
        self
    }
}

/// A listing of the tools, prompts, or resources a server offers.
#[derive(Debug, Clone)]
pub struct TestList {
    items: Vec<Value>,
    key: &'static str,
}

impl TestList {
    fn new(items: Vec<Value>, key: &'static str) -> Self {
        Self { items, key }
    }

    /// The definitions, as clients see them.
    pub fn items(&self) -> &[Value] {
        &self.items
    }

    /// The names, or URIs for resources, in order.
    pub fn names(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|item| item.get(self.key).and_then(Value::as_str))
            .collect()
    }

    /// The definition named `name`.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.items
            .iter()
            .find(|item| item.get(self.key).and_then(Value::as_str) == Some(name))
    }

    #[track_caller]
    pub fn assert_registered(&self, name: &str) -> &Self {
        assert!(
            self.get(name).is_some(),
            "expected `{name}` to be offered, got: {:?}",
            self.names()
        );
        self
    }

    #[track_caller]
    pub fn assert_not_registered(&self, name: &str) -> &Self {
        assert!(self.get(name).is_none(), "expected `{name}` not to be offered");
        self
    }

    #[track_caller]
    pub fn assert_count(&self, count: usize) -> &Self {
        assert_eq!(
            self.items.len(),
            count,
            "the listing's count differs: {:?}",
            self.names()
        );
        self
    }
}

/// Whether `actual` contains `expected`: equal scalars, objects with every expected key, and
/// arrays with each expected item somewhere.
fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, value)| actual.get(key).is_some_and(|actual| contains(actual, value))),
        (Value::Array(actual), Value::Array(expected)) => expected
            .iter()
            .all(|value| actual.iter().any(|actual| contains(actual, value))),
        (Value::Number(actual), Value::Number(expected)) => actual.as_f64() == expected.as_f64(),
        _ => actual == expected,
    }
}

fn at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |value, segment| match value {
        Value::Object(object) => object.get(segment),
        Value::Array(items) => items.get(segment.parse::<usize>().ok()?),
        _ => None,
    })
}
