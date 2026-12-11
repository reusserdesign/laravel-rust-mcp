//! The Streamable HTTP transport: one POST endpoint per server.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use laravel::http::sse::{Event, EventStream};
use laravel::http::{Middleware, Next, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::routing::{Route, Router};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::McpConfig;
use crate::Server;
use crate::dispatch::Call;
use crate::protocol::{Incoming, LEGACY_PROTOCOL_VERSIONS, RpcError, code};

/// Serve `server` at `path`, answering POST requests. Returns the route, so you may add
/// middleware such as authentication or rate limiting:
///
/// ```ignore
/// use laravel::auth::Authenticate;
/// use laravel::http::middleware::Throttle;
///
/// .with_routing(|routing, _| {
///     routing.routes(|route| {
///         laravel_mcp::web(route, "/mcp/weather", mcp::weather())
///             .middleware((Throttle::per_minute(60), Authenticate::via::<ApiTokens>()));
///     });
/// })
/// ```
///
/// Register MCP routes outside the `web` group, which would require a CSRF token and start a
/// session. The [`Mcp`](crate::Mcp) provider's `web` does this for you.
pub fn web<'a>(router: &'a mut Router, path: &str, server: Server) -> &'a mut Route {
    router
        .post(path, move |request: Request| {
            let server = server.clone();
            async move { serve(server, request).await }
        })
        .middleware((AdvertiseProtectedResource, ReadJsonRpc))
}

/// Prepares an MCP request before authentication and the handler see it. It puts
/// `application/json` first in `Accept`, so that authentication answers a guest with a `401`
/// whatever order the client listed its types in, rather than redirecting to the login page. It
/// also reads the body, so a body that isn't JSON gets a JSON-RPC parse error rather than the
/// framework's error page.
#[derive(Debug, Clone, Copy)]
struct ReadJsonRpc;

impl Middleware for ReadJsonRpc {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        prefer_json(request.headers_mut());

        if request.load_input().await.is_err() {
            return Ok(rpc_response(
                StatusCode::BAD_REQUEST,
                RpcError::new(
                    code::PARSE_ERROR,
                    "Parse error: Invalid JSON was received by the server.",
                )
                .into_message(None),
            ));
        }

        Ok(next.run(request).await)
    }
}

/// Move `application/json` to the front of the `Accept` header, adding it if it's missing.
fn prefer_json(headers: &mut laravel::http::HeaderMap) {
    let listed: Vec<String> = headers
        .get_all("accept")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty() && !item.to_ascii_lowercase().starts_with("application/json"))
        .collect();

    let accept = std::iter::once("application/json".to_owned())
        .chain(listed)
        .collect::<Vec<_>>()
        .join(", ");
    if let Ok(value) = laravel::http::HeaderValue::from_str(&accept) {
        headers.insert("accept", value);
    }
}

/// Answer one POST to an MCP endpoint.
async fn serve(server: Server, request: Request) -> Response {
    if let Err(response) = check_origin(&request) {
        return *response;
    }

    let Some(body) = request.content().cloned() else {
        return rpc_response(
            StatusCode::BAD_REQUEST,
            RpcError::new(code::PARSE_ERROR, "Parse error: the request has no body.").into_message(None),
        );
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(_) => {
            return rpc_response(
                StatusCode::BAD_REQUEST,
                RpcError::new(
                    code::PARSE_ERROR,
                    "Parse error: Invalid JSON was received by the server.",
                )
                .into_message(None),
            );
        }
    };
    if message.is_array() {
        return rpc_response(
            StatusCode::BAD_REQUEST,
            RpcError::new(code::INVALID_REQUEST, "Invalid Request: batches aren't supported.").into_message(None),
        );
    }

    let incoming = match Incoming::parse(message) {
        Ok(incoming) => incoming,
        Err((id, error)) => return rpc_response(StatusCode::BAD_REQUEST, error.into_message(id.as_ref())),
    };

    if let Err(error) = check_headers(&server, &incoming, &request) {
        return rpc_response(StatusCode::BAD_REQUEST, error.into_message(incoming.id.as_ref()));
    }

    if incoming.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }

    let (sender, mut receiver) = mpsc::unbounded_channel();
    let call = Call {
        http: Some(Arc::new(request)),
        actor: None,
        notifier: Some(sender),
    };
    let mut work: Pin<Box<dyn Future<Output = Option<Value>> + Send>> =
        Box::pin(async move { server.handle(incoming, call).await });

    // Answer with JSON unless the call sends a notification first, in which case stream it all.
    let first = tokio::select! {
        biased;
        notification = receiver.recv() => notification,
        response = &mut work => {
            let pending: Vec<Value> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
            let Some(response) = response else {
                return StatusCode::ACCEPTED.into_response();
            };
            if pending.is_empty() {
                return rpc_response(status_for(&response), response);
            }
            return EventStream::new(laravel::stream::iter(
                pending.into_iter().chain([response]).map(|message| Event::message(Json(message))),
            ))
            .without_end_event()
            .into_response();
        }
    };

    EventStream::channel(async move |sender| {
        if let Some(first) = first {
            sender.send(Event::message(Json(first))).await?;
        }

        loop {
            tokio::select! {
                Some(notification) = receiver.recv() => {
                    sender.send(Event::message(Json(notification))).await?;
                }
                response = &mut work => {
                    while let Ok(notification) = receiver.try_recv() {
                        sender.send(Event::message(Json(notification))).await?;
                    }
                    if let Some(response) = response {
                        sender.send(Event::message(Json(response))).await?;
                    }
                    break;
                }
            }
        }

        Ok(())
    })
    .without_end_event()
    .into_response()
}

