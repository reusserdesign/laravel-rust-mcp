mod common;

use common::{VERSION, rpc};
use laravel::testing::prelude::*;
use laravel_mcp::{App, AppLink, AppMeta, Library, Mcp, Request, Response, Server, Tool, Visibility};
use serde_json::json;

pub struct WeatherDashboardApp;

impl App for WeatherDashboardApp {
    fn description(&self) -> String {
        "An interactive weather dashboard.".into()
    }

    fn meta(&self) -> AppMeta {
        AppMeta::new()
            .connect_domains(["https://api.weather.com"])
            .libraries([Library::Tailwind])
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(self
            .page()
            .head("<script type=\"module\">createMcpApp(async (app) => {});</script>")
            .body("<div id=\"app\">Loading…</div>")
            .into())
    }
}

pub struct ShowDashboardTool;

impl Tool for ShowDashboardTool {
    fn description(&self) -> String {
        "Shows the weather dashboard.".into()
    }

    fn app(&self) -> Option<AppLink> {
        Some(AppLink::to(&WeatherDashboardApp))
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("Weather dashboard loaded."))
    }
}

pub struct GetWeatherDataTool;

impl Tool for GetWeatherDataTool {
    fn description(&self) -> String {
        "Data the dashboard loads.".into()
    }

    fn app(&self) -> Option<AppLink> {
        Some(AppLink::to(&WeatherDashboardApp).visibility([Visibility::App]))
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::structured(json!({ "temperature": 21 })))
    }
}

fn dashboard() -> Server {
    Server::new("Dashboard")
        .app(WeatherDashboardApp)
        .tool(ShowDashboardTool)
        .tool(GetWeatherDataTool)
}

fn create() -> Application {
    common::configure()
        .with_providers(|providers| {
            providers.add(Mcp::new().web("/mcp/dashboard", dashboard()));
        })
        .create()
}

#[laravel::test(app = common::create)]
async fn apps_are_resources_with_ui_metadata(_app: Application) {
    let resources = dashboard().test().resources().await;
    let app = resources.get("ui://resources/weather-dashboard").unwrap();

    assert_eq!(app["mimeType"], "text/html;profile=mcp-app");
    assert_eq!(app["title"], "Weather Dashboard App");
    assert_eq!(
        app["_meta"]["ui"]["csp"],
        json!({ "connectDomains": ["https://api.weather.com"], "resourceDomains": ["https://cdn.tailwindcss.com"] })
    );
    assert_eq!(app["_meta"]["ui"]["prefersBorder"], true);
}

#[laravel::test(app = common::create)]
async fn tools_name_the_app_they_render(_app: Application) {
    let tools = dashboard().test().tools().await;

    assert_eq!(
        tools.get("show-dashboard").unwrap()["_meta"]["ui"],
        json!({ "resourceUri": "ui://resources/weather-dashboard", "visibility": ["model", "app"] })
    );
    assert_eq!(
        tools.get("get-weather-data").unwrap()["_meta"]["ui"]["visibility"],
        json!(["app"])
    );
}

#[laravel::test(app = common::create)]
async fn servers_with_apps_advertise_the_ui_extension(_app: Application) {
    let discover = dashboard().test().request("server/discover", json!({})).await;
    assert_eq!(
        discover.result()["capabilities"]["extensions"]["io.modelcontextprotocol/ui"],
        json!({})
    );

    let plain = common::weather().test().request("server/discover", json!({})).await;
    assert!(plain.result()["capabilities"].get("extensions").is_none());
}

#[laravel::test]
async fn reading_an_app_serves_its_page_with_the_sandbox_domain() {
    let app = create();
    let response = app
        .post("/mcp/dashboard")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "resources/read")
        .header("mcp-name", "ui://resources/weather-dashboard")
        .json(rpc(
            "resources/read",
            json!({ "uri": "ui://resources/weather-dashboard" }),
        ))
        .await;

    response.assert_ok();
    let contents = &response.json()["result"]["contents"][0];
    assert_eq!(contents["mimeType"], "text/html;profile=mcp-app");

    let html = contents["text"].as_str().unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("window.createMcpApp"));
    assert!(html.contains("https://cdn.tailwindcss.com"));
    assert!(html.contains("<div id=\"app\">Loading…</div>"));

    let domain = contents["_meta"]["ui"]["domain"].as_str().unwrap();
    assert!(domain.ends_with(".claudemcpcontent.com"), "{domain}");
}
