mod common;

use common::{BrokenTool, CurrentWeatherTool, DescribeWeatherPrompt, ForecastTool, ImportCitiesTool, User, WhoAmITool};
use laravel::testing::prelude::*;
use laravel_mcp::protocol::code;
use serde_json::json;

fn taylor(subscribed: bool) -> User {
    User {
        id: 7,
        name: "Taylor".into(),
        subscribed,
    }
}

#[laravel::test(app = common::create)]
async fn tools_answer_with_text(_app: Application) {
    common::weather()
        .test()
        .tool(CurrentWeatherTool, json!({ "location": "New York City" }))
        .await
        .assert_ok()
        .assert_see("The weather in New York City is 72°F and sunny.")
        .assert_name("current-weather")
        .assert_title("Current Weather Tool")
        .assert_description("Fetches the current weather forecast for a specified location.");
}

#[laravel::test(app = common::create)]
async fn validation_failures_become_tool_errors(_app: Application) {
    common::weather()
        .test()
        .tool(CurrentWeatherTool, json!({}))
        .await
        .assert_has_errors(&["Name a location, such as \"Tokyo\"."]);
}

#[laravel::test(app = common::create)]
async fn client_errors_show_their_message_and_others_stay_hidden(_app: Application) {
    let server = common::weather();

    server
        .test()
        .tool(BrokenTool, json!({ "missing": true }))
        .await
        .assert_has_errors(&["That city doesn't exist. Call `list-cities` first."]);

    server
        .test()
        .tool(BrokenTool, json!({}))
        .await
        .assert_has_errors(&["An internal server error occurred."])
        .assert_dont_see("hunter2");
}

#[laravel::test(app = common::create)]
async fn unknown_tools_are_invalid_params(_app: Application) {
    common::weather()
        .test()
        .tool_named("nope", json!({}))
        .await
        .assert_error_code(code::INVALID_PARAMS)
        .assert_has_errors(&["Tool [nope] not found."]);
}

#[laravel::test(app = common::create)]
async fn structured_content_is_mirrored_as_text(_app: Application) {
    let response = common::weather().test().tool(ForecastTool, json!({})).await;

    response
        .assert_ok()
        .assert_structured_content_count(2, Some("days"))
        .assert_structured_content_path("days.0.day", "Monday")
        .assert_structured_content(json!({ "days": [{ "temperature": 68 }] }))
        .assert_structured_content_missing_path("days.2")
        .assert_see("\"Tuesday\"");
}

#[laravel::test(app = common::create)]
async fn tools_report_progress(_app: Application) {
    common::weather()
        .test()
        .tool(ImportCitiesTool, json!({}))
        .await
        .assert_ok()
        .assert_notification_count(2)
        .assert_sent_progress(1.0, Some(2.0), Some("Importing Paris..."))
        .assert_sent_progress(2.0, Some(2.0), Some("Importing Tokyo..."))
        .assert_see("All cities imported.");
}

#[laravel::test(app = common::create)]
async fn tools_see_the_user_they_act_as(_app: Application) {
    let server = common::weather();

    server
        .test()
        .tool(WhoAmITool, json!({}))
        .await
        .assert_has_errors(&["You must be signed in"]);

    server
        .test()
        .acting_as(&taylor(true))
        .tool(WhoAmITool, json!({}))
        .await
        .assert_ok()
        .assert_see("You are Taylor.");
}

#[laravel::test(app = common::create)]
async fn tools_are_only_offered_to_whom_they_register_for(_app: Application) {
    let server = common::weather();

    server.test().tools().await.assert_not_registered("subscriber");
    server
        .test()
        .tool_named("subscriber", json!({}))
        .await
        .assert_error_code(code::INVALID_PARAMS);

    server
        .test()
        .acting_as(&taylor(true))
        .tools()
        .await
        .assert_registered("subscriber")
        .assert_registered("current-weather")
        .assert_registered("get-forecast");
}

#[laravel::test(app = common::create)]
async fn tool_definitions_carry_schemas_and_annotations(_app: Application) {
    let tools = common::weather().test().tools().await;
    let weather = tools.get("current-weather").unwrap();

    assert_eq!(weather["inputSchema"]["required"], json!(["location"]));
    assert_eq!(
        weather["annotations"],
        json!({ "title": "Current Weather Tool", "readOnlyHint": true, "openWorldHint": false })
    );
    assert_eq!(
        tools.get("import-cities").unwrap()["inputSchema"],
        json!({ "type": "object", "properties": {} })
    );
    assert!(tools.get("get-forecast").unwrap()["outputSchema"].is_object());
    assert_eq!(tools.names()[0], "current-weather");
}

