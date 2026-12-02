//! What tools, resources, and prompts return.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::content::{Content, ResourceLink};

/// The response of a tool, resource, or prompt: one or more pieces of content, and optionally
/// structured content and result metadata.
///
/// ```
/// use laravel_mcp::{Content, Response};
/// use serde_json::json;
///
/// // A single piece of text...
/// let response = Response::text("Sunny, 72°F");
///
/// // Several pieces...
/// let response = Response::text("Sunny, 72°F").and(Response::text("**Forecast**\n- Morning: 65°F"));
///
/// // Structured content, mirrored as JSON text for clients that only read text...
/// let response = Response::structured(json!({ "temperature": 22.5, "conditions": "Sunny" }));
///
/// // Text of your own alongside structured content...
/// let response = Response::text("It's 22.5°C and sunny.")
///     .with_structured_content(json!({ "temperature": 22.5 }));
///
/// // A prompt conversation...
/// let response = Response::many([
///     Content::text("You are a weather assistant.").as_assistant(),
///     Content::text("What's the weather in Tokyo?"),
/// ]);
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Response {
    pub(crate) content: Vec<Content>,
    pub(crate) structured: Option<Value>,
    pub(crate) meta: Map<String, Value>,
    pub(crate) is_error: bool,
}

impl Response {
    /// A response without content, to add to with [`and`](Self::and).
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::from(Content::text(text))
    }

    /// An error the client and the model should see, such as a refusal or a record that doesn't
    /// exist. Tools report it as a result with `isError`, so the model can correct itself;
    /// resources and prompts report it as a JSON-RPC error. Name the tool or argument that fixes
    /// the problem, since the model acts on the message.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            ..Self::text(message)
        }
    }

    /// A value as JSON text.
    pub fn json(value: &impl Serialize) -> Self {
        Self::text(serde_json::to_string_pretty(value).unwrap_or_else(|error| error.to_string()))
    }

    /// Structured content, for a tool with an output schema, along with the same JSON as text
    /// for clients that only read text.
    pub fn structured(value: impl Serialize) -> Self {
        let value = serde_json::to_value(value).unwrap_or(Value::Null);
        Self::json(&value).with_structured_content(value)
    }

    pub fn image(data: impl Into<Vec<u8>>, mime_type: impl Into<String>) -> Self {
        Self::from(Content::image(data, mime_type))
    }

    pub fn audio(data: impl Into<Vec<u8>>, mime_type: impl Into<String>) -> Self {
        Self::from(Content::audio(data, mime_type))
    }

    /// Binary contents, for a resource.
    pub fn blob(data: impl Into<Vec<u8>>) -> Self {
        Self::from(Content::blob(data))
    }

    pub fn resource_link(link: ResourceLink) -> Self {
        Self::from(Content::resource_link(link))
    }

    /// A response of several pieces of content.
    pub fn many<C: Into<Content>>(content: impl IntoIterator<Item = C>) -> Self {
        Self {
            content: content.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Append another response's content. The result is an error if either is.
    #[must_use]
    pub fn and(mut self, other: impl Into<Response>) -> Self {
        let other = other.into();
        self.content.extend(other.content);
        self.is_error |= other.is_error;
        if other.structured.is_some() {
            self.structured = other.structured;
        }
        self.meta.extend(other.meta);
        self
    }

    /// Set the structured content: any JSON value matching the tool's output schema.
    #[must_use]
    pub fn with_structured_content(mut self, value: impl Serialize) -> Self {
        let value = serde_json::to_value(value).unwrap_or(Value::Null);
        self.structured = Some(match (self.structured.take(), value) {
            (Some(Value::Object(mut existing)), Value::Object(new)) => {
                existing.extend(new);
                Value::Object(existing)
            }
            (_, value) => value,
        });
        self
    }

    /// Set a `_meta` entry on the result. To set one on a single piece of content, use
    /// [`Content::with_meta`].
    #[must_use]
    pub fn with_meta(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.meta.insert(key.into(), value.into());
        self
    }

    /// Mark every message as the assistant's, for a prompt.
    #[must_use]
    pub fn as_assistant(mut self) -> Self {
        self.content = self.content.into_iter().map(Content::as_assistant).collect();
        self
    }

    pub fn is_error(&self) -> bool {
        self.is_error
    }

    pub fn content(&self) -> &[Content] {
        &self.content
    }

    pub fn structured_content(&self) -> Option<&Value> {
        self.structured.as_ref()
    }

    /// The text of every piece of text content, one per line.
    pub fn text_content(&self) -> String {
        self.content
            .iter()
            .filter_map(Content::as_text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl From<Content> for Response {
    fn from(content: Content) -> Self {
        Self {
            content: vec![content],
            ..Self::default()
        }
    }
}

impl From<&str> for Response {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<String> for Response {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

impl<C: Into<Content>> From<Vec<C>> for Response {
    fn from(content: Vec<C>) -> Self {
        Self::many(content)
    }
}
