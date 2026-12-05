use std::path::{Path, PathBuf};

use laravel::testing::prelude::*;
use laravel_mcp::Mcp;

/// An application whose base path is a fresh temporary directory, so generators write there.
fn app(name: &str) -> (Application, PathBuf) {
    let base = std::env::temp_dir().join(format!("laravel-mcp-generators-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(base.join("src/lib.rs"), "pub mod app;\n").unwrap();

    let app = Application::configure()
        .for_testing(base.to_str().unwrap())
        .with_providers(|providers| {
            providers.add(Mcp::new());
        })
        .create();
    (app, base)
}

fn read(base: &Path, path: &str) -> String {
    std::fs::read_to_string(base.join(path)).unwrap_or_else(|error| panic!("can't read `{path}`: {error}"))
}

#[laravel::test]
async fn tools_are_written_and_declared() {
    let (app, base) = app("tool");

    app.command("make:mcp-tool CurrentWeatherTool")
        .await
        .assert_successful()
        .assert_error_output_contains("Created `src/mcp/tools/current_weather_tool.rs`.")
        .assert_error_output_contains("Add `pub mod mcp;` to src/lib.rs");

    let tool = read(&base, "src/mcp/tools/current_weather_tool.rs");
    assert!(tool.contains("pub struct CurrentWeatherTool;"));
    assert!(tool.contains("impl Tool for CurrentWeatherTool"));
    assert!(tool.contains("Advertised as `current-weather`."));
    assert!(tool.contains("format!(\"You asked for {query}.\")"));
    assert_eq!(read(&base, "src/mcp/mod.rs"), "pub mod tools;\n");
    assert_eq!(read(&base, "src/mcp/tools/mod.rs"), "pub mod current_weather_tool;\n");

    app.command("make:mcp-tool ForecastTool").await.assert_successful();
    assert_eq!(
        read(&base, "src/mcp/tools/mod.rs"),
        "pub mod current_weather_tool;\npub mod forecast_tool;\n"
    );

    app.command("make:mcp-tool CurrentWeatherTool")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("already exists");
}

#[laravel::test]
async fn every_primitive_has_a_generator() {
    let (app, base) = app("all");
    std::fs::write(base.join("src/lib.rs"), "pub mod mcp;\n").unwrap();

    for command in [
        "make:mcp-server WeatherServer",
        "make:mcp-resource WeatherGuidelinesResource",
        "make:mcp-prompt DescribeWeatherPrompt",
        "make:mcp-app WeatherDashboardApp",
        "make:mcp-skill release-checklist",
    ] {
        app.command(command)
            .await
            .assert_successful()
            .assert_error_output_missing("Add `pub mod mcp;`");
    }

    assert!(read(&base, "src/mcp/servers/weather.rs").contains("pub fn weather() -> Server"));
    assert!(read(&base, "src/mcp/servers/weather.rs").contains("Server::new(\"Weather Server\")"));
    assert!(
        read(&base, "src/mcp/resources/weather_guidelines_resource.rs")
            .contains("impl Resource for WeatherGuidelinesResource")
    );
    assert!(
        read(&base, "src/mcp/prompts/describe_weather_prompt.rs").contains("impl Prompt for DescribeWeatherPrompt")
    );
    assert!(read(&base, "src/mcp/apps/weather_dashboard_app.rs").contains("impl App for WeatherDashboardApp"));
    assert!(read(&base, "resources/skills/release-checklist/SKILL.md").starts_with("---\nname: release-checklist\n"));
    assert_eq!(
        read(&base, "src/mcp/mod.rs"),
        "pub mod apps;\npub mod prompts;\npub mod resources;\npub mod servers;\n"
    );
}

#[laravel::test]
async fn names_must_be_identifiers() {
    let (app, _base) = app("invalid");

    app.command_args(["make:mcp-tool", "not a name"])
        .await
        .assert_failed()
        .assert_error_output_contains("isn't a valid type name");
}
