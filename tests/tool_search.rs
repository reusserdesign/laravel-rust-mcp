mod common;

use common::{BrokenTool, CurrentWeatherTool, ForecastTool, ImportCitiesTool, SubscriberTool, User};
use laravel::testing::prelude::*;
use laravel_mcp::{Server, ToolSearchLimits};
use serde_json::{Value, json};

fn catalog() -> Server {
    Server::new("Catalog")
        .tool(CurrentWeatherTool)
        .searchable_tool(ForecastTool)
        .searchable_tool(ImportCitiesTool)
        .searchable_tool(BrokenTool)
        .searchable_tool(SubscriberTool)
}

fn payload(response: &laravel_mcp::testing::TestResponse) -> Value {
    serde_json::from_str(&response.text()).unwrap()
}

#[laravel::test(app = common::create)]
async fn catalog_tools_are_listed_behind_search_and_execute(_app: Application) {
    let tools = catalog().test().tools().await;

    assert_eq!(tools.names(), ["current-weather", "search_tools", "execute_tools"]);
    assert_eq!(tools.get("search_tools").unwrap()["annotations"]["readOnlyHint"], true);
    assert_eq!(
        tools.get("execute_tools").unwrap()["inputSchema"]["properties"]["calls"]["maxItems"],
        25
    );

    Server::new("Plain")
        .tool(CurrentWeatherTool)
        .test()
        .tools()
        .await
        .assert_count(1);
}

#[laravel::test(app = common::create)]
async fn search_ranks_by_name_then_description(_app: Application) {
    let response = catalog()
        .test()
        .tool_named("search_tools", json!({ "query": "import cities" }))
        .await;
    response.assert_ok();

    let found = payload(&response);
    assert_eq!(found["ok"], true);
    assert_eq!(found["tools"][0]["name"], "import-cities");
    assert_eq!(found["tools"][0]["inputSchema"]["type"], "object");
    assert_eq!(found["hasMore"], false);

    let browse = payload(&catalog().test().tool_named("search_tools", json!({ "limit": 2 })).await);
    assert_eq!(browse["tools"].as_array().unwrap().len(), 2);
    assert_eq!(browse["hasMore"], true);

    catalog()
        .test()
        .tool_named("search_tools", json!({ "limit": 99 }))
        .await
        .assert_has_errors(&["between 1 and 50"]);
}

#[laravel::test(app = common::create)]
async fn search_skips_tools_not_offered_to_the_caller(_app: Application) {
    let guest = payload(
        &catalog()
            .test()
            .tool_named("search_tools", json!({ "query": "subscribers" }))
            .await,
    );
    assert_eq!(guest["tools"], json!([]));

    let subscriber = User {
        id: 1,
        name: "Sub".into(),
        subscribed: true,
    };
    let member = payload(
        &catalog()
            .test()
            .acting_as(&subscriber)
            .tool_named("search_tools", json!({ "query": "subscribers" }))
            .await,
    );
    assert_eq!(member["tools"][0]["name"], "subscriber");
}

#[laravel::test(app = common::create)]
async fn execute_runs_calls_in_order_and_stops_on_an_error(_app: Application) {
    let response = catalog()
        .test()
        .tool_named(
            "execute_tools",
            json!({ "calls": [
                { "name": "get-forecast" },
                { "name": "import-cities", "arguments": {} },
            ] }),
        )
        .await;
    response
        .assert_ok()
        .assert_sent_progress(2.0, Some(2.0), Some("Importing Tokyo..."));

    let done = payload(&response);
    assert_eq!(done["ok"], true);
    assert_eq!(done["results"][0]["name"], "get-forecast");
    assert_eq!(done["results"][0]["structuredContent"]["days"][0]["day"], "Monday");
    assert_eq!(done["results"][1]["content"][0]["text"], "All cities imported.");

    let failed = catalog()
        .test()
        .tool_named(
            "execute_tools",
            json!({ "calls": [
                { "name": "broken", "arguments": { "missing": true } },
                { "name": "get-forecast" },
            ] }),
        )
        .await;
    failed.assert_has_errors(&["That city doesn't exist."]);
    let stopped = payload(&failed);
    assert_eq!(stopped["ok"], false);
    assert_eq!(stopped["results"].as_array().unwrap().len(), 1);
}

#[laravel::test(app = common::create)]
async fn execute_refuses_unknown_and_hidden_tools(_app: Application) {
    catalog()
        .test()
        .tool_named("execute_tools", json!({ "calls": [{ "name": "nope" }] }))
        .await
        .assert_has_errors(&["Tool [nope] was not found in the catalog."]);

    catalog()
        .test()
        .tool_named("execute_tools", json!({ "calls": [{ "name": "subscriber" }] }))
        .await
        .assert_has_errors(&["Tool [subscriber] is not available."]);

    catalog()
        .test()
        .tool_named("execute_tools", json!({ "calls": [] }))
        .await
        .assert_has_errors(&["between 1 and 25 items"]);

    catalog()
        .test()
        .tool_named("get-forecast", json!({}))
        .await
        .assert_error_code(-32602);
}

#[laravel::test(app = common::create)]
async fn catalog_calls_are_authorized(_app: Application) {
    let server = catalog().authorize_tools(|tool, _request| async move {
        if tool.name == "get-forecast" {
            return Err(laravel::abort_with(403, "No forecasts for you."));
        }
        Ok(())
    });

    server
        .test()
        .tool_named("execute_tools", json!({ "calls": [{ "name": "get-forecast" }] }))
        .await
        .assert_has_errors(&["No forecasts for you."]);
}

#[laravel::test(app = common::create)]
async fn output_limits_cut_results_short(_app: Application) {
    let server = catalog().tool_search_limits(ToolSearchLimits {
        max_tool_calls: 2,
        max_output_bytes: 256,
    });

    let response = server
        .test()
        .tool_named(
            "execute_tools",
            json!({ "calls": [{ "name": "get-forecast" }, { "name": "get-forecast" }] }),
        )
        .await;
    response.assert_has_errors(&["OutputLimitExceeded"]);
    assert_eq!(payload(&response)["attemptedToolCalls"], 1);

    server
        .test()
        .tool_named(
            "execute_tools",
            json!({ "calls": [{ "name": "a" }, { "name": "b" }, { "name": "c" }] }),
        )
        .await
        .assert_has_errors(&["between 1 and 2 items"]);
}
