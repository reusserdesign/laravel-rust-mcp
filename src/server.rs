//! Servers: a named collection of tools, resources, and prompts.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::content::Icon;
use crate::prompt::ErasedPrompt;
use crate::resource::ErasedResource;
use crate::tool::ErasedTool;
use crate::tool_search::{ExecuteTools, SearchTools, ToolSearchLimits};
use crate::{BoxFuture, Prompt, Request, Resource, Response, Tool, ToolCall};

/// A check that runs before every tool call.
pub(crate) type SkillsFor =
    Arc<dyn Fn(Request) -> BoxFuture<'static, laravel::Result<Vec<crate::Skill>>> + Send + Sync>;
pub(crate) type AuthorizeTool = Arc<dyn Fn(ToolCall, Request) -> BoxFuture<'static, laravel::Result<()>> + Send + Sync>;

/// An MCP server: the tools, resources, and prompts one endpoint offers.
///
/// ```
/// use laravel_mcp::Server;
/// # use laravel_mcp::{Request, Response, Tool};
/// # struct CurrentWeatherTool;
/// # impl Tool for CurrentWeatherTool {
/// #     fn description(&self) -> String { String::new() }
/// #     async fn handle(&self, _: Request) -> laravel::Result<Response> { Ok(Response::text("")) }
/// # }
///
/// pub fn weather() -> Server {
///     Server::new("Weather Server")
///         .version("1.0.0")
///         .instructions("This server provides weather information and forecasts.")
///         .tool(CurrentWeatherTool)
/// }
/// ```
///
/// Tools, resources, and prompts are listed in the order they're added, which keeps listings
/// stable for clients that cache them.
#[derive(Clone)]
pub struct Server {
    pub(crate) inner: Arc<Inner>,
}

