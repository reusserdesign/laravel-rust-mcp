//! Tools: actions a model can take by calling them with arguments.

use std::future::Future;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::content::Icon;
use crate::naming::{headline, kebab_name, type_basename};
use crate::{BoxFuture, JsonSchema, Request, Response};

/// A tool a model can call.
///
/// ```
/// use laravel_mcp::{JsonSchema, Request, Response, Tool, ToolAnnotations};
///
/// /// Advertised as `current-weather`, titled "Current Weather Tool".
/// pub struct CurrentWeatherTool;
///
/// impl Tool for CurrentWeatherTool {
///     fn description(&self) -> String {
///         "Fetches the current weather forecast for a specified location.".into()
///     }
///
///     fn schema(&self) -> JsonSchema {
///         JsonSchema::object()
///             .property("location", JsonSchema::string().description("The location to get the weather for.").required())
///             .property("units", JsonSchema::string().one_of(["celsius", "fahrenheit"]).default("celsius"))
///     }
///
///     fn annotations(&self) -> ToolAnnotations {
///         ToolAnnotations::new().read_only()
///     }
///
///     async fn handle(&self, request: Request) -> laravel::Result<Response> {
///         let location = request.string("location").unwrap_or("nowhere");
///
///         Ok(Response::text(format!("The weather in {location} is sunny.")))
///     }
/// }
/// ```
///
/// Resolve the services a tool needs inside `handle` with `laravel::resolve::<T>()`, or hold
/// them in the tool's fields.
///
/// An `Err` from `handle` becomes a result with `isError` set, so the model sees what went wrong:
/// validation errors list every message, `4xx` errors such as `laravel::abort_with(404, "…")`
/// show their message, and other errors show a generic message unless `APP_DEBUG` is on.
pub trait Tool: Send + Sync + 'static {
    /// The name the tool is called by. Defaults to the kebab-cased type name without a `Tool`
    /// suffix: `CurrentWeatherTool` is `current-weather`.
    fn name(&self) -> String {
        kebab_name(type_basename::<Self>(), "Tool")
    }

    /// The title clients show. Defaults to the type name's words: "Current Weather Tool".
    fn title(&self) -> String {
        headline(type_basename::<Self>())
    }

    /// What the tool does and when to use it. Models choose tools by their descriptions.
    fn description(&self) -> String;

    /// The schema of the tool's arguments, which must be an object.
    fn schema(&self) -> JsonSchema {
        JsonSchema::object()
    }

    /// The schema of the tool's structured content, if it returns any.
    fn output_schema(&self) -> Option<JsonSchema> {
        None
    }

    /// Hints about the tool's behavior, such as whether it changes anything.
    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::default()
    }

    fn icons(&self) -> Vec<Icon> {
        Vec::new()
    }

    /// `_meta` to advertise with the tool.
    fn meta(&self) -> Option<Map<String, Value>> {
        None
    }

    /// The [app](crate::App) hosts render when the tool is called, and who may call the tool.
    fn app(&self) -> Option<crate::AppLink> {
        None
    }

    /// Whether to offer the tool for this request, such as only to subscribed users. A tool that
    /// isn't offered can't be called either.
    fn should_register(&self, request: &Request) -> impl Future<Output = bool> + Send {
        let _ = request;
        async { true }
    }

    /// Run the tool.
    fn handle(&self, request: Request) -> impl Future<Output = laravel::Result<Response>> + Send;
}

/// Hints about how a tool behaves. Clients may use them to decide whether to ask before calling
/// it; they're hints, not guarantees.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(rename = "readOnlyHint", skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(rename = "destructiveHint", skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
    #[serde(rename = "idempotentHint", skip_serializing_if = "Option::is_none")]
    pub idempotent: Option<bool>,
    #[serde(rename = "openWorldHint", skip_serializing_if = "Option::is_none")]
    pub open_world: Option<bool>,
}

impl ToolAnnotations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The tool doesn't change its environment.
    #[must_use]
    pub fn read_only(mut self) -> Self {
        self.read_only = Some(true);
        self
    }

    /// Whether the tool may destroy or overwrite data. Only meaningful for a tool that isn't
    /// read-only.
    #[must_use]
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = Some(destructive);
        self
    }

    /// Calling the tool again with the same arguments has no further effect.
    #[must_use]
    pub fn idempotent(mut self) -> Self {
        self.idempotent = Some(true);
        self
    }

    /// Whether the tool reaches outside the application, such as to the web.
    #[must_use]
    pub fn open_world(mut self, open_world: bool) -> Self {
        self.open_world = Some(open_world);
        self
    }
}

/// The tool a client is calling, as a server's [`authorize_tools`](crate::Server::authorize_tools)
/// check sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub annotations: ToolAnnotations,
}

impl ToolCall {
    /// Whether the tool says it doesn't change anything.
    pub fn is_read_only(&self) -> bool {
        self.annotations.read_only == Some(true)
    }
}

/// A tool behind a trait object.
pub(crate) trait ErasedTool: Send + Sync {
    fn name(&self) -> String;
    fn annotations(&self) -> ToolAnnotations;
    fn schema(&self) -> JsonSchema;
    fn definition(&self) -> Value;
    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool>;
    fn call(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>>;
}

impl<T: Tool> ErasedTool for T {
    fn name(&self) -> String {
        Tool::name(self)
    }

    fn annotations(&self) -> ToolAnnotations {
        Tool::annotations(self)
    }

    fn schema(&self) -> JsonSchema {
        Tool::schema(self)
    }

    fn definition(&self) -> Value {
        let title = Tool::title(self);
        let mut definition = Map::new();
        definition.insert("name".into(), Tool::name(self).into());
        definition.insert("title".into(), title.clone().into());
        definition.insert("description".into(), Tool::description(self).into());
        definition.insert("inputSchema".into(), input_schema(&Tool::schema(self)));
        if let Some(output) = self.output_schema() {
            definition.insert("outputSchema".into(), output.to_value());
        }

        let mut annotations = serde_json::to_value(self.annotations()).unwrap_or_default();
        if let Value::Object(annotations) = &mut annotations {
            annotations.insert("title".into(), title.into());
        }
        definition.insert("annotations".into(), annotations);

        let icons = self.icons();
        if !icons.is_empty() {
            definition.insert("icons".into(), icons.iter().map(Icon::resolved).collect());
        }
        let mut meta = self.meta().unwrap_or_default();
        if let Some(app) = self.app() {
            meta.insert("ui".into(), app.to_value());
        }
        if !meta.is_empty() {
            definition.insert("_meta".into(), Value::Object(meta));
        }
        Value::Object(definition)
    }

    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool> {
        Box::pin(Tool::should_register(self, request))
    }

    fn call(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>> {
        Box::pin(async move { self.handle(request).await })
    }
}

/// An input schema as tools must advertise it: an object, with `properties` even when empty.
fn input_schema(schema: &JsonSchema) -> Value {
    let mut schema = schema.to_value();
    if let Value::Object(object) = &mut schema {
        object.entry("type").or_insert_with(|| "object".into());
        object.entry("properties").or_insert_with(|| Value::Object(Map::new()));
    }
    schema
}
