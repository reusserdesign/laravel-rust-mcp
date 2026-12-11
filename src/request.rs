//! The request a tool, resource, or prompt handles.

use std::any::Any;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use laravel::validation::Rules;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::protocol::{meta, notification_message};

/// Where a request's notifications go: the SSE stream of an HTTP request, or stdout.
pub(crate) type Notifier = mpsc::UnboundedSender<Value>;

/// A call to a tool, a read of a resource, or a get of a prompt: its arguments, and what the
/// client said about itself.
///
/// ```
/// # use laravel_mcp::{Request, Response};
/// # use laravel::validation::{Rule, Rules};
/// # async fn handle(request: Request) -> laravel::Result<Response> {
/// request
///     .validate(Rules::new().field("location", [Rule::required(), Rule::string(), Rule::max_length(100)]))
///     .await?;
///
/// let location = request.string("location").unwrap_or_default();
/// # Ok(Response::text(location)) }
/// ```
#[derive(Clone, Default)]
pub struct Request {
    pub(crate) arguments: Map<String, Value>,
    pub(crate) uri: Option<String>,
    pub(crate) meta: Map<String, Value>,
    pub(crate) http: Option<Arc<laravel::http::Request>>,
    pub(crate) actor: Option<Arc<dyn Any + Send + Sync>>,
    pub(crate) notifier: Option<Notifier>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("arguments", &self.arguments)
            .field("uri", &self.uri)
            .field("meta", &self.meta)
            .finish_non_exhaustive()
    }
}

impl Request {
    /// A request with the given arguments, as a test or another tool might make one.
    pub fn new(arguments: Map<String, Value>) -> Self {
        Self {
            arguments,
            ..Self::default()
        }
    }

    /// Every argument.
    pub fn all(&self) -> &Map<String, Value> {
        &self.arguments
    }

