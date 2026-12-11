//! The JSON-RPC messages, protocol versions, and error codes the servers speak.

use serde_json::{Map, Value, json};

/// The protocol version this package implements in full: stateless, with the version and the
/// client's capabilities sent in every request's `_meta`.
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";

/// The stateless protocol versions a request may name in its `_meta`.
pub const MODERN_PROTOCOL_VERSIONS: [&str; 1] = [LATEST_PROTOCOL_VERSION];

/// The earlier protocol versions a client may agree on through `initialize`. Their clients are
/// served without sessions, which those versions allow.
pub const LEGACY_PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

/// The keys of `_meta` that the stateless protocol reserves.
pub(crate) mod meta {
    pub const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
    pub const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
    pub const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
    pub const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
    pub const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
}

/// The identifiers of the extensions this package serves, for
/// [`Request::client_supports_extension`](crate::Request::client_supports_extension) and
/// [`Server::extension`](crate::Server::extension).
pub mod extension {
    /// [MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview).
    pub const UI: &str = "io.modelcontextprotocol/ui";
    /// The [MCP Skills extension](https://skills.extensions.modelcontextprotocol.io/specification/beta/skills).
    pub const SKILLS: &str = "io.modelcontextprotocol/skills";
}

/// JSON-RPC and MCP error codes.
pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    pub const HEADER_MISMATCH: i64 = -32020;
    pub const MISSING_REQUIRED_CLIENT_CAPABILITY: i64 = -32021;
    pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
}

/// A JSON-RPC error a request ends with instead of a result.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(code::INVALID_PARAMS, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(code::INTERNAL_ERROR, message)
    }

    pub(crate) fn unsupported_version(requested: &str, supported: &[&str]) -> Self {
        Self::new(code::UNSUPPORTED_PROTOCOL_VERSION, "Unsupported protocol version")
            .with_data(json!({ "supported": supported, "requested": requested }))
    }

    /// The error as a JSON-RPC response to the request with `id`, which a message that couldn't
    /// be read doesn't have.
    pub(crate) fn into_message(self, id: Option<&Value>) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), self.code.into());
        error.insert("message".into(), self.message.into());
        if let Some(data) = self.data {
            error.insert("data".into(), data);
        }

        let mut message = Map::new();
        message.insert("jsonrpc".into(), "2.0".into());
        if let Some(id) = id.filter(|id| !id.is_null()) {
            message.insert("id".into(), id.clone());
        }
        message.insert("error".into(), error.into());
        message.into()
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// A JSON-RPC result response.
pub(crate) fn result_message(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// A JSON-RPC notification.
pub(crate) fn notification_message(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// The parameter a request mirrors in its `Mcp-Name` header: the tool or prompt name, the
/// resource URI, or, for the Tasks extension, the task id.
pub(crate) fn name_key(method: &str) -> Option<&'static str> {
    match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        "tasks/get" | "tasks/update" | "tasks/cancel" => Some("taskId"),
        _ => None,
    }
}

/// One message read from a client, checked against the JSON-RPC envelope.
#[derive(Debug, Clone)]
pub(crate) struct Incoming {
    /// `None` for a notification.
    pub id: Option<Value>,
    pub method: String,
    pub params: Map<String, Value>,
}

