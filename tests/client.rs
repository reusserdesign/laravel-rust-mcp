mod common;

use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_mcp::{Client, Mcp};
use serde_json::{Value, json};

#[laravel::test(app = common::create)]
async fn the_client_speaks_the_stateless_protocol_to_a_modern_server(_app: Application) {
    let client = Client::in_process(common::weather());

    assert!(!client.connected().await);
    assert_eq!(client.protocol_version().await.unwrap(), "2026-07-28");
    assert!(client.connected().await);
    assert_eq!(client.server_info().await.unwrap()["name"], "Weather Server");
    assert!(
        client
            .instructions()
            .await
            .unwrap()
            .unwrap()
            .contains("current-weather")
    );
    assert!(client.capabilities().await.unwrap()["tools"].is_object());
}

#[laravel::test(app = common::create)]
async fn tools_are_listed_and_called(_app: Application) {
    let client = Client::in_process(common::weather().page_size(2));

    let tools = client.tools(None).await.unwrap();
    assert!(tools.len() > 2, "listing follows pagination");
    assert_eq!(tools[0].name, "current-weather");
    assert_eq!(tools[0].input_schema["required"], json!(["location"]));
    assert_eq!(client.tools(Some(1)).await.unwrap().len(), 1);

    let result = tools[0].call(json!({ "location": "Lisbon" })).await.unwrap();
    assert!(!result.is_error);
    assert_eq!(result.text(), "The weather in Lisbon is 72°F and sunny.");
    assert_eq!(result.to_string(), result.text());

    let forecast = client.call_tool("get-forecast", json!({})).await.unwrap();
    assert_eq!(forecast.structured_content.unwrap()["days"][1]["day"], "Tuesday");

    let failed = client.call_tool("current-weather", json!({})).await.unwrap();
    assert!(failed.is_error);

    let unknown = client.call_tool("nope", json!({})).await.unwrap_err();
    assert!(unknown.to_string().contains("Tool [nope] not found."), "{unknown}");
}

#[laravel::test(app = common::create)]
async fn progress_arrives_with_the_result(_app: Application) {
    let result = Client::in_process(common::weather())
        .call_tool("import-cities", json!({}))
        .await
        .unwrap();

    assert_eq!(result.text(), "All cities imported.");
    assert_eq!(
        result.notifications.len(),
        0,
        "progress is only sent for a request with a progress token"
    );
}

#[laravel::test(app = common::create)]
async fn prompts_and_resources_are_read(_app: Application) {
    let client = Client::in_process(common::weather());

    let prompts = client.prompts(None).await.unwrap();
    assert_eq!(prompts[0].name, "describe-weather");
    assert_eq!(prompts[0].arguments[0]["name"], "tone");

    let prompt = client
        .get_prompt("describe-weather", json!({ "tone": "dry" }))
        .await
        .unwrap();
    assert!(prompt.text().contains("dry tone"));
    assert_eq!(prompt.messages[0]["role"], "assistant");

    let resources = client.resources(None).await.unwrap();
    assert_eq!(resources[0].uri, "weather://resources/guidelines");
    assert_eq!(resources[0].mime_type.as_deref(), Some("text/markdown"));

    let guidelines = client.read_resource("weather://resources/guidelines").await.unwrap();
    assert_eq!(guidelines.content(), "# Guidelines");
    assert_eq!(guidelines.mime_type(), Some("text/markdown"));
}

