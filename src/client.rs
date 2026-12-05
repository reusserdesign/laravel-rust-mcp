//! A client for other MCP servers, over Streamable HTTP or a local process's stdio.

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

use laravel::prelude::*;

use crate::dispatch::Call;
use crate::protocol::{
    LATEST_PROTOCOL_VERSION, LEGACY_PROTOCOL_VERSIONS, MODERN_PROTOCOL_VERSIONS, RpcError, code, meta,
};
use crate::{BoxFuture, Server};

type TokenResolver = Arc<dyn Fn() -> BoxFuture<'static, laravel::Result<Option<String>>> + Send + Sync>;

/// A connection to an MCP server, to list and call its tools, prompts, and resources.
///
/// ```ignore
/// use laravel_mcp::Client;
///
/// let github = Client::web("https://api.githubcopilot.com/mcp/").with_token(token);
///
/// for tool in github.tools(None).await? {
///     println!("{}: {}", tool.name, tool.description);
/// }
///
/// let result = github.call_tool("list_issues", json!({ "owner": "laravel", "repo": "framework" })).await?;
/// println!("{}", result.text());
/// ```
///
/// The client connects on first use: it asks the server for `server/discover` and speaks the
/// stateless protocol, or falls back to `initialize` for servers of `2025-11-25` and earlier.
/// Clones share one connection.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let transport = match &self.inner.transport {
            Transport::Web(url) => format!("web {url}"),
            Transport::Local { command, arguments } => format!("local {command} {}", arguments.join(" ")),
            Transport::InProcess(server) => format!("in-process {}", server.name()),
        };
        f.debug_struct("Client")
            .field("transport", &transport)
            .finish_non_exhaustive()
    }
}

struct Inner {
    transport: Transport,
    token: Option<TokenResolver>,
    headers: Vec<(String, String)>,
    timeout: Duration,
    next_id: AtomicU64,
    state: Mutex<State>,
}

enum Transport {
    Web(String),
    Local { command: String, arguments: Vec<String> },
    InProcess(Server),
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    process: Option<Process>,
}

#[derive(Debug, Clone)]
struct Connection {
    protocol_version: String,
    modern: bool,
    server_info: Value,
    capabilities: Value,
    instructions: Option<String>,
    session_id: Option<String>,
}

struct Process {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
}

/// A tool a server offers.
#[derive(Debug, Clone)]
pub struct ClientTool {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Value,
    /// The tool's definition as the server sent it.
    pub definition: Value,
    client: Client,
}

impl ClientTool {
    /// Call the tool.
    ///
    /// # Errors
    ///
    /// Fails as [`Client::call_tool`] does.
    pub async fn call(&self, arguments: Value) -> laravel::Result<ToolResult> {
        self.client.call_tool(&self.name, arguments).await
    }
}

/// What a tool call returned.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    /// Notifications the server sent while the tool ran, such as progress.
    pub notifications: Vec<Value>,
    /// The result as the server sent it.
    pub result: Value,
}

impl ToolResult {
    /// The text of every piece of text content, one per line.
    pub fn text(&self) -> String {
        texts(&self.content)
    }
}

impl std::fmt::Display for ToolResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

/// A prompt a server offers.
#[derive(Debug, Clone)]
pub struct ClientPrompt {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub arguments: Vec<Value>,
    pub definition: Value,
}

/// What getting a prompt returned.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptResult {
    pub description: Option<String>,
    pub messages: Vec<Value>,
    pub result: Value,
}

impl PromptResult {
    /// The text of every message, one per line.
    pub fn text(&self) -> String {
        let blocks: Vec<Value> = self.messages.iter().map(|message| message["content"].clone()).collect();
        texts(&blocks)
    }
}

impl std::fmt::Display for PromptResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

/// A resource a server offers.
#[derive(Debug, Clone)]
pub struct ClientResource {
    pub uri: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub definition: Value,
}

/// What reading a resource returned.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceReadResult {
    pub contents: Vec<Value>,
    pub result: Value,
}

