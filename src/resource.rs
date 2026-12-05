//! Resources: data a client can read by URI, such as documents, records, or files.

use std::future::Future;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::content::{Annotations, Icon};
use crate::naming::{headline, kebab_name, type_basename};
use crate::{BoxFuture, Cacheable, Request, Response, UriTemplate};

/// A resource a client can read.
///
/// ```
/// use laravel_mcp::{Request, Resource, Response};
///
/// pub struct WeatherGuidelinesResource;
///
/// impl Resource for WeatherGuidelinesResource {
///     fn description(&self) -> String {
///         "Guidelines for using the weather tools.".into()
///     }
///
///     fn uri(&self) -> String {
///         "weather://resources/guidelines".into()
///     }
///
///     fn mime_type(&self) -> String {
///         "text/markdown".into()
///     }
///
///     async fn handle(&self, _request: Request) -> laravel::Result<Response> {
///         Ok(Response::text("# Weather guidelines\n..."))
///     }
/// }
/// ```
///
/// A resource with a [`uri_template`](Self::uri_template) answers every URI the template matches,
/// and its variables are the request's arguments:
///
/// ```
/// use laravel_mcp::{Request, Resource, Response, UriTemplate};
///
/// pub struct UserFileResource;
///
/// impl Resource for UserFileResource {
///     fn description(&self) -> String {
///         "A user's file, by user ID and file ID.".into()
///     }
///
///     fn uri_template(&self) -> Option<UriTemplate> {
///         Some(UriTemplate::new("file://users/{user_id}/files/{file_id}"))
///     }
///
///     async fn handle(&self, request: Request) -> laravel::Result<Response> {
///         let user = request.string("user_id").unwrap_or_default();
///         let file = request.string("file_id").unwrap_or_default();
///
///         Ok(Response::text(format!("File {file} of user {user}")))
///     }
/// }
/// ```
pub trait Resource: Send + Sync + 'static {
    /// Defaults to the kebab-cased type name without a `Resource` suffix.
    fn name(&self) -> String {
        kebab_name(type_basename::<Self>(), "Resource")
    }

    /// Defaults to the type name's words.
    fn title(&self) -> String {
        headline(type_basename::<Self>())
    }

    fn description(&self) -> String;

    /// The resource's URI. Defaults to `file://resources/{name}`.
    fn uri(&self) -> String {
        format!("file://resources/{}", self.name())
    }

    /// A template of the URIs the resource answers, which makes it a resource template.
    fn uri_template(&self) -> Option<UriTemplate> {
        None
    }

    /// Defaults to `text/plain`.
    fn mime_type(&self) -> String {
        "text/plain".into()
    }

    fn annotations(&self) -> Annotations {
        Annotations::default()
    }

    /// The size of the contents in bytes, if known, so clients can estimate context use.
    fn size(&self) -> Option<u64> {
        None
    }

    fn icons(&self) -> Vec<Icon> {
        Vec::new()
    }

    fn meta(&self) -> Option<Map<String, Value>> {
        None
    }

    /// How long clients may cache the resource's contents, over the server's default.
    fn cache(&self) -> Option<Cacheable> {
        None
    }

    fn should_register(&self, request: &Request) -> impl Future<Output = bool> + Send {
        let _ = request;
        async { true }
    }

    /// Suggestions for a template variable as the user types it, for `completion/complete`.
    fn complete(
        &self,
        argument: &str,
        value: &str,
        context: &Map<String, Value>,
    ) -> impl Future<Output = Vec<String>> + Send {
        let _ = (argument, value, context);
        async { Vec::new() }
    }

    /// Read the resource.
    fn handle(&self, request: Request) -> impl Future<Output = laravel::Result<Response>> + Send;
}

pub(crate) trait ErasedResource: Send + Sync {
    fn uri(&self) -> String;
    fn template(&self) -> Option<UriTemplate>;
    fn mime_type(&self) -> String;
    fn cache(&self) -> Option<Cacheable>;
    fn definition(&self) -> Value;
    /// `_meta` to set on each piece of the resource's contents when it's read.
    fn contents_meta(&self, request: &Request) -> Option<Value> {
        let _ = request;
        None
    }
    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool>;
    fn complete<'a>(
        &'a self,
        argument: &'a str,
        value: &'a str,
        context: &'a Map<String, Value>,
    ) -> BoxFuture<'a, Vec<String>>;
    fn read(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>>;
}

impl<T: Resource> ErasedResource for T {
    fn uri(&self) -> String {
        Resource::uri(self)
    }

    fn template(&self) -> Option<UriTemplate> {
        self.uri_template()
    }

    fn mime_type(&self) -> String {
        Resource::mime_type(self)
    }

    fn cache(&self) -> Option<Cacheable> {
        Resource::cache(self)
    }

    fn definition(&self) -> Value {
        let mut definition = Map::new();
        definition.insert("name".into(), self.name().into());
        definition.insert("title".into(), self.title().into());
        definition.insert("description".into(), self.description().into());
        match self.uri_template() {
            Some(template) => definition.insert("uriTemplate".into(), template.as_str().into()),
            None => definition.insert("uri".into(), Resource::uri(self).into()),
        };
        definition.insert("mimeType".into(), Resource::mime_type(self).into());

        let annotations = self.annotations();
        if !annotations.is_empty() {
            definition.insert(
                "annotations".into(),
                serde_json::to_value(annotations).unwrap_or_default(),
            );
        }
        if let Some(size) = self.size().filter(|_| self.uri_template().is_none()) {
            definition.insert("size".into(), size.into());
        }
        let icons = self.icons();
        if !icons.is_empty() {
            definition.insert("icons".into(), icons.iter().map(Icon::resolved).collect());
        }
        if let Some(meta) = self.meta() {
            definition.insert("_meta".into(), Value::Object(meta));
        }
        Value::Object(definition)
    }

    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool> {
        Box::pin(Resource::should_register(self, request))
    }

    fn complete<'a>(
        &'a self,
        argument: &'a str,
        value: &'a str,
        context: &'a Map<String, Value>,
    ) -> BoxFuture<'a, Vec<String>> {
        Box::pin(Resource::complete(self, argument, value, context))
    }

    fn read(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>> {
        Box::pin(async move { self.handle(request).await })
    }
}
