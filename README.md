# MCP for Laravel for Rust

[Model Context Protocol](https://modelcontextprotocol.io) servers for [Laravel for Rust](https://github.com/laravel/rust-framework), after [Laravel MCP](https://github.com/laravel/mcp), so AI clients such as Claude can use your application's tools, read its resources, and use its prompts.

Servers are served over Streamable HTTP, over stdio, or both. They speak protocol version `2026-07-28`, and clients of `2025-03-26` through `2025-11-25` connect with `initialize` and are served without sessions.

## Install

```toml
[dependencies]
laravel-mcp = { git = "https://github.com/reusserdesign/laravel-rust-mcp", tag = "v0.1.0" }

[dev-dependencies]
laravel-mcp = { git = "https://github.com/reusserdesign/laravel-rust-mcp", tag = "v0.1.0", features = ["testing"] }
```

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

`Request` reads arguments with `string`, `integer`, `number`, `boolean`, `array`, `get` and `filled`, or deserializes them all with `parse`. `validate` takes Laravel validation `Rules`. `user` and `authenticated` return the signed-in user, `http` the HTTP request (`None` over stdio), and `client_supports` checks a client capability.

Long calls can report progress with `request.progress(...)` or send any notification with `request.notify(...)`. Over HTTP, the call then answers with a server-sent event stream instead of JSON.

### Responses

`Response::text`, `error`, `json`, `structured`, `image`, `audio`, `blob`, `resource_link` and `many` build results, and `and`, `with_structured_content` and `with_meta` add to them.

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

MIT. See [LICENSE](LICENSE).