impl ResourceReadResult {
    /// The contents as text, decoding base64 blobs.
    pub fn content(&self) -> String {
        self.contents
            .iter()
            .filter_map(|contents| {
                if let Some(text) = contents.get("text").and_then(Value::as_str) {
                    return Some(text.to_owned());
                }
                let blob = contents.get("blob").and_then(Value::as_str)?;
                let bytes = STANDARD.decode(blob).ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The raw bytes of the first piece of contents, decoding a base64 blob.
    pub fn bytes(&self) -> Vec<u8> {
        let Some(contents) = self.contents.first() else {
            return Vec::new();
        };
        if let Some(text) = contents.get("text").and_then(Value::as_str) {
            return text.as_bytes().to_vec();
        }
        contents
            .get("blob")
            .and_then(Value::as_str)
            .and_then(|blob| STANDARD.decode(blob).ok())
            .unwrap_or_default()
    }

    pub fn mime_type(&self) -> Option<&str> {
        self.contents.first()?.get("mimeType")?.as_str()
    }
}

impl std::fmt::Display for ResourceReadResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.content())
    }
}

fn texts(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A JSON-RPC error a server answered with.
fn rpc_error(error: &Value) -> laravel::Error {
    let rpc = RpcError {
        code: error
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(code::INTERNAL_ERROR),
        message: error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("The MCP server returned an error.")
            .to_owned(),
        data: error.get("data").cloned(),
    };
    laravel::Error::new(502, rpc)
}

fn failure(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(502, message.into())
}

impl Client {
    fn new(transport: Transport) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport,
                token: None,
                headers: Vec::new(),
                timeout: Duration::from_secs(30),
                next_id: AtomicU64::new(1),
                state: Mutex::new(State::default()),
            }),
        }
    }

    fn configure(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        let inner = Arc::get_mut(&mut self.inner).expect("configure a client before cloning or using it");
        change(inner);
        self
    }

    /// A client for the Streamable HTTP server at `url`.
    pub fn web(url: impl Into<String>) -> Self {
        Self::new(Transport::Web(url.into()))
    }

    /// A client for a server that runs as a local process speaking stdio, such as
    /// `Client::local("php", ["artisan", "mcp:start", "weather"])`.
    pub fn local<S: Into<String>>(command: impl Into<String>, arguments: impl IntoIterator<Item = S>) -> Self {
        Self::new(Transport::Local {
            command: command.into(),
            arguments: arguments.into_iter().map(Into::into).collect(),
        })
    }

    /// A client for a server in this process, without a transport, such as to test an agent
    /// against your own server.
    pub fn in_process(server: Server) -> Self {
        Self::new(Transport::InProcess(server))
    }

    /// Send a bearer token with every HTTP request.
    #[must_use]
    pub fn with_token(self, token: impl Into<String>) -> Self {
        let token = token.into();
        self.configure(|inner| {
            inner.token = Some(Arc::new(move || {
                let token = token.clone();
                Box::pin(async move { Ok(Some(token)) })
            }));
        })
    }

    /// Resolve the bearer token for each HTTP request, such as the signed-in user's saved token.
    #[must_use]
    pub fn with_token_using<F, Fut>(self, resolve: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = laravel::Result<Option<String>>> + Send + 'static,
    {
        self.configure(|inner| inner.token = Some(Arc::new(move || Box::pin(resolve()))))
    }

    /// Send a header with every HTTP request.
    #[must_use]
    pub fn with_header(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let header = (name.into(), value.into());
        self.configure(|inner| inner.headers.push(header))
    }

    /// How long to wait for each response. Defaults to 30 seconds.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> Self {
        self.configure(|inner| inner.timeout = timeout)
    }

    /// Connect, if the client hasn't yet.
    ///
    /// # Errors
    ///
    /// Fails when the server can't be reached or speaks no protocol version the client does.
    pub async fn connect(&self) -> laravel::Result<()> {
        let mut state = self.inner.state.lock().await;
        if state.connection.is_some() {
            return Ok(());
        }

        let modern = self.discover(&mut state).await;
        let connection = match modern {
            Ok(connection) => connection,
            Err(Fallback::Fail(error)) => return Err(error),
            Err(Fallback::Legacy) => self.initialize(&mut state).await?,
        };
        state.connection = Some(connection);
        Ok(())
    }

    /// Whether the client has connected.
    pub async fn connected(&self) -> bool {
        self.inner.state.lock().await.connection.is_some()
    }

    /// Disconnect, stopping a local server's process. The next call connects again.
    pub async fn disconnect(&self) {
        let mut state = self.inner.state.lock().await;
        state.connection = None;
        if let Some(mut process) = state.process.take() {
            let _ = process.child.kill().await;
        }
    }

    /// The server's name, version, and other details, as it reported them.
    ///
    /// # Errors
    ///
    /// Fails when connecting fails.
    pub async fn server_info(&self) -> laravel::Result<Value> {
        Ok(self.connection().await?.server_info)
    }

    /// The server's capabilities.
    ///
    /// # Errors
    ///
    /// Fails when connecting fails.
    pub async fn capabilities(&self) -> laravel::Result<Value> {
        Ok(self.connection().await?.capabilities)
    }

    /// The server's instructions for models, if it has any.
    ///
    /// # Errors
    ///
    /// Fails when connecting fails.
    pub async fn instructions(&self) -> laravel::Result<Option<String>> {
        Ok(self.connection().await?.instructions)
    }

    /// The protocol version the client and server agreed on.
    ///
    /// # Errors
    ///
    /// Fails when connecting fails.
    pub async fn protocol_version(&self) -> laravel::Result<String> {
        Ok(self.connection().await?.protocol_version)
    }

    async fn connection(&self) -> laravel::Result<Connection> {
        self.connect().await?;
        self.inner
            .state
            .lock()
            .await
            .connection
            .clone()
            .ok_or_else(|| failure("The MCP client isn't connected."))
    }

    /// Every tool the server offers, following pagination, up to `limit`.
    ///
    /// # Errors
    ///
    /// Fails when a request fails.
    pub async fn tools(&self, limit: Option<usize>) -> laravel::Result<Vec<ClientTool>> {
        let items = self.list("tools/list", "tools", limit).await?;
        Ok(items
            .into_iter()
            .map(|definition| ClientTool {
                name: string(&definition, "name"),
                title: definition.get("title").and_then(Value::as_str).map(str::to_owned),
                description: string(&definition, "description"),
                input_schema: definition
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" })),
                output_schema: definition.get("outputSchema").cloned(),
                annotations: definition.get("annotations").cloned().unwrap_or_else(|| json!({})),
                definition,
                client: self.clone(),
            })
            .collect())
    }

    /// Call a tool. A tool that fails reports it in the result's `is_error`, not as an `Err`.
    ///
    /// # Errors
    ///
    /// Fails when the request fails, or the server answers with a JSON-RPC error, such as for a
    /// tool it doesn't have.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> laravel::Result<ToolResult> {
        let (result, notifications) = self
            .request("tools/call", json!({ "name": name, "arguments": arguments }))
            .await?;

        Ok(ToolResult {
            content: result
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            structured_content: result.get("structuredContent").cloned(),
            is_error: result.get("isError").and_then(Value::as_bool).unwrap_or(false),
            notifications,
            result,
        })
    }

    /// Every prompt the server offers, following pagination, up to `limit`.
    ///
    /// # Errors
    ///
    /// Fails when a request fails.
    pub async fn prompts(&self, limit: Option<usize>) -> laravel::Result<Vec<ClientPrompt>> {
        let items = self.list("prompts/list", "prompts", limit).await?;
        Ok(items
            .into_iter()
            .map(|definition| ClientPrompt {
                name: string(&definition, "name"),
                title: definition.get("title").and_then(Value::as_str).map(str::to_owned),
                description: string(&definition, "description"),
                arguments: definition
                    .get("arguments")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                definition,
            })
            .collect())
    }

    /// Get a prompt's messages.
    ///
    /// # Errors
    ///
    /// Fails when the request fails or the server answers with an error.
    pub async fn get_prompt(&self, name: &str, arguments: Value) -> laravel::Result<PromptResult> {
        let (result, _) = self
            .request("prompts/get", json!({ "name": name, "arguments": arguments }))
            .await?;

        Ok(PromptResult {
            description: result.get("description").and_then(Value::as_str).map(str::to_owned),
            messages: result
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            result,
        })
    }

    /// Every resource the server offers, following pagination, up to `limit`.
    ///
    /// # Errors
    ///
    /// Fails when a request fails.
    pub async fn resources(&self, limit: Option<usize>) -> laravel::Result<Vec<ClientResource>> {
        let items = self.list("resources/list", "resources", limit).await?;
        Ok(items
            .into_iter()
            .map(|definition| ClientResource {
                uri: string(&definition, "uri"),
                name: string(&definition, "name"),
                title: definition.get("title").and_then(Value::as_str).map(str::to_owned),
                description: definition.get("description").and_then(Value::as_str).map(str::to_owned),
                mime_type: definition.get("mimeType").and_then(Value::as_str).map(str::to_owned),
                size: definition.get("size").and_then(Value::as_u64),
                definition,
            })
            .collect())
    }

    /// Read a resource.
    ///
    /// # Errors
    ///
    /// Fails when the request fails or the server answers with an error.
    pub async fn read_resource(&self, uri: &str) -> laravel::Result<ResourceReadResult> {
        let (result, _) = self.request("resources/read", json!({ "uri": uri })).await?;

        Ok(ResourceReadResult {
            contents: result
                .get("contents")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            result,
        })
    }

    async fn list(&self, method: &str, key: &str, limit: Option<usize>) -> laravel::Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
            let (result, _) = self.request(method, params).await?;
            items.extend(result.get(key).and_then(Value::as_array).cloned().unwrap_or_default());

            if limit.is_some_and(|limit| items.len() >= limit) {
                items.truncate(limit.unwrap_or(usize::MAX));
                return Ok(items);
            }
            match result.get("nextCursor").and_then(Value::as_str) {
                Some(next) if Some(next) != cursor.as_deref() => cursor = Some(next.to_owned()),
                _ => return Ok(items),
            }
        }
    }

    /// Send a request on the connection: its result and the notifications that came before it.
    async fn request(&self, method: &str, params: Value) -> laravel::Result<(Value, Vec<Value>)> {
        self.connect().await?;
        let mut state = self.inner.state.lock().await;
        let connection = state
            .connection
            .clone()
            .ok_or_else(|| failure("The MCP client isn't connected."))?;

        let mut params = match params {
            Value::Object(params) => params,
            _ => Map::new(),
        };
        if connection.modern {
            params.insert("_meta".into(), self.request_meta(&connection.protocol_version));
        }
        let message = self.message(method, Value::Object(params));

        let exchange = self.exchange(&mut state, &message, Some(&connection)).await?;
        match exchange.response.get("error") {
            Some(error) => Err(rpc_error(error)),
            None => Ok((
                exchange.response.get("result").cloned().unwrap_or(Value::Null),
                exchange.notifications,
            )),
        }
    }

    fn request_meta(&self, version: &str) -> Value {
        json!({
            meta::PROTOCOL_VERSION: version,
            meta::CLIENT_CAPABILITIES: {},
            meta::CLIENT_INFO: client_info(),
        })
    }

    fn message(&self, method: &str, params: Value) -> Value {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    async fn discover(&self, state: &mut State) -> Result<Connection, Fallback> {
        let message = self.message(
            "server/discover",
            json!({ "_meta": self.request_meta(LATEST_PROTOCOL_VERSION) }),
        );

        let exchange = match self.exchange(state, &message, None).await {
            Ok(exchange) => exchange,
            Err(error) if self.is_connection_failure(&error) => return Err(Fallback::Fail(error)),
            Err(_) => return Err(Fallback::Legacy),
        };

        if let Some(error) = exchange.response.get("error") {
            let modern_code = error.get("code").and_then(Value::as_i64).is_some_and(|code| {
                matches!(
                    code,
                    code::UNSUPPORTED_PROTOCOL_VERSION
                        | code::HEADER_MISMATCH
                        | code::MISSING_REQUIRED_CLIENT_CAPABILITY
                )
            });
            if !modern_code {
                return Err(Fallback::Legacy);
            }
            let supported = error.pointer("/data/supported").cloned().unwrap_or_default();
            return Err(Fallback::Fail(failure(format!(
                "The MCP server supports none of this client's protocol versions ({}); it supports {supported}.",
                MODERN_PROTOCOL_VERSIONS.join(", ")
            ))));
        }

        let result = exchange.response.get("result").cloned().unwrap_or_default();
        if result.get("supportedVersions").is_none() {
            return Err(Fallback::Legacy);
        }
        Ok(Connection {
            protocol_version: LATEST_PROTOCOL_VERSION.into(),
            modern: true,
            server_info: result
                .pointer(&format!("/_meta/{}", meta::SERVER_INFO.replace('/', "~1")))
                .cloned()
                .unwrap_or_default(),
            capabilities: result.get("capabilities").cloned().unwrap_or_else(|| json!({})),
            instructions: result.get("instructions").and_then(Value::as_str).map(str::to_owned),
            session_id: None,
        })
    }

    async fn initialize(&self, state: &mut State) -> laravel::Result<Connection> {
        let message = self.message(
            "initialize",
            json!({
                "protocolVersion": LEGACY_PROTOCOL_VERSIONS[0],
                "capabilities": {},
                "clientInfo": client_info(),
            }),
        );
        let exchange = self.exchange(state, &message, None).await?;
        if let Some(error) = exchange.response.get("error") {
            return Err(rpc_error(error));
        }

        let result = exchange.response.get("result").cloned().unwrap_or_default();
        let version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(LEGACY_PROTOCOL_VERSIONS[0])
            .to_owned();
        if !LEGACY_PROTOCOL_VERSIONS.contains(&version.as_str()) {
            return Err(failure(format!(
                "The MCP server chose protocol version {version}, which this client doesn't speak."
            )));
        }

        let connection = Connection {
            protocol_version: version,
            modern: false,
            server_info: result.get("serverInfo").cloned().unwrap_or_default(),
            capabilities: result.get("capabilities").cloned().unwrap_or_else(|| json!({})),
            instructions: result.get("instructions").and_then(Value::as_str).map(str::to_owned),
            session_id: exchange.session_id,
        };

        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.notify(state, &initialized, &connection).await?;
        Ok(connection)
    }

    fn is_connection_failure(&self, error: &laravel::Error) -> bool {
        error.status() == 504 || matches!(self.inner.transport, Transport::Local { .. }) && error.status() == 503
    }

    /// Send a notification, which gets no response.
    async fn notify(&self, state: &mut State, message: &Value, connection: &Connection) -> laravel::Result<()> {
        match &self.inner.transport {
            Transport::Web(_) => {
                self.post(message, Some(connection)).await?;
            }
            Transport::Local { .. } => {
                let process = self.process(state).await?;
                write_line(process, message).await?;
            }
            Transport::InProcess(_) => {}
        }
        Ok(())
    }

    async fn exchange(
        &self,
        state: &mut State,
        message: &Value,
        connection: Option<&Connection>,
    ) -> laravel::Result<Exchange> {
        let work = async {
            match &self.inner.transport {
                Transport::Web(_) => self.post(message, connection).await,
                Transport::Local { .. } => {
                    let process = self.process(state).await?;
                    write_line(process, message).await?;
                    read_response(process, &message["id"]).await
                }
                Transport::InProcess(server) => {
                    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
                    let call = Call {
                        notifier: Some(sender),
                        ..Call::default()
                    };
                    let response = server.handle_value(message.clone(), call).await.unwrap_or(Value::Null);
                    let notifications = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
                    Ok(Exchange {
                        response,
                        notifications,
                        session_id: None,
                    })
                }
            }
        };

        tokio::time::timeout(self.inner.timeout, work)
            .await
            .map_err(|_| laravel::abort_with(504, "The MCP server didn't answer in time."))?
    }

    async fn post(&self, message: &Value, connection: Option<&Connection>) -> laravel::Result<Exchange> {
        let Transport::Web(url) = &self.inner.transport else {
            return Err(failure("This MCP client doesn't speak HTTP."));
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();

        let mut request = laravel::http::client::post(url.as_str())
            .header("accept", "application/json, text/event-stream")
            .timeout(
                i64::try_from(self.inner.timeout.as_millis())
                    .unwrap_or(30_000)
                    .milliseconds(),
            )
            .json(message.clone());

        let modern = connection.is_none_or(|connection| connection.modern)
            && method != "initialize"
            && !method.starts_with("notifications/");
        if let Some(connection) = connection.filter(|connection| !connection.modern) {
            request = request.header("mcp-protocol-version", connection.protocol_version.as_str());
            if let Some(session) = &connection.session_id {
                request = request.header("mcp-session-id", session.as_str());
            }
        }
        if modern {
            let version = message
                .pointer(&format!("/params/_meta/{}", meta::PROTOCOL_VERSION.replace('/', "~1")))
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL_VERSION);
            request = request
                .header("mcp-protocol-version", version)
                .header("mcp-method", method);
            let name = match method {
                "tools/call" | "prompts/get" => message.pointer("/params/name").and_then(Value::as_str),
                "resources/read" => message.pointer("/params/uri").and_then(Value::as_str),
                _ => None,
            };
            if let Some(name) = name {
                request = request.header("mcp-name", encode_header(name));
            }
        }
        for (name, value) in &self.inner.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(resolve) = &self.inner.token
            && let Some(token) = resolve().await?
        {
            request = request.token(&token);
        }

        let response = request.await.map_err(|error| {
            let error: laravel::Error = error.into();
            laravel::abort_with(504, format!("The MCP server couldn't be reached: {error}"))
        })?;
        let session_id = response.header("mcp-session-id").map(str::to_owned);
        let status = response.status();
        let body = response.text();

        if message.get("id").is_none() {
            return Ok(Exchange {
                response: Value::Null,
                notifications: Vec::new(),
                session_id,
            });
        }

        let is_stream = response
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("text/event-stream"));
        let messages: Vec<Value> = if is_stream {
            body.lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|data| serde_json::from_str(data.trim()).ok())
                .collect()
        } else {
            serde_json::from_str::<Value>(&body).ok().into_iter().collect()
        };

        let (mut responses, notifications): (Vec<Value>, Vec<Value>) =
            messages.into_iter().partition(|message| message.get("id").is_some());
        let Some(position) = responses
            .iter()
            .position(|candidate| candidate.get("id") == message.get("id"))
        else {
            return Err(failure(format!(
                "The MCP server answered with HTTP {status} and no JSON-RPC response: {}",
                body.chars().take(200).collect::<String>()
            )));
        };

        Ok(Exchange {
            response: responses.swap_remove(position),
            notifications,
            session_id,
        })
    }

    async fn process<'a>(&self, state: &'a mut State) -> laravel::Result<&'a mut Process> {
        let Transport::Local { command, arguments } = &self.inner.transport else {
            return Err(failure("This MCP client doesn't run a local process."));
        };

        if state.process.is_none() {
            let mut child = tokio::process::Command::new(command)
                .args(arguments)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|error| {
                    laravel::abort_with(503, format!("Can't start the MCP server `{command}`: {error}"))
                })?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| failure("The MCP server has no stdin."))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| failure("The MCP server has no stdout."))?;
            state.process = Some(Process {
                child,
                stdin,
                stdout: BufReader::new(stdout).lines(),
            });
        }

        state
            .process
            .as_mut()
            .ok_or_else(|| failure("The MCP server's process isn't running."))
    }
}

