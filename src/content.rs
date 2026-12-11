//! The pieces of content a response carries, and the metadata primitives describe themselves with.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Map, Value, json};

/// Who a prompt message or piece of content is meant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    User,
    Assistant,
}

/// Hints for the client about a resource or a piece of content.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audience: Vec<Role>,
    /// From `0.0`, entirely optional, to `1.0`, effectively required.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    /// An ISO 8601 timestamp, such as `2025-01-12T15:00:58Z`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

impl Annotations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn audience(mut self, audience: impl IntoIterator<Item = Role>) -> Self {
        self.audience = audience.into_iter().collect();
        self
    }

    #[must_use]
    pub fn priority(mut self, priority: f64) -> Self {
        self.priority = Some(priority.clamp(0.0, 1.0));
        self
    }

    #[must_use]
    pub fn last_modified(mut self, timestamp: impl Into<String>) -> Self {
        self.last_modified = Some(timestamp.into());
        self
    }

    /// These annotations with each one `over` sets replacing this one's, as laravel/mcp merges
    /// the annotations given when embedding a resource over the resource's own.
    #[must_use]
    pub fn merge(mut self, over: Self) -> Self {
        if !over.audience.is_empty() {
            self.audience = over.audience;
        }
        if over.priority.is_some() {
            self.priority = over.priority;
        }
        if over.last_modified.is_some() {
            self.last_modified = over.last_modified;
        }
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// Which background an icon is drawn for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IconTheme {
    Light,
    Dark,
}

/// An icon a client may show for a server, tool, resource, or prompt.
///
/// A path such as `mcp/icon.png` becomes a URL to the application's `public` directory. Put a
/// square PNG first: clients must support PNG and JPEG, and only some render SVG.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Icon {
    pub src: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<IconTheme>,
}

impl Icon {
    pub fn new(src: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            mime_type: None,
            sizes: Vec::new(),
            theme: None,
        }
    }

    #[must_use]
    pub fn mime_type(mut self, mime_type: impl Into<String>) -> Self {
        self.mime_type = Some(mime_type.into());
        self
    }

    /// Sizes such as `48x48`, or `any` for a scalable icon.
    #[must_use]
    pub fn sizes<S: Into<String>>(mut self, sizes: impl IntoIterator<Item = S>) -> Self {
        self.sizes = sizes.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn theme(mut self, theme: IconTheme) -> Self {
        self.theme = Some(theme);
        self
    }

    /// The icon with a relative `src` made absolute against the application's URL.
    pub(crate) fn resolved(&self) -> Value {
        let mut icon = self.clone();
        let is_absolute = icon.src.contains("://") || icon.src.starts_with("data:");
        if !is_absolute {
            icon.src = app_url(&icon.src);
        }
        serde_json::to_value(icon).unwrap_or(Value::Null)
    }
}

/// `path` under the application's URL, outside a request as well as inside one.
pub(crate) fn app_url(path: &str) -> String {
    let base = laravel::context::Context::current()
        .map(|_| laravel::config().app.url.clone())
        .unwrap_or_default();
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// A link to a resource, returned from a tool or a prompt.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResourceLink {
    pub uri: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub annotations: Annotations,
}

impl ResourceLink {
    pub fn new(uri: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            name: name.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub fn mime_type(mut self, mime_type: impl Into<String>) -> Self {
        self.mime_type = Some(mime_type.into());
        self
    }

    #[must_use]
    pub fn size(mut self, bytes: u64) -> Self {
        self.size = Some(bytes);
        self
    }

    #[must_use]
    pub fn annotations(mut self, annotations: Annotations) -> Self {
        self.annotations = annotations;
        self
    }
}

/// What a piece of content holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Body {
    Text(String),
    Image {
        data: Vec<u8>,
        mime_type: String,
    },
    Audio {
        data: Vec<u8>,
        mime_type: String,
    },
    /// Binary resource contents, which only resources may return.
    Blob {
        data: Vec<u8>,
        mime_type: Option<String>,
    },
    Link(ResourceLink),
    /// A resource's contents, embedded so the client needn't read it: its `uri`, `mimeType`, and
    /// `text` or `blob`.
    Embedded(Map<String, Value>),
}

/// One piece of a response: text, an image, audio, binary data, a resource link, or an embedded
/// resource.
///
/// Most handlers build content through [`Response`](crate::Response)'s constructors; use
/// `Content` to set metadata or a role on one piece of a response with several.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    pub(crate) body: Body,
    pub(crate) role: Role,
    pub(crate) annotations: Annotations,
    pub(crate) meta: Map<String, Value>,
}

