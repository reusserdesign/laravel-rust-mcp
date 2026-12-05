//! [Model Context Protocol](https://modelcontextprotocol.io) servers for Laravel for Rust, so AI
//! clients such as Claude can use your application's tools, read its resources, and use its
//! prompts.
//!
//! A [`Server`] collects [`Tool`]s, [`Resource`]s, and [`Prompt`]s. The [`Mcp`] provider serves
//! it over Streamable HTTP at a path, over stdio as `mcp:start {handle}`, or both:
//!
//! ```ignore
//! // src/mcp.rs
//! use laravel_mcp::Server;
//!
//! pub fn weather() -> Server {
//!     Server::new("Weather Server")
//!         .version("1.0.0")
//!         .instructions("Call `current-weather` before answering questions about today's weather.")
//!         .tool(CurrentWeatherTool)
//!         .resource(WeatherGuidelinesResource)
//!         .prompt(DescribeWeatherPrompt)
//! }
//!
//! // src/app.rs
//! laravel::Application::configure().with_providers(|providers| {
//!     providers.add(
//!         laravel_mcp::Mcp::new()
//!             .web_with("/mcp/weather", mcp::weather(), |route| {
//!                 route.middleware(laravel::auth::Authenticate::via::<ApiTokens>());
//!             })
//!             .local("weather", mcp::weather()),
//!     );
//! })
//! ```
//!
//! The servers speak protocol version `2026-07-28`, which is stateless: every request carries its
//! version and the client's capabilities, and `server/discover` describes the server. Clients of
//! `2025-03-26` through `2025-11-25` connect with `initialize` and are served without sessions.
//!
//! On HTTP, a call answers with JSON, or with a server-sent event stream once it reports
//! progress through [`Request::progress`] or [`Request::notify`].
//!
//! Authenticate web servers with the application's own middleware, such as
//! `Authenticate::via::<G>()` with a bearer token [request guard], and read the user with
//! [`Request::user`]. To have clients get tokens from an OAuth authorization server, set
//! `MCP_AUTHORIZATION_SERVERS`, which publishes the protected resource metadata MCP clients look
//! for. See [`McpConfig`].
//!
//! With the `testing` feature, [`Server::test`] calls tools, resources, and prompts in tests.
//!
//! [request guard]: https://laravel.com/rust/docs/authentication

mod app;
mod client;
mod config;
mod console;
mod content;
mod dispatch;
mod generators;
mod http;
mod naming;
mod prompt;
pub mod protocol;
mod provider;
mod request;
mod resource;
mod response;
mod schema;
mod server;
mod skill;
mod stdio;
mod tool;
mod tool_search;
mod uri_template;

#[cfg(feature = "testing")]
pub mod testing;

pub use app::{APP_MIME_TYPE, App, AppLink, AppMeta, AppPage, Library, Permission, Visibility};
pub use client::{Client, ClientPrompt, ClientResource, ClientTool, PromptResult, ResourceReadResult, ToolResult};
pub use config::McpConfig;
pub use console::{Inspector, Start};
pub use content::{Annotations, Content, Icon, IconTheme, ResourceLink, Role};
pub use generators::{MakeApp, MakePrompt, MakeResource, MakeServer, MakeSkill, MakeTool};
pub use http::{AdvertiseProtectedResource, web};
pub use prompt::{Argument, Prompt};
pub use provider::{Clients, Mcp, Servers, client};
pub use request::Request;
pub use resource::Resource;
pub use response::Response;
pub use schema::JsonSchema;
pub use server::{CacheScope, Cacheable, Server};
pub use skill::Skill;
pub use stdio::serve_stdio;
pub use tool::{Tool, ToolAnnotations, ToolCall};
pub use tool_search::ToolSearchLimits;
pub use uri_template::UriTemplate;

pub(crate) type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
