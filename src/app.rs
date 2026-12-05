//! [MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview): interactive HTML a tool
//! renders in a sandboxed iframe in hosts that support it, such as dashboards and forms.

use std::future::Future;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::content::Icon;
use crate::naming::{headline, kebab_name, type_basename};
use crate::resource::ErasedResource;
use crate::{BoxFuture, Cacheable, Request, Response, UriTemplate};

/// The extension hosts advertise for MCP Apps.
pub(crate) const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";

/// The MIME type of an app's HTML.
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// The client SDK app pages load, which gives `createMcpApp` to the page's scripts.
const SDK: &str = include_str!("../resources/js/mcp-app-sdk.js");

/// The domain suffix of Claude's sandboxed app frames.
const CLAUDE_DOMAIN_SUFFIX: &str = ".claudemcpcontent.com";

/// An app: a resource whose HTML a host renders when a linked tool is called.
///
/// ```
/// use laravel_mcp::{App, AppMeta, Library, Request, Response};
///
/// pub struct WeatherDashboardApp;
///
/// impl App for WeatherDashboardApp {
///     fn description(&self) -> String {
///         "An interactive weather dashboard.".into()
///     }
///
///     fn meta(&self) -> AppMeta {
///         AppMeta::new().connect_domains(["https://api.weather.com"]).libraries([Library::Tailwind])
///     }
///
///     async fn handle(&self, _request: Request) -> laravel::Result<Response> {
///         Ok(self
///             .page()
///             .head(r#"<script type="module">
///                 createMcpApp(async (app) => {
///                     const result = await app.callServerTool('get-weather-data', {});
///                     document.getElementById('output').textContent = result.content[0]?.text ?? '';
///                 });
///             </script>"#)
///             .body(r#"<p id="output" class="p-4"></p>"#)
///             .into())
///     }
/// }
/// ```
///
/// Register it with [`Server::app`](crate::Server::app), and link tools to it with
/// [`Tool::app`](crate::Tool::app).
pub trait App: Send + Sync + 'static {
    /// Defaults to the kebab-cased type name without an `App` suffix.
    fn name(&self) -> String {
        kebab_name(type_basename::<Self>(), "App")
    }

    /// Defaults to the type name's words.
    fn title(&self) -> String {
        headline(type_basename::<Self>())
    }

    fn description(&self) -> String;

    /// Defaults to `ui://resources/{name}`.
    fn uri(&self) -> String {
        format!("ui://resources/{}", self.name())
    }

    /// The frame's Content Security Policy, browser permissions, and libraries.
    fn meta(&self) -> AppMeta {
        AppMeta::new()
    }

    fn icons(&self) -> Vec<Icon> {
        Vec::new()
    }

    fn should_register(&self, request: &Request) -> impl Future<Output = bool> + Send {
        let _ = request;
        async { true }
    }

    /// A page with the app's title, the client SDK, and the scripts of its
    /// [`libraries`](AppMeta::libraries), to fill in and return from `handle`.
    fn page(&self) -> AppPage {
        AppPage::new(self.title()).libraries(self.meta().libraries)
    }

    /// The app's HTML, usually built with [`page`](Self::page).
    fn handle(&self, request: Request) -> impl Future<Output = laravel::Result<Response>> + Send;
}

/// Front-end libraries an app may load from a CDN. Their origins join the frame's CSP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Library {
    Tailwind,
    Alpine,
}

impl Library {
    fn domains(self) -> &'static [&'static str] {
        match self {
            Self::Tailwind => &["https://cdn.tailwindcss.com"],
            Self::Alpine => &["https://cdn.jsdelivr.net"],
        }
    }

    fn script_tags(self) -> &'static str {
        match self {
            Self::Tailwind => {
                "<script src=\"https://cdn.tailwindcss.com\"></script>\n<script>tailwind.config = { darkMode: ['selector', '[data-theme=\"dark\"]'] }</script>"
            }
            Self::Alpine => {
                "<style>[x-cloak] { display: none !important; }</style>\n<script defer src=\"https://cdn.jsdelivr.net/npm/alpinejs@3/dist/cdn.min.js\"></script>"
            }
        }
    }
}

/// Browser permissions an app's frame may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    Camera,
    Microphone,
    Geolocation,
    ClipboardWrite,
}

/// Who may call a tool linked to an app: the model, the app's own UI, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Model,
    App,
}

/// How a host frames an app: its Content Security Policy, browser permissions, sandbox domain,
/// and border.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMeta {
    connect_domains: Vec<String>,
    resource_domains: Vec<String>,
    frame_domains: Vec<String>,
    base_uri_domains: Vec<String>,
    permissions: Vec<Permission>,
    domain: Option<String>,
    prefers_border: Option<bool>,
    libraries: Vec<Library>,
}

impl Default for AppMeta {
    fn default() -> Self {
        Self {
            connect_domains: Vec::new(),
            resource_domains: Vec::new(),
            frame_domains: Vec::new(),
            base_uri_domains: Vec::new(),
            permissions: Vec::new(),
            domain: None,
            prefers_border: Some(true),
            libraries: Vec::new(),
        }
    }
}

