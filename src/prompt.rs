//! Prompts: reusable conversation templates a user can pick in their client.

use std::future::Future;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::content::Icon;
use crate::naming::{headline, kebab_name, type_basename};
use crate::{BoxFuture, Request, Response};

/// A prompt a user can choose in their client.
///
/// ```
/// use laravel_mcp::{Argument, Content, Prompt, Request, Response};
/// use laravel::validation::{Rule, Rules};
///
/// pub struct DescribeWeatherPrompt;
///
/// impl Prompt for DescribeWeatherPrompt {
///     fn description(&self) -> String {
///         "Explains the weather for a location in a given tone.".into()
///     }
///
///     fn arguments(&self) -> Vec<Argument> {
///         vec![Argument::new("tone", "The tone to use, such as formal or humorous.").required()]
///     }
///
///     async fn handle(&self, request: Request) -> laravel::Result<Response> {
///         request.validate(Rules::new().field("tone", [Rule::required(), Rule::max_length(50)])).await?;
///         let tone = request.string("tone").unwrap_or_default();
///
///         Ok(Response::many([
///             Content::text(format!("You are a weather assistant. Answer in a {tone} tone.")).as_assistant(),
///             Content::text("What is the weather like in New York City?"),
///         ]))
///     }
/// }
/// ```
pub trait Prompt: Send + Sync + 'static {
    /// Defaults to the kebab-cased type name without a `Prompt` suffix.
    fn name(&self) -> String {
        kebab_name(type_basename::<Self>(), "Prompt")
    }

    /// Defaults to the type name's words.
    fn title(&self) -> String {
        headline(type_basename::<Self>())
    }

    fn description(&self) -> String;

    /// The arguments the prompt is filled in with. Prompt arguments are always strings.
    fn arguments(&self) -> Vec<Argument> {
        Vec::new()
    }

    fn icons(&self) -> Vec<Icon> {
        Vec::new()
    }

    fn meta(&self) -> Option<Map<String, Value>> {
        None
    }

    fn should_register(&self, request: &Request) -> impl Future<Output = bool> + Send {
        let _ = request;
        async { true }
    }

    /// Suggestions for an argument as the user types it, for `completion/complete`.
    fn complete(
        &self,
        argument: &str,
        value: &str,
        context: &Map<String, Value>,
    ) -> impl Future<Output = Vec<String>> + Send {
        let _ = (argument, value, context);
        async { Vec::new() }
    }

    /// Build the prompt's messages.
    fn handle(&self, request: Request) -> impl Future<Output = laravel::Result<Response>> + Send;
}

/// An argument of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Argument {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub description: String,
    pub required: bool,
}

impl Argument {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: None,
            description: description.into(),
            required: false,
        }
    }

    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

pub(crate) trait ErasedPrompt: Send + Sync {
    fn name(&self) -> String;
    fn description(&self) -> String;
    fn definition(&self) -> Value;
    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool>;
    fn complete<'a>(
        &'a self,
        argument: &'a str,
        value: &'a str,
        context: &'a Map<String, Value>,
    ) -> BoxFuture<'a, Vec<String>>;
    fn get(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>>;
}

impl<T: Prompt> ErasedPrompt for T {
    fn name(&self) -> String {
        Prompt::name(self)
    }

    fn description(&self) -> String {
        Prompt::description(self)
    }

    fn definition(&self) -> Value {
        let mut definition = Map::new();
        definition.insert("name".into(), Prompt::name(self).into());
        definition.insert("title".into(), self.title().into());
        definition.insert("description".into(), Prompt::description(self).into());
        definition.insert(
            "arguments".into(),
            serde_json::to_value(self.arguments()).unwrap_or_default(),
        );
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
        Box::pin(Prompt::should_register(self, request))
    }

    fn complete<'a>(
        &'a self,
        argument: &'a str,
        value: &'a str,
        context: &'a Map<String, Value>,
    ) -> BoxFuture<'a, Vec<String>> {
        Box::pin(Prompt::complete(self, argument, value, context))
    }

    fn get(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>> {
        Box::pin(async move { self.handle(request).await })
    }
}
