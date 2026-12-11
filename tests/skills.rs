mod common;

use common::User;
use laravel::testing::prelude::*;
use laravel_mcp::{Server, Skill};
use serde_json::json;

fn release_checklist() -> Skill {
    Skill::from_directory(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/skills/release-checklist"
    ))
}

fn house_style() -> Skill {
    Skill::from_files(
        "house-style",
        [(
            "SKILL.md",
            "---\nname: house-style\ndescription: Write in Reusser's voice.\n---\nBe terse.\n",
        )],
    )
    .under("engineering")
    .when(|request| async move { request.user::<User>().await.ok().flatten().is_some() })
}

fn server() -> Server {
    Server::new("Skills").skill(release_checklist()).skill(house_style())
}

#[laravel::test(app = common::create)]
async fn skills_are_listed_with_every_file(_app: Application) {
    let response = server().test().request("skills/list", json!({})).await;
    response.assert_ok();

    let result = response.result();
    assert_eq!(result["ttlMs"], 0);
    assert_eq!(result["cacheScope"], "private");

    let skills = result["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 1, "skills offered only to users stay hidden from guests");
    assert_eq!(skills[0]["uri"], "skill://release-checklist/SKILL.md");
    assert_eq!(skills[0]["frontmatter"]["license"], "MIT");

    let files: Vec<&str> = skills[0]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            "skill://release-checklist/SKILL.md",
            "skill://release-checklist/references/checklist.md"
        ]
    );
    assert!(
        skills[0]["resources"][0]["digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
}

#[laravel::test(app = common::create)]
async fn skills_are_fetched_by_uri(_app: Application) {
    let response = server()
        .test()
        .request("skills/get", json!({ "uri": "skill://release-checklist/SKILL.md" }))
        .await;
    response.assert_ok();
    assert_eq!(response.result()["skill"]["frontmatter"]["name"], "release-checklist");

    server()
        .test()
        .request(
            "skills/get",
            json!({ "uri": "skill://engineering/house-style/SKILL.md" }),
        )
        .await
        .assert_error_code(-32602);

    let user = User {
        id: 1,
        name: "Taylor".into(),
        subscribed: false,
    };
    server()
        .test()
        .acting_as(&user)
        .request(
            "skills/get",
            json!({ "uri": "skill://engineering/house-style/SKILL.md" }),
        )
        .await
        .assert_ok();
}

#[laravel::test(app = common::create)]
async fn skill_files_are_read_as_resources(_app: Application) {
    let resources = server().test().resources().await;
    resources
        .assert_count(1)
        .assert_registered("skill://release-checklist/SKILL.md");
    assert_eq!(resources.items()[0]["mimeType"], "text/markdown");
    assert_eq!(resources.items()[0]["name"], "release-checklist");

    server()
        .test()
        .resource("skill://release-checklist/references/checklist.md")
        .await
        .assert_ok()
        .assert_see("Tag the release");

    server()
        .test()
        .resource("skill://release-checklist/.hidden-notes")
        .await
        .assert_error_code(-32602);
}

#[laravel::test(app = common::create)]
async fn servers_with_skills_advertise_the_extension(_app: Application) {
    let discover = server().test().request("server/discover", json!({})).await;
    assert_eq!(
        discover.result()["capabilities"]["extensions"]["io.modelcontextprotocol/skills"],
        json!({})
    );

    common::weather()
        .test()
        .request("skills/list", json!({}))
        .await
        .assert_error_code(-32601);
}

#[laravel::test(app = common::create)]
async fn skills_are_built_from_their_contents(_app: Application) {
    let server = Server::new("Skills").skill(
        Skill::new("deploy", "Deploy the app: staging, then production.", "# Deploy")
            .file("references/steps.md", "1. Ship it.\n"),
    );
    let skill_md = "---\nname: deploy\ndescription: \"Deploy the app: staging, then production.\"\n---\n\n# Deploy\n";

    let list = server.test().request("skills/list", json!({})).await;
    list.assert_ok();
    let entry = &list.result()["skills"][0];
    assert_eq!(entry["uri"], "skill://deploy/SKILL.md");
    assert_eq!(
        entry["frontmatter"],
        json!({ "name": "deploy", "description": "Deploy the app: staging, then production." })
    );
    assert_eq!(entry["resources"][0]["uri"], "skill://deploy/SKILL.md");
    assert_eq!(entry["resources"][0]["size"], skill_md.len());
    assert_eq!(entry["resources"][1]["uri"], "skill://deploy/references/steps.md");
    assert_eq!(entry["resources"][1]["size"], 12);

    let get = server
        .test()
        .request("skills/get", json!({ "uri": "skill://deploy/SKILL.md" }))
        .await;
    assert_eq!(&get.result()["skill"], entry);

    assert_eq!(server.test().resource("skill://deploy/SKILL.md").await.text(), skill_md);
    server
        .test()
        .resource("skill://deploy/references/steps.md")
        .await
        .assert_ok()
        .assert_see("1. Ship it.");
    server
        .test()
        .resource("skill://deploy/missing.md")
        .await
        .assert_error_code(-32602);
}

#[laravel::test(app = common::create)]
async fn skills_may_be_built_for_each_request(_app: Application) {
    // Skills kept elsewhere, such as in a database, which change while the server runs.
    let stored = std::sync::Arc::new(std::sync::Mutex::new(vec![("deploy", "Deploy the app.")]));
    let source = stored.clone();
    let server = Server::new("Skills").skills_for(move |_request| {
        let skills: Vec<Skill> = source
            .lock()
            .unwrap()
            .iter()
            .map(|(name, description)| Skill::new(*name, *description, format!("# {name}")))
            .collect();
        async move { Ok(skills) }
    });

    let discover = server.test().request("server/discover", json!({})).await;
    assert_eq!(
        discover.result()["capabilities"]["extensions"],
        json!({ "io.modelcontextprotocol/skills": {} })
    );
    let list = server.test().request("skills/list", json!({})).await;
    assert_eq!(list.result()["skills"].as_array().map(Vec::len), Some(1));

    stored.lock().unwrap().push(("rollback", "Roll the app back."));
    let list = server.test().request("skills/list", json!({})).await;
    assert_eq!(list.result()["skills"][1]["uri"], "skill://rollback/SKILL.md");
    server
        .test()
        .resource("skill://rollback/SKILL.md")
        .await
        .assert_ok()
        .assert_see("# rollback");
}
