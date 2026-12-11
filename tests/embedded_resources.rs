mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::testing::prelude::*;
use laravel_mcp::{Annotations, Content, Prompt, Request, Resource, Response, Role, Server, Tool, UriTemplate};
use serde_json::{Map, Value, json};

struct DailyPlanResource;

impl Resource for DailyPlanResource {
    fn description(&self) -> String {
        "Today's plan.".into()
    }

    fn uri(&self) -> String {
        "file://resources/daily-plan.md".into()
    }

    fn mime_type(&self) -> String {
        "text/markdown".into()
    }

    fn annotations(&self) -> Annotations {
        Annotations::new().audience([Role::User]).priority(0.2)
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("# Daily Plan\n\n- [ ] Task 1"))
    }
}

struct UserFileResource;

impl Resource for UserFileResource {
    fn description(&self) -> String {
        "A user's file.".into()
    }

    fn uri_template(&self) -> Option<UriTemplate> {
        Some(UriTemplate::new("file://users/{user_id}/files/{file_id}"))
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Ok(Response::json(&json!({
            "arguments": request.all(),
            "protocol_version": request.protocol_version(),
            "uri": request.uri(),
        })))
    }
}

struct LogoResource;

impl Resource for LogoResource {
    fn description(&self) -> String {
        "The logo.".into()
    }

    fn uri(&self) -> String {
        "file://images/logo.png".into()
    }

    fn mime_type(&self) -> String {
        "image/png".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::blob(b"\x89PNG\0bytes".to_vec()))
    }
}

struct PairResource;

impl Resource for PairResource {
    fn description(&self) -> String {
        "Two pieces.".into()
    }

    fn uri(&self) -> String {
        "file://resources/pair".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("one").and(Response::text("two")))
    }
}

struct UnreadyResource;

impl Resource for UnreadyResource {
    fn description(&self) -> String {
        "Not ready.".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::error("The plan is not ready yet."))
    }
}

struct NotesTool;

impl Tool for NotesTool {
    fn description(&self) -> String {
        "Returns the daily plan and standup notes inline.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Ok(Response::text("Here are the notes.")
            .and(Response::embedded_resource(&DailyPlanResource, &request).await?)
            .and(
                Content::text("# Standup")
                    .as_resource("file:///notes/standup.md", Some("text/markdown"))
                    .annotations(Annotations::new().audience([Role::Assistant])),
            ))
    }
}

struct UnreadyTool;

impl Tool for UnreadyTool {
    fn description(&self) -> String {
        "Embeds a resource that isn't ready.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Response::embedded_resource(&UnreadyResource, &request).await
    }
}

struct FilesTool;

impl Tool for FilesTool {
    fn description(&self) -> String {
        "Embeds a user's file and the logo.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Ok(Response::embedded_resource_with(
            &UserFileResource,
            json!({ "user_id": 42, "file_id": "notes.md" }),
            &request,
        )
        .await?
        .and(Response::embedded_resource(&LogoResource, &request).await?))
    }
}

struct StandupPrompt;

impl Prompt for StandupPrompt {
    fn description(&self) -> String {
        "Summarize the standup notes.".into()
    }

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {
        Ok(Response::text("Summarize these notes.")
            .and(Response::text("# Standup").as_resource("file:///notes/standup.md", Some("text/markdown"))))
    }
}

fn server() -> Server {
    Server::new("Notes")
        .tool(NotesTool)
        .tool(UnreadyTool)
        .tool(FilesTool)
        .prompt(StandupPrompt)
}

#[laravel::test(app = common::create)]
async fn tools_return_embedded_resources(_app: Application) {
    let response = server().test().tool(NotesTool, json!({})).await;

    response
        .assert_ok()
        .assert_see("Here are the notes.")
        .assert_see("# Daily Plan")
        .assert_see("# Standup")
        .assert_dont_see("file:///notes/standup.md");
    assert_eq!(
        response.result()["content"],
        json!([
            { "type": "text", "text": "Here are the notes." },
            {
                "type": "resource",
                "resource": {
                    "uri": "file://resources/daily-plan.md",
                    "mimeType": "text/markdown",
                    "text": "# Daily Plan\n\n- [ ] Task 1",
                },
                "annotations": { "audience": ["user"], "priority": 0.2 },
            },
            {
                "type": "resource",
                "resource": { "uri": "file:///notes/standup.md", "mimeType": "text/markdown", "text": "# Standup" },
                "annotations": { "audience": ["assistant"] },
            },
        ])
    );
}

