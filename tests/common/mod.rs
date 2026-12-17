#![allow(dead_code)]

use laravel::auth::{Authenticatable, Authenticate, RequestGuard};
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::validation::{Rule, Rules};
use laravel_mcp::{
    Argument, Cacheable, Content, Icon, JsonSchema, Mcp, Prompt, Request, Resource, Response, Server, Tool,
    ToolAnnotations, UriTemplate,
};
use serde_json::{Map, Value, json};

pub const VERSION: &str = "2026-07-28";
pub const TOKEN: &str = "secret-token";

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_URL", "https://app.example.test"), ("APP_DEBUG", "false")])
        .with_services(|services| {
            services.instance(ApiTokens);
        })
        .with_providers(|providers| {
            providers.add(
                Mcp::new()
                    .web("/mcp/weather", weather())
                    .web_with("/mcp/private", weather(), |route| {
                        route.middleware(Authenticate::via::<ApiTokens>());
                    })
                    .local("weather", weather()),
            );
        })
}

pub fn create() -> Application {
    configure().create()
}

pub fn weather() -> Server {
    Server::new("Weather Server")
        .version("1.0.0")
        .instructions("Call `current-weather` before answering questions about today's weather.")
        .icon(Icon::new("mcp/icon.png").mime_type("image/png").sizes(["256x256"]))
        .cache_method("tools/list", Cacheable::public(30_000))
        .tool(CurrentWeatherTool)
        .tool(ForecastTool)
        .tool(ImportCitiesTool)
        .tool(BrokenTool)
        .tool(WhoAmITool)
        .tool(SubscriberTool)
        .tool(RegionalAlertsTool)
        .tool(SlowTool)
        .resource(GuidelinesResource)
        .resource(CityResource)
        .prompt(DescribeWeatherPrompt)
}

/// A stateless request body, with the `_meta` every modern request carries.
pub fn rpc(method: &str, params: Value) -> Value {
    let mut params = params.as_object().cloned().unwrap_or_default();
    params.insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion": VERSION,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": { "name": "tests", "version": "1.0.0" },
            "progressToken": "progress-1",
        }),
    );
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

/// Post a stateless request with the headers it mirrors.
pub async fn post(app: &Application, path: &str, method: &str, name: Option<&str>, params: Value) -> TestResponse {
    let mut request = app
        .post(path)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", method);
    if let Some(name) = name {
        request = request.header("mcp-name", name);
    }
    request.json(rpc(method, params)).await
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub subscribed: bool,
}

impl Authenticatable for User {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

pub struct ApiTokens;

impl RequestGuard for ApiTokens {
    type User = User;

    async fn user(&self, request: &mut laravel::http::Request) -> laravel::Result<Option<User>> {
        Ok((request.bearer_token() == Some(TOKEN)).then(|| User {
            id: 7,
            name: "Taylor".into(),
            subscribed: true,
        }))
    }
}

pub struct CurrentWeatherTool;

impl Tool for CurrentWeatherTool {
    fn description(&self) -> String {
        "Fetches the current weather forecast for a specified location.".into()
    }

    fn schema(&self) -> JsonSchema {
        JsonSchema::object()
            .property("location", JsonSchema::string().description("The location.").required())
            .property(
                "units",
                JsonSchema::string()
                    .one_of(["celsius", "fahrenheit"])
                    .default("celsius"),
            )
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::new().read_only().open_world(false)
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        request
            .validate(Rules::new().field(
                "location",
                [
                    Rule::required().message("Name a location, such as \"Tokyo\"."),
                    Rule::string(),
                    Rule::max_length(100),
                ],
            ))
            .await?;
        let location = request.string("location").unwrap_or_default();

        Ok(Response::text(format!("The weather in {location} is 72°F and sunny.")))
    }
}

pub struct ForecastTool;

impl Tool for ForecastTool {
    fn name(&self) -> String {
        "get-forecast".into()
    }

    fn description(&self) -> String {
        "The forecast for the coming days.".into()
    }