#[derive(Clone)]
pub(crate) struct Inner {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub website_url: Option<String>,
    pub instructions: Option<String>,
    pub icons: Vec<Icon>,
    pub tools: Vec<Arc<dyn ErasedTool>>,
    pub resources: Vec<Arc<dyn ErasedResource>>,
    pub prompts: Vec<Arc<dyn ErasedPrompt>>,
    pub page_size: usize,
    pub cache: Cacheable,
    pub method_cache: BTreeMap<String, Cacheable>,
    pub extensions: Map<String, Value>,
    pub authorize: Option<AuthorizeTool>,
    pub catalog: Vec<Arc<dyn ErasedTool>>,
    pub search_limits: ToolSearchLimits,
    pub has_apps: bool,
    pub skills: Vec<crate::Skill>,
    pub skills_for: Option<SkillsFor>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("name", &self.inner.name)
            .field("version", &self.inner.version)
            .field(
                "tools",
                &self.inner.tools.iter().map(|tool| tool.name()).collect::<Vec<_>>(),
            )
            .field(
                "resources",
                &self
                    .inner
                    .resources
                    .iter()
                    .map(|resource| resource.uri())
                    .collect::<Vec<_>>(),
            )
            .field(
                "prompts",
                &self
                    .inner
                    .prompts
                    .iter()
                    .map(|prompt| prompt.name())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Server {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                name: name.into(),
                version: "0.0.1".into(),
                title: None,
                description: None,
                website_url: None,
                instructions: None,
                icons: Vec::new(),
                tools: Vec::new(),
                resources: Vec::new(),
                prompts: Vec::new(),
                page_size: 50,
                cache: Cacheable::default(),
                method_cache: BTreeMap::new(),
                extensions: Map::new(),
                authorize: None,
                catalog: Vec::new(),
                search_limits: ToolSearchLimits::default(),
                has_apps: false,
                skills: Vec::new(),
                skills_for: None,
            }),
        }
    }

    fn with(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        change(Arc::make_mut(&mut self.inner));
        self
    }

    #[must_use]
    pub fn version(self, version: impl Into<String>) -> Self {
        self.with(|inner| inner.version = version.into())
    }

    /// The name clients show, if it differs from the server's name.
    #[must_use]
    pub fn title(self, title: impl Into<String>) -> Self {
        self.with(|inner| inner.title = Some(title.into()))
    }

    #[must_use]
    pub fn description(self, description: impl Into<String>) -> Self {
        self.with(|inner| inner.description = Some(description.into()))
    }

    #[must_use]
    pub fn website_url(self, url: impl Into<String>) -> Self {
        self.with(|inner| inner.website_url = Some(url.into()))
    }

    /// Guidance clients may add to the model's system prompt: where to start, and in what order
    /// to call things. Don't repeat the tools' descriptions.
    #[must_use]
    pub fn instructions(self, instructions: impl Into<String>) -> Self {
        self.with(|inner| inner.instructions = Some(instructions.into()))
    }

    /// Add an icon. Clients pick the first one they can show, so put a square PNG first.
    #[must_use]
    pub fn icon(self, icon: Icon) -> Self {
        self.with(|inner| inner.icons.push(icon))
    }

    /// Offer a tool.
    ///
    /// # Panics
    ///
    /// Panics when the server already has a tool by the same name.
    #[must_use]
    pub fn tool(self, tool: impl Tool) -> Self {
        let tool: Arc<dyn ErasedTool> = Arc::new(tool);
        self.assert_new_tool(&tool.name());
        self.with(|inner| inner.tools.push(tool))
    }

    /// Offer a tool through the searchable catalog rather than listing it. A server with catalog
    /// tools lists `search_tools`, which finds them by name, description, and input schema, and
    /// `execute_tools`, which calls them. The catalog keeps a server with many tools from filling
    /// the model's context; `should_register` and [`authorize_tools`](Self::authorize_tools) still
    /// apply to each catalog tool.
    ///
    /// # Panics
    ///
    /// Panics when the server already has a tool by the same name.
    #[must_use]
    pub fn searchable_tool(self, tool: impl Tool) -> Self {
        let tool: Arc<dyn ErasedTool> = Arc::new(tool);
        self.assert_new_tool(&tool.name());
        self.with(|inner| inner.catalog.push(tool))
    }

    /// How many calls one `execute_tools` call may make, and how large the catalog tools'
    /// output may be.
    #[must_use]
    pub fn tool_search_limits(self, limits: ToolSearchLimits) -> Self {
        self.with(|inner| {
            inner.search_limits = ToolSearchLimits {
                max_tool_calls: limits.max_tool_calls.max(1),
                max_output_bytes: limits.max_output_bytes.max(256),
            };
        })
    }

    fn assert_new_tool(&self, name: &str) {
        let taken = self
            .inner
            .tools
            .iter()
            .chain(&self.inner.catalog)
            .any(|tool| tool.name() == name)
            || (name == "search_tools" || name == "execute_tools");
        assert!(
            !taken,
            "the MCP server `{}` already has a tool named `{name}`",
            self.inner.name
        );
    }

    /// The tools a client may list and call directly: the server's own, and the catalog's two
    /// when it has catalog tools.
    pub(crate) fn listed_tools(&self) -> Vec<Arc<dyn ErasedTool>> {
        let mut tools = self.inner.tools.clone();
        if !self.inner.catalog.is_empty() {
            tools.push(Arc::new(SearchTools { server: self.clone() }));
            tools.push(Arc::new(ExecuteTools { server: self.clone() }));
        }
        tools
    }

    /// Run a tool, after the server's authorization check, turning a failure into a tool error.
    pub(crate) async fn invoke(&self, tool: Arc<dyn ErasedTool>, request: Request) -> Response {
        if let Some(authorize) = &self.inner.authorize {
            let tool_call = ToolCall {
                name: tool.name(),
                annotations: tool.annotations(),
            };
            if let Err(error) = authorize(tool_call, request.clone()).await {
                return Response::error(crate::dispatch::tool_error_message(error));
            }
        }

        match tool.call(request).await {
            Ok(response) => response,
            Err(error) => Response::error(crate::dispatch::tool_error_message(error)),
        }
    }

    /// Offer a resource or resource template.
    #[must_use]
    pub fn resource(self, resource: impl Resource) -> Self {
        self.with(|inner| inner.resources.push(Arc::new(resource)))
    }

    /// Offer an [MCP App](crate::App): HTML that hosts render when a tool linked to it with
    /// [`Tool::app`](crate::Tool::app) is called. Registering one advertises the
    /// `io.modelcontextprotocol/ui` extension.
    #[must_use]
    pub fn app(self, app: impl crate::App) -> Self {
        self.with(|inner| {
            inner.resources.push(Arc::new(crate::app::AppResource(app)));
            inner.has_apps = true;
        })
    }

    /// Offer an [agent skill](crate::Skill) through the MCP Skills extension: clients find it
    /// with `skills/list` and read its files with `resources/read`. Registering one advertises the
    /// `io.modelcontextprotocol/skills` extension.
    ///
    /// # Panics
    ///
    /// Panics when the server already has a skill at the same URI.
    #[must_use]
    pub fn skill(self, skill: crate::Skill) -> Self {
        let uri = skill.uri();
        assert!(
            !self.inner.skills.iter().any(|existing| existing.uri() == uri),
            "the MCP server `{}` already has a skill at `{uri}`",
            self.inner.name
        );
        self.with(|inner| inner.skills.push(skill))
    }

    /// Offer skills built for each request, such as ones kept in a database or written for the
    /// caller, as laravel/mcp's `Server::boot()` adds them with `Skill::make`. `skills` runs
    /// whenever skills are listed or read, alongside the skills added with [`skill`](Self::skill).
    /// An error is reported, and the caller gets the added skills alone. Setting it advertises
    /// the `io.modelcontextprotocol/skills` extension.
    ///
    /// ```ignore
    /// Server::new("Docs").skills_for(|request: Request| async move {
    ///     let stored = StoredSkill::for_user(&request).await?;
    ///     Ok(stored.into_iter().map(|s| Skill::new(s.name, s.description, s.body)).collect())
    /// })
    /// ```
    #[must_use]
    pub fn skills_for<F, Fut>(self, skills: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = laravel::Result<Vec<crate::Skill>>> + Send + 'static,
    {
        let skills: SkillsFor = Arc::new(move |request| Box::pin(skills(request)));
        self.with(|inner| inner.skills_for = Some(skills))
    }

    /// Whether the server offers skills: added ones, or ones it builds for each request.
    pub(crate) fn has_skills(&self) -> bool {
        !self.inner.skills.is_empty() || self.inner.skills_for.is_some()
    }

    /// The added skills and the ones [`skills_for`](Self::skills_for) builds for `request`.
    pub(crate) async fn skills(&self, request: &Request) -> Vec<crate::Skill> {
        let mut skills = self.inner.skills.clone();
        if let Some(build) = &self.inner.skills_for {
            match build(request.clone()).await {
                Ok(built) => skills.extend(built),
                Err(error) => laravel::report(error),
            }
        }
        skills
    }

    /// Offer a prompt.
    ///
    /// # Panics
    ///
    /// Panics when the server already has a prompt by the same name.
    #[must_use]
    pub fn prompt(self, prompt: impl Prompt) -> Self {
        let prompt: Arc<dyn ErasedPrompt> = Arc::new(prompt);
        let name = prompt.name();
        assert!(
            !self.inner.prompts.iter().any(|existing| existing.name() == name),
            "the MCP server `{}` already has a prompt named `{name}`",
            self.inner.name
        );
        self.with(|inner| inner.prompts.push(prompt))
    }

    /// How many tools, resources, or prompts one page of a listing holds. Defaults to 50.
    #[must_use]
    pub fn page_size(self, page_size: usize) -> Self {
        self.with(|inner| inner.page_size = page_size.max(1))
    }

    /// How long clients may cache discovery, listings, and resource reads. Defaults to private,
    /// for zero milliseconds.
    #[must_use]
    pub fn cache(self, cacheable: Cacheable) -> Self {
        self.with(|inner| inner.cache = cacheable)
    }

    /// How long clients may cache one method's results, such as `tools/list`, over the server's
    /// default. A resource's own [`cache`](crate::Resource::cache) wins over both.
    #[must_use]
    pub fn cache_method(self, method: impl Into<String>, cacheable: Cacheable) -> Self {
        self.with(|inner| {
            inner.method_cache.insert(method.into(), cacheable);
        })
    }

    /// Advertise support for an extension, such as `io.modelcontextprotocol/ui`.
    #[must_use]
    pub fn extension(self, id: impl Into<String>, settings: Value) -> Self {
        self.with(|inner| {
            inner.extensions.insert(id.into(), settings);
        })
    }

    /// Check every tool call before the tool runs, such as for the scopes of the caller's access
    /// token. An `Err` refuses the call: the model sees its message in a tool error, as it would
    /// see the tool's own error, and the tool's `handle` never runs.
    ///
    /// ```ignore
    /// Server::new("App").authorize_tools(|tool, request| async move {
    ///     let Some(http) = request.http() else {
    ///         return Ok(()); // stdio: the developer's own machine
    ///     };
    ///     let scope = if tool.is_read_only() { "mcp:read" } else { "mcp:write" };
    ///     let token = passport::token(http).await?;
    ///     if !token.is_some_and(|token| token.can(scope)) {
    ///         return Err(laravel::abort_with(
    ///             403,
    ///             format!("The `{}` tool requires the `{scope}` scope. Reconnect and grant it.", tool.name),
    ///         ));
    ///     }
    ///     Ok(())
    /// })
    /// ```
    ///
    /// The check also runs over stdio, where [`Request::http`] is `None`, and in tests.
    #[must_use]
    pub fn authorize_tools<F, Fut>(self, authorize: F) -> Self
    where
        F: Fn(ToolCall, Request) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = laravel::Result<()>> + Send + 'static,
    {
        let authorize: AuthorizeTool = Arc::new(move |tool, request| Box::pin(authorize(tool, request)));
        self.with(|inner| inner.authorize = Some(authorize))
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The server as a client sees it, in `serverInfo`.
    pub(crate) fn implementation(&self) -> Value {
        let inner = &self.inner;
        let mut info = Map::new();
        info.insert("name".into(), inner.name.clone().into());
        info.insert("version".into(), inner.version.clone().into());
        if let Some(title) = &inner.title {
            info.insert("title".into(), title.clone().into());
        }
        if let Some(description) = &inner.description {
            info.insert("description".into(), description.clone().into());
        }
        if let Some(url) = &inner.website_url {
            info.insert("websiteUrl".into(), url.clone().into());
        }
        if !inner.icons.is_empty() {
            info.insert("icons".into(), inner.icons.iter().map(Icon::resolved).collect());
        }
        Value::Object(info)
    }

    pub(crate) fn capabilities(&self) -> Value {
        let mut capabilities = json!({
            "tools": { "listChanged": false },
            "resources": { "listChanged": false, "subscribe": false },
            "prompts": { "listChanged": false },
            "completions": {},
        });
        let mut extensions = self.inner.extensions.clone();
        if self.inner.has_apps {
            extensions
                .entry(crate::protocol::extension::UI)
                .or_insert_with(|| json!({}));
        }
        if self.has_skills() {
            extensions
                .entry(crate::protocol::extension::SKILLS)
                .or_insert_with(|| json!({}));
        }
        if !extensions.is_empty() {
            capabilities["extensions"] = Value::Object(extensions);
        }
        capabilities
    }

    /// The headers a tool's arguments are mirrored into, with the argument each carries.
    pub(crate) fn tool_headers(&self, name: &str) -> Vec<(String, String)> {
        self.inner
            .tools
            .iter()
            .chain(&self.inner.catalog)
            .find(|tool| tool.name() == name)
            .map(|tool| tool.schema().headers())
            .unwrap_or_default()
    }
}

/// Who may cache a result: only the same authorization context, or anyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheScope {
    #[default]
    Private,
    Public,
}

/// A hint for how long clients may cache a result, in milliseconds. Clients decide whether to
/// follow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cacheable {
    pub ttl_ms: u64,
    pub scope: CacheScope,
}

impl Cacheable {
    pub const fn new(ttl_ms: u64, scope: CacheScope) -> Self {
        Self { ttl_ms, scope }
    }

    /// Cacheable by anyone, such as a shared gateway, for results that don't depend on the user.
    pub const fn public(ttl_ms: u64) -> Self {
        Self::new(ttl_ms, CacheScope::Public)
    }

    /// Cacheable only within the same authorization context.
    pub const fn private(ttl_ms: u64) -> Self {
        Self::new(ttl_ms, CacheScope::Private)
    }

    pub(crate) fn to_fields(self) -> [(&'static str, Value); 2] {
        [("ttlMs", self.ttl_ms.into()), ("cacheScope", json!(self.scope))]
    }
}