/// The HTTP status of a JSON-RPC response.
fn status_for(response: &Value) -> StatusCode {
    match response.pointer("/error/code").and_then(Value::as_i64) {
        None => StatusCode::OK,
        Some(code::METHOD_NOT_FOUND) => StatusCode::NOT_FOUND,
        Some(code::INTERNAL_ERROR) => StatusCode::INTERNAL_SERVER_ERROR,
        Some(_) => StatusCode::BAD_REQUEST,
    }
}

fn rpc_response(status: StatusCode, message: Value) -> Response {
    (status, Json(message)).into_response()
}

/// Refuse requests from web pages on other origins, which DNS rebinding could otherwise aim at a
/// local server.
fn check_origin(request: &Request) -> Result<(), Box<Response>> {
    let Some(origin) = request.header("origin") else {
        return Ok(());
    };
    let config = laravel::config();
    let allowed = config
        .get::<McpConfig>()
        .map(|config| config.allowed_origins.clone())
        .unwrap_or_default();

    let origin_host = url::Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    let own_host = request.host().split(':').next().unwrap_or_default().to_owned();
    let app_host = url::Url::parse(&config.app.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));

    let permitted = allowed
        .iter()
        .any(|allowed| allowed == "*" || allowed.trim_end_matches('/') == origin)
        || origin_host
            .as_deref()
            .is_some_and(|host| host == own_host || Some(host) == app_host.as_deref());

    if permitted {
        return Ok(());
    }

    Err(Box::new(rpc_response(
        StatusCode::FORBIDDEN,
        RpcError::new(
            code::INVALID_REQUEST,
            format!("Forbidden: the origin [{origin}] isn't allowed."),
        )
        .into_message(None),
    )))
}

/// Check the headers a client mirrors from the body, so intermediaries that route on them can't
/// be misled.
fn check_headers(server: &Server, incoming: &Incoming, request: &Request) -> Result<(), RpcError> {
    let header_version = request.header("mcp-protocol-version");

    if !incoming.is_modern() {
        if let Some(version) = header_version
            && !LEGACY_PROTOCOL_VERSIONS.contains(&version)
            && incoming.method != "initialize"
        {
            return Err(RpcError::unsupported_version(version, &LEGACY_PROTOCOL_VERSIONS));
        }

        // Legacy clients may leave out the method and name headers, but any they send must
        // still match the body.
        check_method_header(incoming, request, false)?;
        return check_name_header(incoming, request, false);
    }

    let body_version = incoming.protocol_version().unwrap_or_default();
    match header_version {
        None => return Err(mismatch("the MCP-Protocol-Version header is missing")),
        Some(version) if version != body_version => {
            return Err(mismatch(&format!(
                "MCP-Protocol-Version header value '{version}' does not match body value '{body_version}'"
            )));
        }
        Some(_) => {}
    }

    check_method_header(incoming, request, true)?;
    check_name_header(incoming, request, true)?;

    if incoming.method == "tools/call" {
        let tool = incoming.params.get("name").and_then(Value::as_str).unwrap_or_default();
        let arguments = incoming.params.get("arguments").and_then(Value::as_object);

        for (header, property) in server.tool_headers(tool) {
            let Some(value) = arguments
                .and_then(|arguments| arguments.get(&property))
                .filter(|value| !value.is_null())
            else {
                continue;
            };
            let name = format!("mcp-param-{}", header.to_ascii_lowercase());
            let Some(sent) = request.header(name.as_str()) else {
                return Err(mismatch(&format!("the Mcp-Param-{header} header is missing")));
            };
            let Some(sent) = decode_header(sent) else {
                return Err(mismatch(&format!("the Mcp-Param-{header} header is malformed")));
            };
            if !header_matches(&sent, value) {
                return Err(mismatch(&format!(
                    "Mcp-Param-{header} header does not match the [{property}] argument"
                )));
            }
        }
    }

    Ok(())
}