impl Content {
    fn new(body: Body) -> Self {
        Self {
            body,
            role: Role::User,
            annotations: Annotations::default(),
            meta: Map::new(),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::new(Body::Text(text.into()))
    }

    /// Image bytes, sent base64-encoded.
    pub fn image(data: impl Into<Vec<u8>>, mime_type: impl Into<String>) -> Self {
        Self::new(Body::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        })
    }

    /// Audio bytes, sent base64-encoded.
    pub fn audio(data: impl Into<Vec<u8>>, mime_type: impl Into<String>) -> Self {
        Self::new(Body::Audio {
            data: data.into(),
            mime_type: mime_type.into(),
        })
    }

    /// Binary contents of a resource. The resource's MIME type applies unless one is given.
    pub fn blob(data: impl Into<Vec<u8>>) -> Self {
        Self::new(Body::Blob {
            data: data.into(),
            mime_type: None,
        })
    }

    pub fn resource_link(link: ResourceLink) -> Self {
        Self::new(Body::Link(link))
    }

    /// Embed text or binary contents as a resource at `uri`, so the client gets them inline with
    /// their URI and MIME type. The role, annotations, and `_meta` stay: the `_meta` moves onto
    /// the resource contents. To embed one of your [`Resource`](crate::Resource)s, use
    /// [`Response::embedded_resource`](crate::Response::embedded_resource).
    ///
    /// ```
    /// use laravel_mcp::Content;
    ///
    /// let notes = Content::text("# Standup").as_resource("file:///notes/standup.md", Some("text/markdown"));
    /// ```
    ///
    /// # Panics
    ///
    /// Panics for content other than text or binary contents.
    #[must_use]
    pub fn as_resource(mut self, uri: impl Into<String>, mime_type: Option<&str>) -> Self {
        let mut contents = Map::new();
        contents.insert("uri".into(), uri.into().into());
        let (key, value, own_mime_type) = match &self.body {
            Body::Text(text) => ("text", Value::String(text.clone()), None),
            Body::Blob { data, mime_type } => ("blob", STANDARD.encode(data).into(), mime_type.clone()),
            Body::Image { .. } => panic!("image content may not be embedded as a resource"),
            Body::Audio { .. } => panic!("audio content may not be embedded as a resource"),
            Body::Link(_) => panic!("resource link content may not be embedded as a resource"),
            Body::Embedded(_) => panic!("an embedded resource may not be embedded again"),
        };
        if let Some(mime_type) = mime_type.map(str::to_owned).or(own_mime_type) {
            contents.insert("mimeType".into(), mime_type.into());
        }
        contents.insert(key.into(), value);
        if !self.meta.is_empty() {
            contents.insert("_meta".into(), Value::Object(std::mem::take(&mut self.meta)));
        }
        self.body = Body::Embedded(contents);
        self
    }

    /// Mark a prompt message as the assistant's. Messages are the user's otherwise.
    #[must_use]
    pub fn as_assistant(mut self) -> Self {
        self.role = Role::Assistant;
        self
    }

    #[must_use]
    pub fn annotations(mut self, annotations: Annotations) -> Self {
        self.annotations = annotations;
        self
    }

    /// Set the annotations given and keep the content's others, such as an embedded
    /// resource's own. See [`Annotations::merge`].
    #[must_use]
    pub fn merge_annotations(mut self, annotations: Annotations) -> Self {
        self.annotations = std::mem::take(&mut self.annotations).merge(annotations);
        self
    }

    /// Set a `_meta` entry on this piece of content.
    #[must_use]
    pub fn with_meta(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.meta.insert(key.into(), value.into());
        self
    }

    /// Whether this is an embedded resource.
    pub(crate) fn is_embedded(&self) -> bool {
        matches!(self.body, Body::Embedded(_))
    }