fn strings<S: Into<String>>(values: impl IntoIterator<Item = S>) -> Vec<String> {
    values.into_iter().map(Into::into).collect()
}

impl AppMeta {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Origins the app may `fetch` from or open sockets to.
    #[must_use]
    pub fn connect_domains<S: Into<String>>(mut self, domains: impl IntoIterator<Item = S>) -> Self {
        self.connect_domains = strings(domains);
        self
    }

    /// Origins the app may load scripts, styles, images, and fonts from.
    #[must_use]
    pub fn resource_domains<S: Into<String>>(mut self, domains: impl IntoIterator<Item = S>) -> Self {
        self.resource_domains = strings(domains);
        self
    }

    /// Origins the app may embed in frames of its own.
    #[must_use]
    pub fn frame_domains<S: Into<String>>(mut self, domains: impl IntoIterator<Item = S>) -> Self {
        self.frame_domains = strings(domains);
        self
    }

    /// Origins the app's `<base>` element may point to.
    #[must_use]
    pub fn base_uri_domains<S: Into<String>>(mut self, domains: impl IntoIterator<Item = S>) -> Self {
        self.base_uri_domains = strings(domains);
        self
    }

    #[must_use]
    pub fn permissions(mut self, permissions: impl IntoIterator<Item = Permission>) -> Self {
        self.permissions = permissions.into_iter().collect();
        self
    }

    /// The sandbox origin the host serves the frame from. Defaults to the one Claude derives
    /// from the MCP endpoint's URL.
    #[must_use]
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    /// Whether the host should draw a border around the frame. Defaults to `true`.
    #[must_use]
    pub fn prefers_border(mut self, prefers_border: bool) -> Self {
        self.prefers_border = Some(prefers_border);
        self
    }

    /// Libraries the page loads from a CDN, whose origins join the CSP's resource domains.
    #[must_use]
    pub fn libraries(mut self, libraries: impl IntoIterator<Item = Library>) -> Self {
        self.libraries = libraries.into_iter().collect();
        self
    }

    /// The `_meta.ui` hosts read, with the sandbox domain derived from `endpoint` when the app
    /// doesn't name one.
    pub(crate) fn to_value(&self, endpoint: Option<&str>) -> Value {
        let mut resource_domains = self.resource_domains.clone();
        for library in &self.libraries {
            for domain in library.domains() {
                if !resource_domains.iter().any(|existing| existing == domain) {
                    resource_domains.push((*domain).to_owned());
                }
            }
        }

        let mut csp = Map::new();
        for (key, domains) in [
            ("connectDomains", &self.connect_domains),
            ("resourceDomains", &resource_domains),
            ("frameDomains", &self.frame_domains),
            ("baseUriDomains", &self.base_uri_domains),
        ] {
            if !domains.is_empty() {
                csp.insert(key.into(), json!(domains));
            }
        }

        let mut meta = Map::new();
        if !csp.is_empty() {
            meta.insert("csp".into(), Value::Object(csp));
        }
        if !self.permissions.is_empty() {
            let permissions: Map<String, Value> = self
                .permissions
                .iter()
                .map(|permission| (json!(permission).as_str().unwrap_or_default().to_owned(), json!({})))
                .collect();
            meta.insert("permissions".into(), Value::Object(permissions));
        }
        if let Some(domain) = self.domain.clone().or_else(|| endpoint.map(claude_domain)) {
            meta.insert("domain".into(), domain.into());
        }
        if let Some(prefers_border) = self.prefers_border {
            meta.insert("prefersBorder".into(), prefers_border.into());
        }
        Value::Object(meta)
    }
}

/// The sandbox domain Claude serves an app from: a hash of the MCP endpoint's URL.
fn claude_domain(endpoint: &str) -> String {
    let digest = Sha256::digest(endpoint.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}{CLAUDE_DOMAIN_SUFFIX}", &hex[..32])
}

/// A complete HTML document for an app: the client SDK, library scripts, your `<head>` additions,
/// and your body. Its scripts call `createMcpApp(async (app) => { … })` to talk to the host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct AppPage {
    title: String,
    head: String,
    body: String,
    body_attributes: String,
    libraries: Vec<Library>,
}

impl AppPage {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// HTML to add to the `<head>`, such as the script that calls `createMcpApp`.
    pub fn head(mut self, html: impl Into<String>) -> Self {
        self.head.push_str(&html.into());
        self
    }

    /// The page's body HTML.
    pub fn body(mut self, html: impl Into<String>) -> Self {
        self.body.push_str(&html.into());
        self
    }

    /// Attributes for the `<body>` element, such as `class="p-4"`.
    pub fn body_attributes(mut self, attributes: impl Into<String>) -> Self {
        self.body_attributes = attributes.into();
        self
    }

    pub fn libraries(mut self, libraries: impl IntoIterator<Item = Library>) -> Self {
        self.libraries = libraries.into_iter().collect();
        self
    }

