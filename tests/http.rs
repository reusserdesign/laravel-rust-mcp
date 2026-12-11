mod common;

use common::{TOKEN, VERSION, post, rpc};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

#[laravel::test(app = common::create)]
async fn tools_are_called_over_http(app: Application) {
    let response = post(
        &app,
        "/mcp/weather",
        "tools/call",
        Some("current-weather"),
        json!({ "name": "current-weather", "arguments": { "location": "Paris" } }),
    )
    .await;

    response.assert_ok().assert_header("content-type", "application/json");
    let body = response.json();
    assert_eq!(body["id"], 1);
    assert_eq!(body["result"]["resultType"], "complete");
    assert_eq!(body["result"]["isError"], false);
    assert_eq!(
        body["result"]["content"][0]["text"],
        "The weather in Paris is 72°F and sunny."
    );
}

#[laravel::test(app = common::create)]
async fn strings_reach_tools_untrimmed(app: Application) {
    let response = post(
        &app,
        "/mcp/weather",
        "tools/call",
        Some("current-weather"),
        json!({ "name": "current-weather", "arguments": { "location": "  Paris  " } }),
    )
    .await;

    assert_eq!(
        response.json()["result"]["content"][0]["text"],
        "The weather in   Paris   is 72°F and sunny."
    );
}

#[laravel::test(app = common::create)]
async fn stateless_requests_must_mirror_their_headers(app: Application) {
    let missing = app.post("/mcp/weather").json(rpc("tools/list", json!({}))).await;
    missing.assert_status(400);
    assert_eq!(missing.json()["error"]["code"], -32020);

    let mismatched = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "tools/call")
        .header("mcp-name", "get-forecast")
        .json(rpc(
            "tools/call",
            json!({ "name": "current-weather", "arguments": { "location": "Paris" } }),
        ))
        .await;
    mismatched.assert_status(400);
    assert!(
        mismatched.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Mcp-Name")
    );

    let encoded = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "tools/call")
        .header("mcp-name", "=?base64?Y3VycmVudC13ZWF0aGVy?=")
        .json(rpc(
            "tools/call",
            json!({ "name": "current-weather", "arguments": { "location": "Paris" } }),
        ))
        .await;
    encoded.assert_ok();
}

#[laravel::test(app = common::create)]
async fn task_requests_mirror_the_task_id_in_the_name_header(app: Application) {
    for method in ["tasks/get", "tasks/update", "tasks/cancel"] {
        let params = json!({ "taskId": "task-123" });

        let matching = post(&app, "/mcp/weather", method, Some("task-123"), params.clone()).await;
        matching.assert_status(404);
        assert_eq!(matching.json()["error"]["code"], -32601);

        let mismatched = post(&app, "/mcp/weather", method, Some("task-456"), params.clone()).await;
        mismatched.assert_status(400);
        assert_eq!(
            mismatched.json()["error"],
            json!({
                "code": -32020,
                "message": "Header mismatch: Mcp-Name header value 'task-456' does not match body value 'task-123'",
            })
        );

        let missing = post(&app, "/mcp/weather", method, None, params).await;
        missing.assert_status(400);
        assert_eq!(
            missing.json()["error"]["message"],
            "Header mismatch: the Mcp-Name header is missing"
        );
    }
}

#[laravel::test(app = common::create)]
async fn mirrored_arguments_must_match_their_headers(app: Application) {
    let params = json!({ "name": "regional-alerts", "arguments": { "region": "us-west1" } });

    let missing = post(
        &app,
        "/mcp/weather",
        "tools/call",
        Some("regional-alerts"),
        params.clone(),
    )
    .await;
    missing.assert_status(400);
    assert_eq!(missing.json()["error"]["code"], -32020);

    let sent = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "tools/call")
        .header("mcp-name", "regional-alerts")
        .header("mcp-param-region", "us-west1")
        .json(rpc("tools/call", params))
        .await;
    sent.assert_ok();
    assert_eq!(sent.json()["result"]["content"][0]["text"], "No alerts in us-west1.");
}