/// Check `Mcp-Method` against the body's method. A legacy request needn't send it.
fn check_method_header(incoming: &Incoming, request: &Request, required: bool) -> Result<(), RpcError> {
    match request.header("mcp-method") {
        None if required => Err(mismatch("the Mcp-Method header is missing")),
        Some(method) if method != incoming.method => Err(mismatch(&format!(
            "Mcp-Method header value '{method}' does not match body value '{}'",
            incoming.method
        ))),
        _ => Ok(()),
    }
}

/// Check `Mcp-Name` against the body's name, for the methods that name a target. A legacy
/// request needn't send it.
fn check_name_header(incoming: &Incoming, request: &Request, required: bool) -> Result<(), RpcError> {
    let Some(name) = incoming.header_name() else {
        return Ok(());
    };
    match request.header("mcp-name").map(decode_header) {
        None if required => Err(mismatch("the Mcp-Name header is missing")),
        None => Ok(()),
        Some(None) => Err(mismatch("the Mcp-Name header is malformed")),
        Some(Some(header)) if header != name => Err(mismatch(&format!(
            "Mcp-Name header value '{header}' does not match body value '{name}'"
        ))),
        Some(Some(_)) => Ok(()),
    }
}

fn mismatch(detail: &str) -> RpcError {
    RpcError::new(code::HEADER_MISMATCH, format!("Header mismatch: {detail}"))
}

/// A header value, decoding the `=?base64?…?=` form clients use for values that aren't plain
/// ASCII. `None` when the encoding is broken.
fn decode_header(value: &str) -> Option<String> {
    match value.strip_prefix("=?base64?").and_then(|rest| rest.strip_suffix("?=")) {
        Some(encoded) => String::from_utf8(STANDARD.decode(encoded).ok()?).ok(),
        None => Some(value.to_owned()),
    }
}

fn header_matches(header: &str, value: &Value) -> bool {
    match value {
        Value::String(text) => header == text,
        Value::Bool(flag) => header == if *flag { "true" } else { "false" },
        Value::Number(number) => header
            .parse::<f64>()
            .ok()
            .zip(number.as_f64())
            .is_some_and(|(header, number)| (header - number).abs() < f64::EPSILON),
        _ => false,
    }
}

/// Tells clients where to authenticate when an MCP endpoint answers `401`: the protected
/// resource metadata when an authorization server is configured, otherwise that a bearer token
/// is expected.
#[derive(Debug, Clone, Copy)]
pub struct AdvertiseProtectedResource;

impl Middleware for AdvertiseProtectedResource {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let path = request.path().to_owned();
        let response = next.run(request).await;

        if response.status() != StatusCode::UNAUTHORIZED || response.headers().contains_key("www-authenticate") {
            return Ok(response);
        }

        let protected = laravel::config()
            .get::<McpConfig>()
            .is_some_and(|config| !config.authorization_servers.is_empty());
        let challenge = if protected {
            format!(
                "Bearer resource_metadata=\"{}\"",
                crate::content::app_url(&format!("/.well-known/oauth-protected-resource{path}"))
            )
        } else {
            "Bearer realm=\"mcp\"".to_owned()
        };

        Ok(response.with_header("www-authenticate", challenge))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn headers_decode_their_base64_form() {
        assert_eq!(decode_header("get_weather").as_deref(), Some("get_weather"));
        assert_eq!(
            decode_header("=?base64?SGVsbG8sIOS4lueVjA==?=").as_deref(),
            Some("Hello, 世界")
        );
        assert_eq!(decode_header("=?base64?not base64?="), None);
    }

    #[test]
    fn json_comes_first_in_accept() {
        let mut headers = laravel::http::HeaderMap::new();
        headers.insert("accept", "text/event-stream, application/json;q=0.9".parse().unwrap());
        prefer_json(&mut headers);
        assert_eq!(headers["accept"], "application/json, text/event-stream");

        let mut headers = laravel::http::HeaderMap::new();
        prefer_json(&mut headers);
        assert_eq!(headers["accept"], "application/json");
    }

    #[test]
    fn mirrored_arguments_compare_by_type() {
        assert!(header_matches("us-west1", &json!("us-west1")));
        assert!(header_matches("42", &json!(42)));
        assert!(header_matches("42.0", &json!(42)));
        assert!(header_matches("false", &json!(false)));
        assert!(!header_matches("43", &json!(42)));
    }
}