impl Incoming {
    /// Reads a message, or the error response to send back for it.
    #[expect(
        clippy::result_large_err,
        reason = "read once per message, and the error is answered at once"
    )]
    pub fn parse(message: Value) -> Result<Self, (Option<Value>, RpcError)> {
        let Value::Object(mut message) = message else {
            return Err((
                None,
                RpcError::new(
                    code::INVALID_REQUEST,
                    "Invalid Request: a message must be a JSON object.",
                ),
            ));
        };

        let id = message.remove("id");
        if let Some(id) = &id
            && !(id.is_string() || id.is_number())
        {
            return Err((
                None,
                RpcError::new(
                    code::INVALID_REQUEST,
                    "Invalid Request: the [id] must be a string or a number.",
                ),
            ));
        }

        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err((
                id,
                RpcError::new(
                    code::INVALID_REQUEST,
                    "Invalid Request: the [jsonrpc] member must be \"2.0\".",
                ),
            ));
        }

        let Some(Value::String(method)) = message.remove("method") else {
            return Err((
                id,
                RpcError::new(
                    code::INVALID_REQUEST,
                    "Invalid Request: the [method] member must be a string.",
                ),
            ));
        };

        let params = match message.remove("params") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(params)) => params,
            Some(_) => {
                return Err((
                    id,
                    RpcError::invalid_params("Invalid params: the [params] member must be an object."),
                ));
            }
        };

        Ok(Self { id, method, params })
    }

    /// The request's `_meta`.
    pub fn meta(&self) -> Option<&Map<String, Value>> {
        self.params.get("_meta").and_then(Value::as_object)
    }

    /// Whether the request speaks the stateless protocol, which sends its version and the
    /// client's capabilities in `_meta` rather than once through `initialize`.
    pub fn is_modern(&self) -> bool {
        self.meta().is_some_and(|meta| {
            meta.contains_key(meta::PROTOCOL_VERSION) || meta.contains_key(meta::CLIENT_CAPABILITIES)
        })
    }

    /// The protocol version the request names in its `_meta`.
    pub fn protocol_version(&self) -> Option<&str> {
        self.meta()?.get(meta::PROTOCOL_VERSION)?.as_str()
    }

    /// The value `Mcp-Name` must carry: the tool or prompt name, the resource URI, or the task
    /// id.
    pub fn header_name(&self) -> Option<&str> {
        self.params.get(name_key(&self.method)?)?.as_str()
    }

    /// Checks a stateless request's version and capabilities.
    pub fn check_modern(&self) -> Result<(), RpcError> {
        let meta = self.meta().cloned().unwrap_or_default();

        let Some(version) = meta.get(meta::PROTOCOL_VERSION).and_then(Value::as_str) else {
            return Err(RpcError::invalid_params(format!(
                "Invalid params: the request [_meta] is missing the required [{}] member.",
                meta::PROTOCOL_VERSION
            )));
        };
        if !meta.get(meta::CLIENT_CAPABILITIES).is_some_and(Value::is_object) {
            return Err(RpcError::invalid_params(format!(
                "Invalid params: the request [_meta] is missing the required [{}] member.",
                meta::CLIENT_CAPABILITIES
            )));
        }
        if !MODERN_PROTOCOL_VERSIONS.contains(&version) {
            return Err(RpcError::unsupported_version(version, &MODERN_PROTOCOL_VERSIONS));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_must_be_a_json_rpc_request() {
        let (_, error) = Incoming::parse(json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" })).unwrap_err();
        assert_eq!(error.code, code::INVALID_REQUEST);

        let (id, error) =
            Incoming::parse(json!({ "jsonrpc": "2.0", "id": 7, "method": "x", "params": [] })).unwrap_err();
        assert_eq!(id, Some(json!(7)));
        assert_eq!(error.code, code::INVALID_PARAMS);

        let incoming = Incoming::parse(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).unwrap();
        assert!(incoming.id.is_none());
    }

    #[test]
    fn a_stateless_request_must_name_a_supported_version() {
        let incoming = Incoming::parse(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list",
            "params": { "_meta": { meta::PROTOCOL_VERSION: "1900-01-01", meta::CLIENT_CAPABILITIES: {} } },
        }))
        .unwrap();

        assert!(incoming.is_modern());
        let error = incoming.check_modern().unwrap_err();
        assert_eq!(error.code, code::UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(error.data.unwrap()["requested"], "1900-01-01");
    }

    #[test]
    fn requests_name_their_target_for_the_name_header() {
        for (method, key, value) in [
            ("tools/call", "name", "get_weather"),
            ("prompts/get", "name", "summarize"),
            ("resources/read", "uri", "file:///projects/myapp/config.json"),
            ("tasks/get", "taskId", "786512e2-9e0d-44bd-8f29-789f320fe840"),
            ("tasks/update", "taskId", "786512e2-9e0d-44bd-8f29-789f320fe840"),
            ("tasks/cancel", "taskId", "786512e2-9e0d-44bd-8f29-789f320fe840"),
        ] {
            let incoming =
                Incoming::parse(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": { key: value } }))
                    .unwrap();
            assert_eq!(incoming.header_name(), Some(value), "{method}");
        }

        let list = Incoming::parse(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).unwrap();
        assert_eq!(list.header_name(), None);
    }

    #[test]
    fn errors_leave_out_a_missing_id() {
        let message = RpcError::new(code::PARSE_ERROR, "Parse error").into_message(None);
        assert_eq!(
            message,
            json!({ "jsonrpc": "2.0", "error": { "code": -32700, "message": "Parse error" } })
        );
    }
}