    /// The argument at a key, in "dot" notation for nested values: `address.city`, `tags.0`.
    pub fn get(&self, key: &str) -> Option<&Value> {
        let mut segments = key.split('.');
        let mut value = self.arguments.get(segments.next()?)?;
        for segment in segments {
            value = match value {
                Value::Object(object) => object.get(segment)?,
                Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(value)
    }

    /// Whether the argument is present and not `null` or an empty string.
    pub fn filled(&self, key: &str) -> bool {
        match self.get(key) {
            None | Some(Value::Null) => false,
            Some(Value::String(text)) => !text.trim().is_empty(),
            Some(_) => true,
        }
    }

    /// A string argument. Empty strings count as missing, since models often send `""` for an
    /// argument they mean to leave out.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
    }

    /// An integer argument, also read from a string of digits.
    pub fn integer(&self, key: &str) -> Option<i64> {
        match self.get(key)? {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        }
    }

    /// A number argument, also read from a numeric string.
    pub fn number(&self, key: &str) -> Option<f64> {
        match self.get(key)? {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        }
    }

    /// A boolean argument, also read from `"true"`, `"false"`, `"1"`, `"0"`, `"yes"`, and `"no"`.
    pub fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            Value::Bool(value) => Some(*value),
            Value::Number(number) => number.as_i64().map(|n| n != 0),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Some(true),
                "false" | "0" | "no" | "off" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    /// An array argument.
    pub fn array(&self, key: &str) -> &[Value] {
        self.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    /// The arguments as a type, failing with a message the model can act on.
    ///
    /// # Errors
    ///
    /// Fails with a `422` when the arguments don't deserialize into `T`.
    pub fn parse<T: DeserializeOwned>(&self) -> laravel::Result<T> {
        serde_json::from_value(Value::Object(self.arguments.clone()))
            .map_err(|error| laravel::abort_with(422, format!("The arguments are invalid: {error}.")))
    }

    /// Check the arguments against validation rules. Failures become a tool error listing every
    /// message, so write messages that tell the model what to send instead.
    ///
    /// # Errors
    ///
    /// Fails with the validation errors, or when a rule itself fails, such as a database rule.
    pub async fn validate(&self, rules: Rules) -> laravel::Result<()> {
        rules.validate(&self.arguments).await?;
        Ok(())
    }

    /// The URI of the resource being read. A resource template's variables are also arguments.
    pub fn uri(&self) -> Option<&str> {
        self.uri.as_deref()
    }

    /// The request's `_meta`.
    pub fn meta(&self) -> &Map<String, Value> {
        &self.meta
    }

    /// The protocol version the request was made with, when the client sent one.
    pub fn protocol_version(&self) -> Option<&str> {
        self.meta.get(meta::PROTOCOL_VERSION).and_then(Value::as_str)
    }

    /// The client's name and version, as it reported them. Don't rely on them for security.
    pub fn client_info(&self) -> Option<&Map<String, Value>> {
        self.meta.get(meta::CLIENT_INFO).and_then(Value::as_object)
    }

    /// Whether the client declared a capability, in "dot" notation such as `elicitation.form`.
    /// A capability declared as an object, even an empty one, counts; a boolean flag counts when
    /// it's `true`.
    pub fn client_supports(&self, capability: &str) -> bool {
        let Some(mut value) = self.meta.get(meta::CLIENT_CAPABILITIES) else {
            return false;
        };
        for segment in capability.split('.') {
            match value.get(segment) {
                Some(next) => value = next,
                None => return false,
            }
        }
        match value {
            Value::Bool(flag) => *flag,
            Value::Null => false,
            _ => true,
        }
    }

    /// Whether the client declared an extension, such as [`extension::UI`]. The identifier is
    /// one key, so the dots in it aren't read as a path the way
    /// [`client_supports`](Self::client_supports) reads them.
    ///
    /// [`extension::UI`]: crate::protocol::extension::UI
    pub fn client_supports_extension(&self, id: &str) -> bool {
        self.meta
            .get(meta::CLIENT_CAPABILITIES)
            .and_then(|capabilities| capabilities.get("extensions"))
            .and_then(|extensions| extensions.get(id))
            .is_some_and(Value::is_object)
    }

    /// The HTTP request the call arrived in. `None` over stdio and in tests that don't go through
    /// HTTP.
    pub fn http(&self) -> Option<&laravel::http::Request> {
        self.http.as_deref()
    }

    /// The authenticated user: the user a test acts as, or the user the route's authentication
    /// middleware found. `None` for a guest, and over stdio.
    ///
    /// # Errors
    ///
    /// Fails when loading the user fails.
    pub async fn user<U: Authenticatable>(&self) -> laravel::Result<Option<U>> {
        if let Some(actor) = &self.actor
            && let Some(user) = actor.downcast_ref::<U>()
        {
            return Ok(Some(user.clone()));
        }

        match &self.http {
            Some(http) => http.user::<U>().await,
            None => Ok(None),
        }
    }

    /// The authenticated user, or a `401` error when there's none.
    ///
    /// # Errors
    ///
    /// Fails when no user is authenticated, or when loading the user fails.
    pub async fn authenticated<U: Authenticatable>(&self) -> laravel::Result<U> {
        self.user::<U>()
            .await?
            .ok_or_else(|| laravel::abort_with(401, "You must be signed in to use this."))
    }

    /// Report progress on a long-running call with `notifications/progress`. On HTTP, the first
    /// notification turns the response into an SSE stream. Progress is only sent when the client
    /// asked for it with a progress token.
    ///
    /// # Errors
    ///
    /// Fails once the client has gone away, so `?` stops the work.
    pub async fn progress(&self, progress: f64, total: Option<f64>, message: Option<&str>) -> laravel::Result<()> {
        let Some(token) = self.meta.get("progressToken").filter(|token| !token.is_null()) else {
            return Ok(());
        };

        let mut params = json!({ "progressToken": token, "progress": progress });
        if let Some(total) = total {
            params["total"] = json!(total);
        }
        if let Some(message) = message {
            params["message"] = json!(message);
        }

        self.notify("notifications/progress", params).await
    }

    /// Send a notification related to this call, such as a custom `processing/step`. On HTTP,
    /// the first notification turns the response into an SSE stream.
    ///
    /// # Errors
    ///
    /// Fails once the client has gone away, so `?` stops the work.
    pub async fn notify(&self, method: &str, params: Value) -> laravel::Result<()> {
        let Some(notifier) = &self.notifier else {
            return Ok(());
        };

        notifier
            .send(notification_message(method, params))
            .map_err(|_| laravel::abort_with(499, "The client closed the request."))?;
        tokio::task::yield_now().await;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::extension;

    fn request(arguments: Value) -> Request {
        Request::new(arguments.as_object().unwrap().clone())
    }

    #[test]
    fn arguments_are_read_by_path_and_type() {
        let request = request(json!({
            "location": "Tokyo",
            "empty": "",
            "days": "3",
            "metric": "yes",
            "stops": [{ "city": "Kyoto" }],
        }));

        assert_eq!(request.string("location"), Some("Tokyo"));
        assert_eq!(request.string("empty"), None);
        assert!(!request.filled("empty"));
        assert_eq!(request.integer("days"), Some(3));
        assert_eq!(request.boolean("metric"), Some(true));
        assert_eq!(request.get("stops.0.city"), Some(&json!("Kyoto")));
        assert_eq!(request.array("stops").len(), 1);
    }

    #[test]
    fn capabilities_are_read_by_path() {
        let mut request = Request::default();
        request.meta.insert(
            meta::CLIENT_CAPABILITIES.into(),
            json!({ "elicitation": { "form": {} }, "experimental": { "flag": false } }),
        );

        assert!(request.client_supports("elicitation"));
        assert!(request.client_supports("elicitation.form"));
        assert!(!request.client_supports("elicitation.url"));
        assert!(!request.client_supports("experimental.flag"));
        assert!(!request.client_supports("sampling"));
    }

    #[test]
    fn extensions_are_read_by_id() {
        let mut request = Request::default();
        request.meta.insert(
            meta::CLIENT_CAPABILITIES.into(),
            json!({ "extensions": { "io.modelcontextprotocol/ui": {}, "io.modelcontextprotocol/tasks": {} } }),
        );

        assert!(request.client_supports_extension(extension::UI));
        assert!(request.client_supports_extension("io.modelcontextprotocol/tasks"));
        assert!(!request.client_supports_extension(extension::SKILLS));
        assert!(!Request::default().client_supports_extension(extension::UI));
    }
}
