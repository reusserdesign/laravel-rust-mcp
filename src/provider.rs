//! The package's service provider, where an application registers its MCP servers.

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;
use laravel::routing::Route;
use serde_json::{Value, json};

use crate::console::{Inspector, Start};
use crate::generators::{MakeApp, MakePrompt, MakeResource, MakeServer, MakeSkill, MakeTool};
use crate::{Client, McpConfig, Server};

type Configure = Arc<dyn Fn(&mut Route) + Send + Sync>;

/// The MCP service provider, and the list of servers it registers: web servers answer POST
/// requests at a path, and local servers run over stdio with `mcp:start {handle}`.
///
/// ```ignore
/// use laravel::auth::Authenticate;
/// use laravel::http::middleware::Throttle;
///
/// laravel::Application::configure().with_providers(|providers| {
///     providers.add(
///         laravel_mcp::Mcp::new()
///             .web_with("/mcp/weather", mcp::weather(), |route| {
///                 route.middleware((Throttle::per_minute(60), Authenticate::via::<ApiTokens>()));
///             })
///             .local("weather", mcp::weather()),
///     );
/// })
/// ```
#[derive(Clone, Default)]
pub struct Mcp {
    web: Vec<(String, Server, Option<Configure>)>,
    local: BTreeMap<String, Server>,
    clients: BTreeMap<String, ClientFactory>,
}

type ClientFactory = Arc<dyn Fn() -> Client + Send + Sync>;

impl std::fmt::Debug for Mcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mcp")
            .field(
                "web",
                &self
                    .web
                    .iter()
                    .map(|(path, server, _)| (path, server.name()))
                    .collect::<Vec<_>>(),
            )
            .field("local", &self.local.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Mcp {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Serve `server` over HTTP at `path`, outside the `web` middleware group.
    #[must_use]
    pub fn web(mut self, path: impl Into<String>, server: Server) -> Self {
        self.web.push((path.into(), server, None));
        self
    }

    /// Serve `server` over HTTP at `path`, and configure its route, such as with authentication
    /// and rate limiting middleware.
    #[must_use]
    pub fn web_with(
        mut self,
        path: impl Into<String>,
        server: Server,
        configure: impl Fn(&mut Route) + Send + Sync + 'static,
    ) -> Self {
        self.web.push((path.into(), server, Some(Arc::new(configure))));
        self
    }

    /// Serve `server` over stdio as `mcp:start {handle}`, for clients that start it as a
    /// subprocess, such as coding agents on a developer's machine.
    #[must_use]
    pub fn local(mut self, handle: impl Into<String>, server: Server) -> Self {
        self.local.insert(handle.into(), server);
        self
    }

    /// Name a client for another MCP server, to get anywhere in the application with
    /// [`client`](crate::client). The factory runs each time the client is asked for, so a token
    /// resolved with `with_token_using` is the current user's.
    #[must_use]
    pub fn client(mut self, name: impl Into<String>, factory: impl Fn() -> Client + Send + Sync + 'static) -> Self {
        self.clients.insert(name.into(), Arc::new(factory));
        self
    }
}

/// The servers registered with the provider, by where they're served.
#[derive(Debug, Clone, Default)]
pub struct Servers {
    /// Web servers, by path.
    pub web: BTreeMap<String, Server>,
    /// Local servers, by handle.
    pub local: BTreeMap<String, Server>,
}

/// The named clients registered with the provider.
#[derive(Clone, Default)]
pub struct Clients(BTreeMap<String, ClientFactory>);

impl std::fmt::Debug for Clients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

impl Clients {
    /// A new client by the name it was registered under.
    pub fn get(&self, name: &str) -> Option<Client> {
        self.0.get(name).map(|factory| factory())
    }
}

/// A new client by the name [`Mcp::client`] registered it under.
///
/// ```ignore
/// let tools = laravel_mcp::client("github").await?.tools(None).await?;
/// ```
///
/// # Errors
///
/// Fails when no client is registered by that name.
pub async fn client(name: &str) -> laravel::Result<Client> {
    let clients = laravel::resolve::<Clients>().await?;
    clients
        .get(name)
        .ok_or_else(|| laravel::Error::msg(format!("No MCP client is registered as `{name}`.")))
}

impl ServiceProvider for Mcp {
    fn config(&self, config: &mut Config, env: &Env) {
        config.set(McpConfig::from_env(env));
    }

    fn register(&self, app: &mut Registrar) {
        let protected = !app.config().section::<McpConfig>().authorization_servers.is_empty();

        app.instance(Clients(self.clients.clone()));
        app.instance(Servers {
            web: self
                .web
                .iter()
                .map(|(path, server, _)| (path.clone(), server.clone()))
                .collect(),
            local: self.local.clone(),
        });
        app.commands().add::<Start>();
        app.commands().add::<Inspector>();
        app.commands().add::<MakeServer>();
        app.commands().add::<MakeTool>();
        app.commands().add::<MakeResource>();
        app.commands().add::<MakePrompt>();
        app.commands().add::<MakeApp>();
        app.commands().add::<MakeSkill>();

        let web = self.web.clone();
        app.routing().routes(move |route| {
            for (path, server, configure) in web {
                let registered = crate::web(route, &path, server);
                if let Some(configure) = configure {
                    configure(registered);
                }
            }
        });

        if protected {
            let paths: Vec<String> = self.web.iter().map(|(path, _, _)| path.clone()).collect();
            app.routing().routes(move |route| {
                route.get("/.well-known/oauth-protected-resource", async || {
                    Json(protected_resource_metadata("/"))
                });
                for path in paths {
                    let metadata_path =
                        format!("/.well-known/oauth-protected-resource/{}", path.trim_start_matches('/'));
                    route.get(&metadata_path, move || {
                        let path = path.clone();
                        async move { Json(protected_resource_metadata(&path)) }
                    });
                }
            });
        }
    }
}

/// The [OAuth protected resource metadata](https://datatracker.ietf.org/doc/html/rfc9728) of
/// the MCP endpoint at `path`, which tells clients where to get access tokens for it.
fn protected_resource_metadata(path: &str) -> Value {
    let config = laravel::config();
    let mcp = config.section::<McpConfig>();

    let mut metadata = json!({
        "resource": crate::content::app_url(path).trim_end_matches('/'),
        "authorization_servers": mcp.authorization_servers,
        "bearer_methods_supported": ["header"],
        "resource_name": config.app.name,
    });
    if !mcp.scopes.is_empty() {
        metadata["scopes_supported"] = json!(mcp.scopes);
    }
    metadata
}