    fn output_schema(&self) -> Option<JsonSchema> {
        Some(JsonSchema::object().property("days", JsonSchema::array().items(JsonSchema::object()).required()))
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::structured(json!({
            "days": [
                { "day": "Monday", "temperature": 72 },
                { "day": "Tuesday", "temperature": 68 },
            ],
        })))
    }
}

pub struct ImportCitiesTool;

impl Tool for ImportCitiesTool {
    fn description(&self) -> String {
        "Imports cities, reporting progress.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let cities = ["Paris", "Tokyo"];
        for (index, city) in cities.iter().enumerate() {
            request
                .progress(
                    (index + 1) as f64,
                    Some(cities.len() as f64),
                    Some(&format!("Importing {city}...")),
                )
                .await?;
        }

        Ok(Response::text("All cities imported."))
    }
}

pub struct BrokenTool;

impl Tool for BrokenTool {
    fn description(&self) -> String {
        "Always fails.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        if request.boolean("missing") == Some(true) {
            return Err(laravel::abort_with(
                404,
                "That city doesn't exist. Call `list-cities` first.",
            ));
        }
        Err(laravel::Error::msg("database password is hunter2"))
    }
}

pub struct WhoAmITool;

impl Tool for WhoAmITool {
    fn description(&self) -> String {
        "The signed-in user.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let user = request.authenticated::<User>().await?;
        Ok(Response::text(format!("You are {}.", user.name)))
    }
}

pub struct SubscriberTool;

impl Tool for SubscriberTool {
    fn description(&self) -> String {
        "Only for subscribers.".into()
    }

    async fn should_register(&self, request: &Request) -> bool {
        request
            .user::<User>()
            .await
            .ok()
            .flatten()
            .is_some_and(|user| user.subscribed)
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("Premium weather."))
    }
}

pub struct RegionalAlertsTool;

impl Tool for RegionalAlertsTool {
    fn description(&self) -> String {
        "Weather alerts for a region.".into()
    }

    fn schema(&self) -> JsonSchema {
        JsonSchema::object().property("region", JsonSchema::string().header("Region").required())
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Ok(Response::text(format!(
            "No alerts in {}.",
            request.string("region").unwrap_or_default()
        )))
    }
}

pub struct GuidelinesResource;

impl Resource for GuidelinesResource {
    fn description(&self) -> String {
        "How to use the weather tools.".into()
    }

    fn uri(&self) -> String {
        "weather://resources/guidelines".into()
    }

    fn mime_type(&self) -> String {
        "text/markdown".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("# Guidelines"))
    }
}

pub struct CityResource;

impl Resource for CityResource {
    fn description(&self) -> String {
        "A city's climate.".into()
    }

    fn uri_template(&self) -> Option<UriTemplate> {
        Some(UriTemplate::new("weather://cities/{city}"))
    }

    async fn complete(&self, argument: &str, value: &str, _context: &Map<String, Value>) -> Vec<String> {
        if argument != "city" {
            return Vec::new();
        }
        ["paris", "portland", "tokyo"]
            .into_iter()
            .filter(|city| city.starts_with(value))
            .map(str::to_owned)
            .collect()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let city = request.string("city").unwrap_or_default().to_owned();
        if city == "atlantis" {
            return Err(laravel::abort_with(404, "There's no city named atlantis."));
        }
        Ok(Response::text(format!("{city} is temperate.")))
    }
}

pub struct DescribeWeatherPrompt;

impl Prompt for DescribeWeatherPrompt {
    fn description(&self) -> String {
        "Describes the weather in a tone.".into()
    }

    fn arguments(&self) -> Vec<Argument> {
        vec![Argument::new("tone", "The tone to use.").required()]
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        request
            .validate(Rules::new().field("tone", [Rule::required(), Rule::max_length(50)]))
            .await?;
        let tone = request.string("tone").unwrap_or_default();

        Ok(Response::many([
            Content::text(format!("You are a weather assistant. Answer in a {tone} tone.")).as_assistant(),
            Content::text("What is the weather in New York City?"),
        ]))
    }
}

pub struct SlowTool;

impl Tool for SlowTool {
    fn description(&self) -> String {
        "Takes a minute.".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        laravel::task::sleep(60.seconds()).await;
        Ok(Response::text("Finally."))
    }
}
