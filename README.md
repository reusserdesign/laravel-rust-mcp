# MCP for Laravel for Rust

[Model Context Protocol](https://modelcontextprotocol.io) servers for [Laravel for Rust](https://github.com/laravel/rust-framework), after [Laravel MCP](https://github.com/laravel/mcp), so AI clients such as Claude can use your application's tools, read its resources, and use its prompts.

Servers are served over Streamable HTTP, over stdio, or both. They speak protocol version `2026-07-28`, and clients of `2025-03-26` through `2025-11-25` connect with `initialize` and are served without sessions.

## Install

```toml
[dependencies]
laravel-mcp-server = "0.3"

[dev-dependencies]
laravel-mcp-server = { version = "0.3", features = ["testing"] }
```

The crate is imported as `laravel_mcp`.

## Servers

A `Server` collects tools, resources, and prompts:

```rust
// src/mcp.rs
use laravel_mcp::Server;

pub fn weather() -> Server {
    Server::new("Weather Server")
        .version("1.0.0")
        .instructions("Call `current-weather` before answering questions about today's weather.")
        .tool(CurrentWeatherTool)
        .resource(WeatherGuidelinesResource)
        .prompt(DescribeWeatherPrompt)
}
```

Register it with the `Mcp` provider. `web` and `web_with` serve it over HTTP at a path, outside the `web` middleware group, and `local` serves it over stdio as `mcp:start {handle}`:

```rust
// src/app.rs
laravel::Application::configure().with_providers(|providers| {
    providers.add(
        laravel_mcp::Mcp::new()
            .web_with("/mcp/weather", mcp::weather(), |route| {
                route.middleware((Throttle::per_minute(60), Authenticate::via::<ApiTokens>()));
            })
            .local("weather", mcp::weather()),
    );
})
```

To register the route yourself, call `laravel_mcp::web(route, "/mcp/weather", mcp::weather())`, which returns the route for middleware.

A server also takes a `title`, `description`, `website_url`, `icon`s, a listing `page_size`, cache hints with `cache` and `cache_method`, and `extension`s such as `io.modelcontextprotocol/ui`.

## Tools

```rust
use laravel_mcp::{JsonSchema, Request, Response, Tool, ToolAnnotations};

/// Advertised as `current-weather`, titled "Current Weather Tool".
pub struct CurrentWeatherTool;

impl Tool for CurrentWeatherTool {
    fn description(&self) -> String {
        "Fetches the current weather forecast for a specified location.".into()
    }

    fn schema(&self) -> JsonSchema {
        JsonSchema::object()
            .property("location", JsonSchema::string().description("The location to get the weather for.").required())
            .property("units", JsonSchema::string().one_of(["celsius", "fahrenheit"]).default("celsius"))
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::new().read_only()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let location = request.string("location").unwrap_or("nowhere");

        Ok(Response::text(format!("The weather in {location} is sunny.")))
    }
}
```

The name defaults to the kebab-cased type name without a `Tool` suffix, and the title to its words. A tool may also set an `output_schema`, `icons`, and `should_register`, to hide it from some requests.

An `Err` from `handle` becomes a result with `isError` set, so the model sees what went wrong: validation errors list every message, `4xx` errors such as `laravel::abort_with(404, "…")` show their message, and other errors show a generic message unless `APP_DEBUG` is on.

### Requests

`Request` reads arguments with `string`, `integer`, `number`, `boolean`, `array`, `get` and `filled`, or deserializes them all with `parse`. `validate` takes Laravel validation `Rules`. `user` and `authenticated` return the signed-in user, `http` the HTTP request (`None` over stdio), `client_supports` checks a client capability, and `client_supports_extension` an extension by its identifier, such as `protocol::extension::UI`.

Long calls can report progress with `request.progress(...)` or send any notification with `request.notify(...)`. Over HTTP, the call then answers with a server-sent event stream instead of JSON.

### Responses

`Response::text`, `error`, `json`, `structured`, `image`, `audio`, `blob`, `resource_link` and `many` build results, and `and`, `with_structured_content` and `with_meta` add to them.

To give the client a resource's contents inline, with no `resources/read`, embed it. `embedded_resource` reads one of your resources (in a tool or prompt: a resource that answers with an embedded resource fails its read, as upstream), and `embedded_resource_with` a resource template at the URI its variables give; `as_resource` embeds text or binary contents of your own under a URI:

```rust
Ok(Response::embedded_resource(&BrandGuidelinesResource, &request)
    .await?
    .and(Response::embedded_resource_with(&UserFileResource, json!({ "user_id": 42, "file_id": "notes.md" }), &request).await?)
    .and(Response::text(markdown).as_resource("file:///notes/standup.md", Some("text/markdown"))))
```

An embedded resource keeps its own annotations. `merge_annotations` sets the ones you give and keeps the rest, as upstream's `annotations` argument does: `response.merge_annotations(Annotations::new().priority(0.9))`.

## Resources

```rust
use laravel_mcp::{Request, Resource, Response};

pub struct WeatherGuidelinesResource;

impl Resource for WeatherGuidelinesResource {
    fn description(&self) -> String {
        "Guidelines for using the weather tools.".into()
    }

    fn uri(&self) -> String {
        "weather://resources/guidelines".into()
    }

    fn mime_type(&self) -> String {
        "text/markdown".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("# Weather guidelines\n..."))
    }
}
```

A resource with a `uri_template`, such as `UriTemplate::new("file://users/{user_id}/files/{file_id}")`, answers every URI the template matches, and its variables are the request's arguments. Its `complete` suggests values for a variable as the user types. Resources may also set `annotations`, a `size`, and a `cache` hint.

## Prompts

```rust
use laravel::validation::{Rule, Rules};
use laravel_mcp::{Argument, Content, Prompt, Request, Response};

pub struct DescribeWeatherPrompt;

impl Prompt for DescribeWeatherPrompt {
    fn description(&self) -> String {
        "Explains the weather for a location in a given tone.".into()
    }

    fn arguments(&self) -> Vec<Argument> {
        vec![Argument::new("tone", "The tone to use, such as formal or humorous.").required()]
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        request.validate(Rules::new().field("tone", [Rule::required(), Rule::max_length(50)])).await?;
        let tone = request.string("tone").unwrap_or_default();

        Ok(Response::many([
            Content::text(format!("You are a weather assistant. Answer in a {tone} tone.")).as_assistant(),
            Content::text("What is the weather like in New York City?"),
        ]))
    }
}
```

## Tool search

A server with many tools can keep some out of its tool list. Tools added with `searchable_tool` are found through `search_tools`, which searches their names, descriptions, and input schemas, and called through `execute_tools`. `should_register` and `authorize_tools` still apply to each one.

```rust
Server::new("Weather Server")
    .tool(CurrentWeatherTool)
    .searchable_tool(HistoricalWeatherTool)
    .searchable_tool(WeatherAlertsTool)
    .tool_search_limits(ToolSearchLimits { max_tool_calls: 25, max_output_bytes: 65_536 })
```

## Apps

[MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview) are HTML that hosts render in a sandboxed frame when a linked tool is called. An `App` is served as a `ui://` resource with its Content Security Policy, permissions, and Claude sandbox domain, and `page()` builds a document that loads the client SDK, so its scripts can call `createMcpApp`:

```rust
pub struct WeatherDashboardApp;

impl App for WeatherDashboardApp {
    fn description(&self) -> String {
        "An interactive weather dashboard.".into()
    }

    fn meta(&self) -> AppMeta {
        AppMeta::new().connect_domains(["https://api.weather.com"]).libraries([Library::Tailwind])
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(self
            .page()
            .head(r#"<script type="module">createMcpApp(async (app) => { /* ... */ });</script>"#)
            .body(r#"<div id="app"></div>"#)
            .into())
    }
}
```

Register it with `Server::app(WeatherDashboardApp)`, and link a tool with `fn app(&self) -> Option<AppLink> { Some(AppLink::to(&WeatherDashboardApp)) }`. Add `.visibility([Visibility::App])` for tools only the app's UI should call. Servers with apps advertise the `io.modelcontextprotocol/ui` extension.

## Skills

[Agent Skills](https://agentskills.io/specification) are served through the [MCP Skills extension](https://skills.extensions.modelcontextprotocol.io/specification/beta/skills): clients list them with `skills/list` and `skills/get`, and read their files with `resources/read`. A skill is a `SKILL.md`, whose frontmatter `name` matches its directory, and its supporting files:

```rust
Server::new("Project Server")
    .skill(Skill::from_files(
        "release-checklist",
        [
            ("SKILL.md", include_str!("../resources/skills/release-checklist/SKILL.md")),
            ("references/checklist.md", include_str!("../resources/skills/release-checklist/references/checklist.md")),
        ],
    ))
    .skill(Skill::from_directory("resources/skills/house-style").under("engineering").when(|request| async move {
        request.user::<User>().await.ok().flatten().is_some()
    }))
```

`from_files` embeds the files in the binary; `from_directory` reads them when the server is built, skipping dotfiles and symbolic links.

Skills stored elsewhere, such as in a database, are built from their contents with `Skill::new`, which writes the `SKILL.md` frontmatter from the name and description and adds the instructions as its body:

```rust
Skill::new("deploy", "Deploy the app to staging, then production.", "# Deploy")
    .file("references/steps.md", "1. Run the tests.\n2. Ship it.\n")
```

For skills that change while the server runs, or differ by caller, `skills_for` builds them for each request, as upstream's `Server::boot()` does:

```rust
Server::new("Docs").skills_for(|request: Request| async move {
    let stored = StoredSkill::for_user(&request).await?;
    Ok(stored.into_iter().map(|skill| Skill::new(skill.name, skill.description, skill.body)).collect())
})
```

## Client

`Client` connects to other MCP servers, whether yours or a third party's. It asks for `server/discover` and falls back to `initialize` for older servers:

```rust
let github = Client::web("https://api.githubcopilot.com/mcp/").with_token(token);

for tool in github.tools(None).await? {
    println!("{}: {}", tool.name, tool.description);
}

let result = github.call_tool("list_issues", json!({ "owner": "laravel", "repo": "framework" })).await?;
println!("{}", result.text());
```

`Client::local("php", ["artisan", "mcp:start", "weather"])` runs a server as a process over stdio, and `Client::in_process(server)` calls one of your servers without a transport. Prompts and resources work the same way, through `prompts`, `get_prompt`, `resources`, and `read_resource`. Use `with_token_using` to resolve a token per call, such as the signed-in user's.

Name clients on the provider to get them anywhere with `laravel_mcp::client`:

```rust
Mcp::new().client("github", || Client::web("https://api.githubcopilot.com/mcp/").with_token(token()));

let client = laravel_mcp::client("github").await?;
```

## Authentication

Authenticate web servers with the application's own middleware, such as `Authenticate::via::<G>()` with a bearer token request guard. A guest gets a `401`, whatever order their client lists its `Accept` types in.

To have clients get tokens from an OAuth authorization server, set `MCP_AUTHORIZATION_SERVERS`. The provider then serves the protected resource metadata (RFC 9728) MCP clients look for, at `/.well-known/oauth-protected-resource` and `/.well-known/oauth-protected-resource/{path}`.

To check each tool call before it runs, such as for the scopes of the caller's token, use `authorize_tools`. An `Err` refuses the call, and the model sees its message:

```rust
Server::new("App").authorize_tools(|tool, request| async move {
    let Some(http) = request.http() else {
        return Ok(()); // stdio: the developer's own machine
    };
    let scope = if tool.is_read_only() { "mcp:read" } else { "mcp:write" };
    if !token_can(http, scope).await? {
        return Err(laravel::abort_with(403, format!("The `{}` tool requires the `{scope}` scope.", tool.name)));
    }
    Ok(())
})
```

## Configuration

| Variable | Default | |
| --- | --- | --- |
| `MCP_ALLOWED_ORIGINS` | none | Origins whose web pages may call the MCP endpoints, besides the application's own. `*` allows any. Others get a `403`, which guards local servers from DNS rebinding. |
| `MCP_AUTHORIZATION_SERVERS` | none | OAuth authorization servers that issue tokens for the MCP endpoints. Setting it publishes protected resource metadata. |
| `MCP_SCOPES` | none | The scopes the protected resource metadata advertises. |

Lists are separated by commas or spaces.

## Commands

| Command | |
| --- | --- |
| `mcp:start {handle}` | Serve a local server over stdin and stdout. MCP clients run this for you. |
| `mcp:inspector {handle-or-path}` | Open the [MCP Inspector](https://github.com/modelcontextprotocol/inspector) for a local server, or a web server at a path such as `/mcp/weather`. Needs `npx`. |
| `make:mcp-server {Name}` | Create a server in `src/mcp/servers`. |
| `make:mcp-tool {Name}` | Create a tool in `src/mcp/tools`. |
| `make:mcp-resource {Name}` | Create a resource in `src/mcp/resources`. |
| `make:mcp-prompt {Name}` | Create a prompt in `src/mcp/prompts`. |
| `make:mcp-app {Name}` | Create an app in `src/mcp/apps`. |
| `make:mcp-skill {name}` | Create a `SKILL.md` in `resources/skills/{name}`. |

The `make:mcp-*` commands declare the new module in `src/mcp`, and never overwrite a file.

## Testing

With the `testing` feature, `Server::test` calls tools, resources, and prompts through the server as a client would:

```rust
#[laravel::test]
async fn the_weather_tool_reports_the_weather() {
    mcp::weather()
        .test()
        .tool(CurrentWeatherTool, json!({ "location": "New York City" }))
        .await
        .assert_ok()
        .assert_see("New York City");
}
```

Call `acting_as(&user)` or `with_client_capabilities(...)` before the call. Responses assert errors, text, structured content, notifications, and progress, and `tools()`, `resources()` and `prompts()` assert what's registered.

Run the package's own tests with:

```shell
cargo test --all-features
```

## License

MIT. See [LICENSE](LICENSE). The MCP Apps client SDK in `resources/js/mcp-app-sdk.js` is from [Laravel MCP](https://github.com/laravel/mcp), also MIT.