    /// The document.
    pub fn render(&self) -> String {
        let title = if self.title.is_empty() {
            String::new()
        } else {
            format!("\n    <title>{}</title>", escape(&self.title))
        };
        let libraries = self
            .libraries
            .iter()
            .map(|library| library.script_tags())
            .collect::<Vec<_>>()
            .join("\n");
        let attributes = if self.body_attributes.is_empty() {
            String::new()
        } else {
            format!(" {}", self.body_attributes)
        };

        format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n    <meta charset=\"utf-8\">\n    <meta name=\"viewport\" \
             content=\"width=device-width, initial-scale=1\">{title}\n    <script>{SDK}</script>\n{libraries}\n{head}\n</head>\n<body{attributes}>\n{body}\n</body>\n</html>\n",
            head = self.head,
            body = self.body,
        )
    }
}

impl From<AppPage> for Response {
    fn from(page: AppPage) -> Self {
        Response::text(page.render())
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The app a tool renders, and who may call the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLink {
    pub resource_uri: String,
    pub visibility: Vec<Visibility>,
}

impl AppLink {
    /// Render `app` when the tool is called. Both the model and the app may call the tool.
    pub fn to(app: &impl App) -> Self {
        Self {
            resource_uri: app.uri(),
            visibility: vec![Visibility::Model, Visibility::App],
        }
    }

    /// Limit who may call the tool, such as `[Visibility::App]` for data the UI loads that the
    /// model shouldn't call.
    #[must_use]
    pub fn visibility(mut self, visibility: impl IntoIterator<Item = Visibility>) -> Self {
        self.visibility = visibility.into_iter().collect();
        self
    }

    pub(crate) fn to_value(&self) -> Value {
        json!({ "resourceUri": self.resource_uri, "visibility": self.visibility })
    }
}

/// The URL of the MCP endpoint a request arrived at, which Claude derives an app's domain from.
fn endpoint(request: &Request) -> Option<String> {
    let http = request.http()?;
    Some(http.url().split('?').next().unwrap_or_default().to_owned())
}

/// An app registered as a resource.
pub(crate) struct AppResource<T: App>(pub T);

impl<T: App> ErasedResource for AppResource<T> {
    fn uri(&self) -> String {
        self.0.uri()
    }

    fn template(&self) -> Option<UriTemplate> {
        None
    }

    fn mime_type(&self) -> String {
        APP_MIME_TYPE.into()
    }

    fn cache(&self) -> Option<Cacheable> {
        None
    }

    fn definition(&self) -> Value {
        let mut definition = Map::new();
        definition.insert("name".into(), self.0.name().into());
        definition.insert("title".into(), self.0.title().into());
        definition.insert("description".into(), self.0.description().into());
        definition.insert("uri".into(), self.0.uri().into());
        definition.insert("mimeType".into(), APP_MIME_TYPE.into());
        let icons = self.0.icons();
        if !icons.is_empty() {
            definition.insert("icons".into(), icons.iter().map(Icon::resolved).collect());
        }
        definition.insert("_meta".into(), json!({ "ui": self.0.meta().to_value(None) }));
        Value::Object(definition)
    }

    fn contents_meta(&self, request: &Request) -> Option<Value> {
        Some(json!({ "ui": self.0.meta().to_value(endpoint(request).as_deref()) }))
    }

    fn should_register<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, bool> {
        Box::pin(self.0.should_register(request))
    }

    fn complete<'a>(
        &'a self,
        _argument: &'a str,
        _value: &'a str,
        _context: &'a Map<String, Value>,
    ) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async { Vec::new() })
    }

    fn read(self: Arc<Self>, request: Request) -> BoxFuture<'static, laravel::Result<Response>> {
        Box::pin(async move { self.0.handle(request).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries_join_the_csp_and_the_domain_comes_from_the_endpoint() {
        let meta = AppMeta::new()
            .connect_domains(["https://api.weather.com"])
            .permissions([Permission::Geolocation, Permission::ClipboardWrite])
            .libraries([Library::Tailwind])
            .to_value(Some("https://app.test/mcp"));

        assert_eq!(meta["csp"]["connectDomains"], json!(["https://api.weather.com"]));
        assert_eq!(meta["csp"]["resourceDomains"], json!(["https://cdn.tailwindcss.com"]));
        assert_eq!(meta["permissions"], json!({ "geolocation": {}, "clipboardWrite": {} }));
        assert_eq!(meta["prefersBorder"], true);
        assert!(meta["domain"].as_str().unwrap().ends_with(".claudemcpcontent.com"));
        assert_eq!(meta["domain"].as_str().unwrap().len(), 32 + CLAUDE_DOMAIN_SUFFIX.len());
    }

    #[test]
    fn pages_load_the_sdk_and_libraries() {
        let html = AppPage::new("<Dashboard>")
            .libraries([Library::Alpine])
            .head("<script>createMcpApp(async () => {})</script>")
            .body("<div id=\"app\"></div>")
            .render();

        assert!(html.contains("<title>&lt;Dashboard&gt;</title>"));
        assert!(html.contains("window.createMcpApp"));
        assert!(html.contains("alpinejs@3"));
        assert!(html.contains("<div id=\"app\"></div>"));
    }
}