#[laravel::test(app = common::create)]
async fn unsupported_versions_name_the_supported_ones(app: Application) {
    let mut body = rpc("tools/list", json!({}));
    body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");

    let response = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", "1900-01-01")
        .header("mcp-method", "tools/list")
        .json(body)
        .await;

    response.assert_status(400);
    assert_eq!(
        response.json()["error"],
        json!({
            "code": -32022,
            "message": "Unsupported protocol version",
            "data": { "supported": ["2026-07-28"], "requested": "1900-01-01" },
        })
    );
}

#[laravel::test(app = common::create)]
async fn legacy_clients_initialize(app: Application) {
    let response = app
        .post("/mcp/weather")
        .json(json!({
            "jsonrpc": "2.0",
            "id": "init",
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "legacy", "version": "1.0.0" },
            },
        }))
        .await;

    response.assert_ok();
    assert!(response.header("mcp-session-id").is_none());
    let result = &response.json()["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "Weather Server");
    assert_eq!(result["serverInfo"]["version"], "1.0.0");
    assert!(result["capabilities"]["tools"].is_object());

    app.post("/mcp/weather")
        .json(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await
        .assert_status(202);

    let tools = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", "2025-06-18")
        .json(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .await;
    tools.assert_ok();
    assert!(tools.json()["result"]["tools"].as_array().unwrap().len() > 3);

    let unknown_version = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", "2024-01-01")
        .json(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }))
        .await;
    unknown_version.assert_status(400);
    assert_eq!(unknown_version.json()["error"]["code"], -32022);

    let ping = app
        .post("/mcp/weather")
        .json(json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }))
        .await;
    assert_eq!(ping.json()["result"]["resultType"], "complete");
}

#[laravel::test(app = common::create)]
async fn legacy_requests_must_match_the_method_and_name_headers_they_send(app: Application) {
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "current-weather", "arguments": { "location": "Paris" } },
    });

    let name = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", "2025-11-25")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "get-forecast")
        .json(call.clone())
        .await;
    name.assert_status(400);
    assert_eq!(
        name.json()["error"],
        json!({
            "code": -32020,
            "message": "Header mismatch: Mcp-Name header value 'get-forecast' does not match body value 'current-weather'",
        })
    );

    let method = app
        .post("/mcp/weather")
        .header("mcp-protocol-version", "2025-11-25")
        .header("mcp-method", "tools/list")
        .json(call.clone())
        .await;
    method.assert_status(400);
    assert_eq!(
        method.json()["error"],
        json!({
            "code": -32020,
            "message": "Header mismatch: Mcp-Method header value 'tools/list' does not match body value 'tools/call'",
        })
    );

    let matching = app
        .post("/mcp/weather")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "current-weather")
        .json(call)
        .await;
    matching.assert_ok();
    assert_eq!(
        matching.json()["result"]["content"][0]["text"],
        "The weather in Paris is 72°F and sunny."
    );
}

#[laravel::test(app = common::create)]
async fn errors_map_to_http_statuses(app: Application) {
    let unknown = post(&app, "/mcp/weather", "nope/nope", None, json!({})).await;
    unknown.assert_status(404);
    assert_eq!(unknown.json()["error"]["code"], -32601);

    let invalid = app
        .post("/mcp/weather")
        .header("content-type", "application/json")
        .body("{not json")
        .await;
    invalid.assert_status(400);
    assert_eq!(invalid.json()["error"]["code"], -32700);
    assert!(invalid.json().get("id").is_none());

    app.get("/mcp/weather").await.assert_status(405);
}

#[laravel::test(app = common::create)]
async fn foreign_origins_are_refused(app: Application) {
    app.post("/mcp/weather")
        .header("origin", "https://evil.example.com")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .await
        .assert_status(403);

    app.post("/mcp/weather")
        .header("origin", "https://app.example.test")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .await
        .assert_ok();
}