enum Fallback {
    Legacy,
    Fail(laravel::Error),
}

struct Exchange {
    response: Value,
    notifications: Vec<Value>,
    session_id: Option<String>,
}

fn client_info() -> Value {
    json!({ "name": "laravel-mcp-server", "version": env!("CARGO_PKG_VERSION") })
}

fn string(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// A header value, in the `=?base64?…?=` form when it isn't plain visible ASCII.
fn encode_header(value: &str) -> String {
    let plain = !value.is_empty()
        && value.trim() == value
        && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain {
        value.to_owned()
    } else {
        format!("=?base64?{}?=", STANDARD.encode(value))
    }
}

async fn write_line(process: &mut Process, message: &Value) -> laravel::Result<()> {
    let mut line = serde_json::to_vec(message).unwrap_or_default();
    line.push(b'\n');
    process.stdin.write_all(&line).await?;
    process.stdin.flush().await?;
    Ok(())
}

async fn read_response(process: &mut Process, id: &Value) -> laravel::Result<Exchange> {
    let mut notifications = Vec::new();
    loop {
        let Some(line) = process.stdout.next_line().await? else {
            return Err(laravel::abort_with(503, "The MCP server's process exited."));
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id") == Some(id) {
            return Ok(Exchange {
                response: message,
                notifications,
                session_id: None,
            });
        }
        if message.get("method").is_some() {
            notifications.push(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_values_that_arent_plain_are_base64_encoded() {
        assert_eq!(encode_header("get_weather"), "get_weather");
        assert_eq!(encode_header("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=");
        assert_eq!(encode_header(" padded "), "=?base64?IHBhZGRlZCA=?=");
    }
}