#[laravel::test(app = common::create)]
async fn prompts_return_embedded_resources(_app: Application) {
    let response = server().test().prompt(StandupPrompt, json!({})).await;

    response.assert_ok().assert_see("# Standup");
    assert_eq!(
        response.result()["messages"],
        json!([
            { "role": "user", "content": { "type": "text", "text": "Summarize these notes." } },
            {
                "role": "user",
                "content": {
                    "type": "resource",
                    "resource": { "uri": "file:///notes/standup.md", "mimeType": "text/markdown", "text": "# Standup" },
                },
            },
        ])
    );
}

#[laravel::test(app = common::create)]
async fn an_embedded_resource_that_answers_with_an_error_errors(_app: Application) {
    server()
        .test()
        .tool(UnreadyTool, json!({}))
        .await
        .assert_has_errors(&["The plan is not ready yet."]);
}

#[laravel::test(app = common::create)]
async fn templates_and_binary_resources_are_embedded(_app: Application) {
    let response = server().test().tool(FilesTool, json!({ "name": "Taylor" })).await;
    response.assert_ok();

    let file = &response.result()["content"][0]["resource"];
    assert_eq!(file["uri"], "file://users/42/files/notes.md");
    assert_eq!(file["mimeType"], "text/plain");
    let seen: Value = serde_json::from_str(file["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        seen,
        json!({
            "arguments": { "user_id": "42", "file_id": "notes.md" },
            "protocol_version": "2026-07-28",
            "uri": "file://users/42/files/notes.md",
        }),
        "the resource sees the request's _meta, but none of its arguments"
    );

    assert_eq!(
        response.result()["content"][1]["resource"],
        json!({ "uri": "file://images/logo.png", "mimeType": "image/png", "blob": STANDARD.encode(b"\x89PNG\0bytes") })
    );
}

#[laravel::test(app = common::create)]
async fn embedding_refuses_what_it_cannot_embed(_app: Application) {
    let calling = Request::new(Map::new());

    let missing = Response::embedded_resource_with(&UserFileResource, json!({ "user_id": 42 }), &calling)
        .await
        .unwrap_err();
    assert_eq!(
        missing.to_string(),
        "Missing a value for the [file_id] variable of URI template [file://users/{user_id}/files/{file_id}]."
    );

    let not_a_template = Response::embedded_resource_with(&DailyPlanResource, json!({ "day": "monday" }), &calling)
        .await
        .unwrap_err();
    assert_eq!(
        not_a_template.to_string(),
        "Only resource templates accept variables when embedded."
    );

    let pair = Response::embedded_resource(&PairResource, &calling).await.unwrap_err();
    assert_eq!(
        pair.to_string(),
        "Resource [file://resources/pair] must return exactly one content item to be embedded, but returned 2."
    );
}

struct PriorityTool;

impl Tool for PriorityTool {
    fn description(&self) -> String {
        "Embeds the daily plan at a lower priority.".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Ok(Response::embedded_resource(&DailyPlanResource, &request)
            .await?
            .merge_annotations(Annotations::new().priority(0.9).last_modified("2026-01-12T15:00:58Z")))
    }
}

struct EmbeddingResource;

impl Resource for EmbeddingResource {
    fn description(&self) -> String {
        "Embeds the daily plan.".into()
    }

    fn uri(&self) -> String {
        "file://resources/embedding.md".into()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        Response::embedded_resource(&DailyPlanResource, &request).await
    }
}

#[laravel::test(app = common::create)]
async fn embedded_resources_merge_annotations_over_their_own(_app: Application) {
    let response = Server::new("Notes")
        .tool(PriorityTool)
        .test()
        .tool(PriorityTool, json!({}))
        .await;

    assert_eq!(
        response.assert_ok().result()["content"][0]["annotations"],
        json!({ "audience": ["user"], "priority": 0.9, "lastModified": "2026-01-12T15:00:58Z" })
    );
}

#[laravel::test(app = common::create)]
async fn resources_cant_answer_with_an_embedded_resource(_app: Application) {
    let server = || {
        Server::new("Notes")
            .resource(EmbeddingResource)
            .resource(DailyPlanResource)
    };

    server()
        .test()
        .resource("file://resources/embedding.md")
        .await
        .assert_error_code(-32603);
    server()
        .test()
        .resource("file://resources/daily-plan.md")
        .await
        .assert_ok();
}
