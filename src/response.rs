//! What tools, resources, and prompts return.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::content::{Annotations, Body, Content, ResourceLink};
use crate::{Request, Resource};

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

    /// One of your resources, embedded so the client gets its contents inline, with its URI, MIME
    /// type, and annotations, and needs no `resources/read`. The contents come from the
    /// resource's `handle`, so they match what reading the URI returns. The resource is read
    /// with the request's `_meta` and user, but none of its arguments.
    ///
    /// ```
    /// # use laravel_mcp::{Request, Resource, Response};
    /// # struct BrandGuidelinesResource;
    /// # impl Resource for BrandGuidelinesResource {
    /// #     fn description(&self) -> String { String::new() }
    /// #     async fn handle(&self, _request: Request) -> laravel::Result<Response> { Ok(Response::text("")) }
    /// # }
    /// # async fn handle(request: Request) -> laravel::Result<Response> {
    /// let copy = request.string("copy").unwrap_or_default();
    ///
    /// Ok(Response::embedded_resource(&BrandGuidelinesResource, &request)
    ///     .await?
    ///     .and(Response::text(format!("Review this copy against the guidelines:\n\n{copy}"))))
    /// # }
    /// ```
    ///
    /// When the resource answers with an error, so does this response.
    ///
    /// # Errors
    ///
    /// Fails when the resource is a template, which needs
    /// [`embedded_resource_with`](Self::embedded_resource_with), when reading it fails, or when
    /// it returns other than one piece of content.
    pub async fn embedded_resource(resource: &impl Resource, request: &Request) -> laravel::Result<Self> {
        Self::embedded_resource_with(resource, Value::Object(Map::new()), request).await
    }

    /// A resource template embedded at the URI its variables give, such as
    /// `json!({ "user_id": 42, "file_id": "notes.md" })`. Values are percent-encoded. Otherwise
    /// the same as [`embedded_resource`](Self::embedded_resource).
    ///
    /// # Errors
    ///
    /// Fails when a variable is missing, when the resource isn't a template but variables are
    /// given, when reading it fails, or when it returns other than one piece of content.
    pub async fn embedded_resource_with<R: Resource>(
        resource: &R,
        variables: Value,
        request: &Request,
    ) -> laravel::Result<Self> {
        let variables = match variables {
            Value::Object(variables) => variables,
            Value::Null => Map::new(),
            _ => {
                return Err(laravel::Error::msg(
                    "The variables of an embedded resource must be an object.",
                ));
            }
        };
        let (uri, arguments) = match resource.uri_template() {
            Some(template) => {
                let uri = template.expand_encoded(&variables)?;
                let arguments = template.matches(&uri).unwrap_or_default();
                (uri, arguments)
            }
            None if variables.is_empty() => (resource.uri(), Map::new()),
            None => {
                return Err(laravel::Error::msg(
                    "Only resource templates accept variables when embedded.",
                ));
            }
        };

        let read = Request {
            arguments,
            uri: Some(uri.clone()),
            meta: request.meta.clone(),
            http: request.http.clone(),
            actor: request.actor.clone(),
            notifier: None,
        };
        let response = resource.handle(read).await?;
        if response.is_error {
            return Ok(Self::error(response.text_content()));
        }
        let [content] = response.content.as_slice() else {
            return Err(laravel::Error::msg(format!(
                "Resource [{uri}] must return exactly one content item to be embedded, but returned {}.",
                response.content.len()
            )));
        };

        let Value::Object(contents) = content.to_resource_contents(&uri, &resource.mime_type()) else {
            unreachable!("resource contents are an object");
        };
        Ok(Self::from(Content {
            body: Body::Embedded(contents),
            annotations: resource.annotations(),
            ..Content::text("")
        }))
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

    /// Embed every piece of text or binary content as a resource at `uri`. See
    /// [`Content::as_resource`].
    ///
    /// # Panics
    ///
    /// Panics for content other than text or binary contents.
    #[must_use]
    pub fn as_resource(mut self, uri: &str, mime_type: Option<&str>) -> Self {
        self.content = self
            .content
            .into_iter()
            .map(|content| content.as_resource(uri, mime_type))
            .collect();
        self
    }

    /// Set the annotations given on every piece of content and keep their others, as
    /// laravel/mcp's `annotations` argument does for an embedded resource, which keeps the
    /// resource's own:
    ///
    /// ```ignore
    /// let response = Response::embedded_resource(&DailyReport, &request).await?;
    /// Ok(response.merge_annotations(Annotations::new().priority(0.2)))
    /// ```
    #[must_use]
    pub fn merge_annotations(mut self, annotations: Annotations) -> Self {
        self.content = self
            .content
            .into_iter()
            .map(|content| content.merge_annotations(annotations.clone()))
            .collect();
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