#[laravel::test]
async fn allowed_origins_are_configurable() {
    let app = common::configure()
        .with_envs([("MCP_ALLOWED_ORIGINS", "https://inspector.example.com")])
        .create();

    app.post("/mcp/weather")
        .header("origin", "https://inspector.example.com")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .await
        .assert_ok();
}

#[laravel::test(app = common::create)]
async fn progress_turns_the_response_into_an_event_stream(app: Application) {
    let response = post(
        &app,
        "/mcp/weather",
        "tools/call",
        Some("import-cities"),
        json!({ "name": "import-cities", "arguments": {} }),
    )
    .await;

    response.assert_ok();
    assert!(
        response
            .header("content-type")
            .unwrap()
            .starts_with("text/event-stream")
    );

    let messages: Vec<Value> = response
        .text()
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data.trim()).unwrap())
        .collect();

    assert_eq!(messages.len(), 3, "{messages:?}");
    assert_eq!(messages[0]["method"], "notifications/progress");
    assert_eq!(messages[0]["params"]["progressToken"], "progress-1");
    assert_eq!(messages[1]["params"]["message"], "Importing Tokyo...");
    assert_eq!(messages[2]["id"], 1);
    assert_eq!(messages[2]["result"]["content"][0]["text"], "All cities imported.");
    assert!(!response.text().contains("</stream>"));
}

#[laravel::test(app = common::create)]
async fn authenticated_servers_ask_for_a_bearer_token(app: Application) {
    let guest = post(&app, "/mcp/private", "tools/list", None, json!({})).await;
    guest.assert_status(401);
    assert_eq!(guest.header("www-authenticate"), Some("Bearer realm=\"mcp\""));

    let signed_in = app
        .post("/mcp/private")
        .token(TOKEN)
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "tools/call")
        .header("mcp-name", "who-am-i")
        .json(rpc("tools/call", json!({ "name": "who-am-i", "arguments": {} })))
        .await;
    signed_in.assert_ok();
    assert_eq!(signed_in.json()["result"]["content"][0]["text"], "You are Taylor.");

    let tools = app
        .post("/mcp/private")
        .token(TOKEN)
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", "tools/list")
        .json(rpc("tools/list", json!({})))
        .await;
    let offers_subscriber_tool = tools.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "subscriber");
    assert!(offers_subscriber_tool);
}

#[laravel::test]
async fn an_authorization_server_publishes_protected_resource_metadata() {
    let app = common::configure()
        .with_envs([
            ("MCP_AUTHORIZATION_SERVERS", "https://id.example.test"),
            ("MCP_SCOPES", "mcp:read,mcp:write"),
        ])
        .create();

    let guest = post(&app, "/mcp/private", "tools/list", None, json!({})).await;
    guest.assert_status(401);
    assert_eq!(
        guest.header("www-authenticate"),
        Some("Bearer resource_metadata=\"https://app.example.test/.well-known/oauth-protected-resource/mcp/private\"")
    );

    let metadata = app.get("/.well-known/oauth-protected-resource/mcp/private").await;
    metadata.assert_ok();
    assert_eq!(metadata.json()["resource"], "https://app.example.test/mcp/private");
    assert_eq!(
        metadata.json()["authorization_servers"],
        json!(["https://id.example.test"])
    );
    assert_eq!(metadata.json()["scopes_supported"], json!(["mcp:read", "mcp:write"]));

    app.get("/.well-known/oauth-protected-resource").await.assert_ok();
}

#[laravel::test(app = common::create)]
async fn subscriptions_are_acknowledged_and_closed(app: Application) {
    let response = post(
        &app,
        "/mcp/weather",
        "subscriptions/listen",
        None,
        json!({ "notifications": { "toolsListChanged": true } }),
    )
    .await;

    let text = response.text();
    assert!(text.contains("notifications/subscriptions/acknowledged"), "{text}");
    assert!(text.contains("\"io.modelcontextprotocol/subscriptionId\":1"), "{text}");
}