fn modern_server(request: &client::Request) -> client::FakeResponse {
    let body: Value = request.json().unwrap();
    let id = body["id"].clone();
    match request.header("mcp-method") {
        Some("server/discover") => client::response().json(json!({
            "jsonrpc": "2.0", "id": id,
            "result": {
                "resultType": "complete", "ttlMs": 0, "cacheScope": "private",
                "supportedVersions": ["2026-07-28"], "capabilities": { "tools": {} },
                "_meta": { "io.modelcontextprotocol/serverInfo": { "name": "Remote", "version": "2.0.0" } },
            },
        })),
        Some("tools/call") => client::response().header("content-type", "text/event-stream").body(format!(
            "data: {}\n\ndata: {}\n\n",
            json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progressToken": 1, "progress": 1 } }),
            json!({ "jsonrpc": "2.0", "id": id, "result": { "resultType": "complete", "content": [{ "type": "text", "text": "Streamed." }], "isError": false } }),
        )),
        _ => client::response().status(404).json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Nope." } })),
    }
}

#[laravel::test(app = common::create)]
async fn web_clients_mirror_headers_and_read_event_streams(_app: Application) {
    let http = client::fake().with("remote.example.test/*", modern_server);

    let client = Client::web("https://remote.example.test/mcp").with_token("remote-token");
    assert_eq!(client.server_info().await.unwrap()["name"], "Remote");

    let result = client.call_tool("lookup", json!({ "query": "café" })).await.unwrap();
    assert_eq!(result.text(), "Streamed.");
    assert_eq!(result.notifications[0]["method"], "notifications/progress");

    http.assert_sent(|request| {
        request.has_header("mcp-method", "tools/call")
            && request.has_header("mcp-name", "lookup")
            && request.has_header("mcp-protocol-version", "2026-07-28")
            && request.has_header("authorization", "Bearer remote-token")
            && request.data()["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] == "2026-07-28"
    });
}

fn legacy_server(request: &client::Request) -> client::FakeResponse {
    let body: Value = request.json().unwrap();
    let id = body["id"].clone();
    match body["method"].as_str() {
        Some("initialize") => client::response().header("mcp-session-id", "session-1").json(json!({
            "jsonrpc": "2.0", "id": id,
            "result": { "protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": { "name": "Old", "version": "1.0.0" } },
        })),
        Some("notifications/initialized") => client::response().status(202),
        Some("tools/list") if request.has_header("mcp-session-id", "session-1") => client::response().json(json!({
            "jsonrpc": "2.0", "id": id, "result": { "tools": [{ "name": "legacy-tool", "inputSchema": { "type": "object" } }] },
        })),
        _ => client::response().status(400).body("Bad Request: no session"),
    }
}

#[laravel::test(app = common::create)]
async fn web_clients_fall_back_to_initialize_for_legacy_servers(_app: Application) {
    let http = client::fake().with("old.example.test/*", legacy_server);

    let client = Client::web("https://old.example.test/mcp");
    let tools = client.tools(None).await.unwrap();

    assert_eq!(client.protocol_version().await.unwrap(), "2025-06-18");
    assert_eq!(client.server_info().await.unwrap()["name"], "Old");
    assert_eq!(tools[0].name, "legacy-tool");
    http.assert_sent(|request| request.data()["method"] == "notifications/initialized");
    http.assert_sent(|request| {
        request.data()["method"] == "tools/list" && request.has_header("mcp-protocol-version", "2025-06-18")
    });
}

#[laravel::test(app = common::create)]
async fn unreachable_servers_fail_clearly(_app: Application) {
    let _http = client::fake().with("down.example.test/*", client::failed_connection());

    let error = Client::web("https://down.example.test/mcp")
        .connect()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("couldn't be reached"), "{error}");
}

#[laravel::test]
async fn named_clients_are_resolved_anywhere() {
    let app = common::configure()
        .with_providers(|providers| {
            providers.add(Mcp::new().client("weather", || Client::in_process(common::weather())));
        })
        .create();

    app.scope(async || {
        let client = laravel_mcp::client("weather").await.unwrap();
        assert_eq!(client.tools(Some(1)).await.unwrap()[0].name, "current-weather");

        let missing = laravel_mcp::client("nope").await.unwrap_err();
        assert!(missing.to_string().contains("No MCP client is registered as `nope`."));
    })
    .await;
}