#[laravel::test(app = common::create)]
async fn listings_are_paginated(_app: Application) {
    let server = common::weather().page_size(2);
    let page = server.test().request("tools/list", json!({})).await;

    assert_eq!(page.result()["tools"].as_array().unwrap().len(), 2);
    let cursor = page.result()["nextCursor"].as_str().unwrap().to_owned();

    let next = server.test().request("tools/list", json!({ "cursor": cursor })).await;
    assert_eq!(next.result()["tools"][0]["name"], "import-cities");

    server.test().tools().await.assert_count(7);
    server
        .test()
        .request("tools/list", json!({ "cursor": "garbage" }))
        .await
        .assert_error_code(code::INVALID_PARAMS);
}

#[laravel::test(app = common::create)]
async fn prompts_answer_with_messages(_app: Application) {
    let response = common::weather()
        .test()
        .prompt(DescribeWeatherPrompt, json!({ "tone": "humorous" }))
        .await;

    response
        .assert_ok()
        .assert_see("humorous tone")
        .assert_name("describe-weather");
    assert_eq!(response.result()["messages"][0]["role"], "assistant");
    assert_eq!(response.result()["messages"][1]["role"], "user");

    common::weather()
        .test()
        .prompt(DescribeWeatherPrompt, json!({}))
        .await
        .assert_error_code(code::INVALID_PARAMS);
}

#[laravel::test(app = common::create)]
async fn resources_are_read_by_uri_and_template(_app: Application) {
    let server = common::weather();

    let guidelines = server.test().resource("weather://resources/guidelines").await;
    guidelines
        .assert_ok()
        .assert_see("# Guidelines")
        .assert_name("guidelines");
    assert_eq!(guidelines.result()["contents"][0]["mimeType"], "text/markdown");

    server
        .test()
        .resource("weather://cities/paris")
        .await
        .assert_ok()
        .assert_see("paris is temperate.")
        .assert_name("city");

    server
        .test()
        .resource("weather://cities/atlantis")
        .await
        .assert_error_code(code::INVALID_PARAMS)
        .assert_see("no city named atlantis");

    server
        .test()
        .resource("weather://nothing")
        .await
        .assert_error_code(code::INVALID_PARAMS)
        .assert_see("Resource [weather://nothing] not found.");

    server
        .test()
        .resources()
        .await
        .assert_count(1)
        .assert_registered("weather://resources/guidelines");
}

#[laravel::test(app = common::create)]
async fn template_variables_complete(_app: Application) {
    let response = common::weather()
        .test()
        .request(
            "completion/complete",
            json!({
                "ref": { "type": "ref/resource", "uri": "weather://cities/{city}" },
                "argument": { "name": "city", "value": "p" },
            }),
        )
        .await;

    response.assert_ok();
    assert_eq!(response.result()["completion"]["values"], json!(["paris", "portland"]));
}

#[laravel::test(app = common::create)]
async fn every_result_names_the_server_and_its_cache_hints(_app: Application) {
    let server = common::weather();

    let tools = server.test().request("tools/list", json!({})).await;
    assert_eq!(tools.result()["resultType"], "complete");
    assert_eq!(tools.result()["ttlMs"], 30_000);
    assert_eq!(tools.result()["cacheScope"], "public");
    assert_eq!(
        tools.result()["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "Weather Server"
    );

    let discover = server.test().request("server/discover", json!({})).await;
    assert_eq!(discover.result()["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(discover.result()["ttlMs"], 0);
    assert_eq!(discover.result()["cacheScope"], "private");
    assert!(
        discover.result()["instructions"]
            .as_str()
            .unwrap()
            .contains("current-weather")
    );
    assert_eq!(
        discover.result()["_meta"]["io.modelcontextprotocol/serverInfo"]["icons"][0]["src"],
        "https://app.example.test/mcp/icon.png"
    );

    let call = server.test().tool(ForecastTool, json!({})).await;
    assert!(call.result().get("ttlMs").is_none());
}

#[laravel::test(app = common::create)]
async fn tool_calls_are_authorized_before_the_tool_runs(_app: Application) {
    let server = common::weather().authorize_tools(|tool, request| async move {
        if tool.is_read_only() || request.user::<User>().await?.is_some() {
            return Ok(());
        }
        Err(laravel::abort_with(
            403,
            format!("The `{}` tool requires the `mcp:write` scope.", tool.name),
        ))
    });

    server
        .test()
        .tool(CurrentWeatherTool, json!({ "location": "Oslo" }))
        .await
        .assert_ok();

    server
        .test()
        .tool(BrokenTool, json!({}))
        .await
        .assert_has_errors(&["The `broken` tool requires the `mcp:write` scope."])
        .assert_dont_see("An internal server error occurred.");

    server
        .test()
        .acting_as(&taylor(false))
        .tool(ForecastTool, json!({}))
        .await
        .assert_ok();
}