    /// The text, if this is text.
    pub fn as_text(&self) -> Option<&str> {
        match &self.body {
            Body::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The content block a tool result or prompt message carries.
    pub(crate) fn to_block(&self) -> Value {
        let mut block = match &self.body {
            Body::Text(text) => json!({ "type": "text", "text": text }),
            Body::Image { data, mime_type } => {
                json!({ "type": "image", "data": STANDARD.encode(data), "mimeType": mime_type })
            }
            Body::Audio { data, mime_type } => {
                json!({ "type": "audio", "data": STANDARD.encode(data), "mimeType": mime_type })
            }
            Body::Blob { data, mime_type } => json!({
                "type": "resource",
                "resource": {
                    "uri": "",
                    "mimeType": mime_type.as_deref().unwrap_or("application/octet-stream"),
                    "blob": STANDARD.encode(data),
                },
            }),
            Body::Link(link) => link_block(link),
            Body::Embedded(contents) => json!({ "type": "resource", "resource": contents }),
        };
        self.decorate(&mut block);
        block
    }

    /// The contents of a resource read from `uri`.
    pub(crate) fn to_resource_contents(&self, uri: &str, mime_type: &str) -> Value {
        let mut contents = match &self.body {
            Body::Text(text) => json!({ "uri": uri, "mimeType": mime_type, "text": text }),
            Body::Image { data, mime_type } | Body::Audio { data, mime_type } => {
                json!({ "uri": uri, "mimeType": mime_type, "blob": STANDARD.encode(data) })
            }
            Body::Blob { data, mime_type: own } => json!({
                "uri": uri,
                "mimeType": own.as_deref().unwrap_or(mime_type),
                "blob": STANDARD.encode(data),
            }),
            Body::Link(link) => json!({ "uri": uri, "mimeType": mime_type, "text": link.uri }),
            Body::Embedded(contents) => {
                let mut contents = contents.clone();
                contents.insert("uri".into(), uri.into());
                contents.entry("mimeType").or_insert_with(|| mime_type.into());
                Value::Object(contents)
            }
        };
        if !self.meta.is_empty()
            && let Value::Object(contents) = &mut contents
        {
            contents.insert("_meta".into(), Value::Object(self.meta.clone()));
        }
        contents
    }

    fn decorate(&self, block: &mut Value) {
        let Value::Object(block) = block else { return };
        if !self.annotations.is_empty() {
            block.insert(
                "annotations".into(),
                serde_json::to_value(&self.annotations).unwrap_or_default(),
            );
        }
        if !self.meta.is_empty() {
            block.insert("_meta".into(), Value::Object(self.meta.clone()));
        }
    }
}

fn link_block(link: &ResourceLink) -> Value {
    let mut block = Map::new();
    block.insert("type".into(), "resource_link".into());
    block.insert("uri".into(), link.uri.clone().into());
    block.insert("name".into(), link.name.clone().into());
    if let Some(title) = &link.title {
        block.insert("title".into(), title.clone().into());
    }
    if let Some(description) = &link.description {
        block.insert("description".into(), description.clone().into());
    }
    if let Some(mime_type) = &link.mime_type {
        block.insert("mimeType".into(), mime_type.clone().into());
    }
    if let Some(size) = link.size {
        block.insert("size".into(), size.into());
    }
    if !link.annotations.is_empty() {
        block.insert(
            "annotations".into(),
            serde_json::to_value(&link.annotations).unwrap_or_default(),
        );
    }
    Value::Object(block)
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_embedded_under_a_uri() {
        let content = Content::text("# Standup")
            .as_resource("file:///notes/standup.md", Some("text/markdown"))
            .annotations(Annotations::new().audience([Role::Assistant]));

        assert_eq!(
            content.to_block(),
            json!({
                "type": "resource",
                "resource": { "uri": "file:///notes/standup.md", "mimeType": "text/markdown", "text": "# Standup" },
                "annotations": { "audience": ["assistant"] },
            })
        );
    }

    #[test]
    fn blobs_are_embedded_as_base64() {
        let content = Content::blob("raw-bytes").as_resource("file:///images/logo.png", Some("image/png"));

        assert_eq!(
            content.to_block()["resource"],
            json!({ "uri": "file:///images/logo.png", "mimeType": "image/png", "blob": STANDARD.encode("raw-bytes") })
        );
    }

    #[test]
    fn embedding_keeps_empty_text_the_role_and_the_meta() {
        let content = Content::text("")
            .as_assistant()
            .with_meta("source", "notes")
            .as_resource("file:///notes/empty.txt", None);

        assert_eq!(content.role, Role::Assistant);
        assert_eq!(
            content.to_block(),
            json!({
                "type": "resource",
                "resource": { "uri": "file:///notes/empty.txt", "text": "", "_meta": { "source": "notes" } },
            })
        );
    }

    #[test]
    #[should_panic(expected = "image content may not be embedded as a resource")]
    fn only_text_and_binary_contents_are_embedded() {
        let _ = Content::image("png-bytes", "image/png").as_resource("file:///images/logo.png", None);
    }
}
