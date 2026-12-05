//! `make:mcp-*` commands, which write a new server, tool, resource, prompt, app, or skill into
//! the application.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use laravel::console::{Console, clap};

use crate::naming::{headline, kebab_name, snake_name};

/// What a generator writes: the file, and the module that declares it.
struct Generated {
    /// The file's path, relative to the application's base path.
    path: String,
    contents: String,
    /// The `mod.rs` chain that declares the file, from `src/mcp` down.
    modules: Vec<(String, String)>,
}

fn base_path() -> PathBuf {
    laravel::config().app.base_path.clone()
}

/// Write a generated file and declare its modules, refusing to overwrite.
fn write(console: &mut Console, generated: &Generated) -> laravel::Result<u8> {
    let base = base_path();
    let file = base.join(&generated.path);

    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut handle = match fs::OpenOptions::new().write(true).create_new(true).open(&file) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            console.error(format!("`{}` already exists.", generated.path));
            return Ok(1);
        }
        Err(error) => return Err(error.into()),
    };
    handle.write_all(generated.contents.as_bytes())?;

    for (module_file, declaration) in &generated.modules {
        declare(&base.join(module_file), declaration)?;
    }

    console.success(format!("Created `{}`.", generated.path));

    let lib = base.join("src/lib.rs");
    let declared = fs::read_to_string(&lib)
        .map(|source| {
            source
                .lines()
                .any(|line| line.trim().trim_start_matches("pub ") == "mod mcp;")
        })
        .unwrap_or(false);
    if !generated.modules.is_empty() && !declared {
        console.note("Next", "Add `pub mod mcp;` to src/lib.rs so the new module compiles.");
    }

    Ok(0)
}

/// Add `declaration`, such as `pub mod tools;`, to a module file unless it's there.
fn declare(module_file: &Path, declaration: &str) -> laravel::Result<()> {
    let existing = fs::read_to_string(module_file).unwrap_or_default();
    if existing.lines().any(|line| line.trim() == declaration) {
        return Ok(());
    }
    if let Some(parent) = module_file.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut lines: Vec<&str> = existing.lines().filter(|line| !line.trim().is_empty()).collect();
    lines.push(declaration);
    lines.sort_unstable();
    fs::write(module_file, format!("{}\n", lines.join("\n")))?;
    Ok(())
}

/// A type name as written, such as `CurrentWeatherTool`, checked to be a Rust identifier.
fn type_name(name: &str) -> laravel::Result<String> {
    let name = name.trim();
    let valid = name.chars().next().is_some_and(char::is_alphabetic)
        && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_');
    if !valid {
        return Err(laravel::Error::msg(format!(
            "`{name}` isn't a valid type name. Use a name like `CurrentWeatherTool`."
        )));
    }
    let mut chars = name.chars();
    Ok(chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect()))
}

/// A primitive in `src/mcp/{folder}/{snake}.rs`, declared in `src/mcp/{folder}/mod.rs`.
fn primitive(folder: &str, name: &str, contents: String) -> Generated {
    let module = snake_name(name);
    Generated {
        path: format!("src/mcp/{folder}/{module}.rs"),
        contents,
        modules: vec![
            ("src/mcp/mod.rs".into(), format!("pub mod {folder};")),
            (format!("src/mcp/{folder}/mod.rs"), format!("pub mod {module};")),
        ],
    }
}

/// Create a new MCP server.
#[derive(clap::Parser)]
#[command(name = "make:mcp-server")]
pub struct MakeServer {
    /// The server's name, such as `WeatherServer`.
    name: String,
}

#[laravel::console::command]
impl MakeServer {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = type_name(&self.name)?;
        let function = snake_name(
            name.strip_suffix("Server")
                .filter(|rest| !rest.is_empty())
                .unwrap_or(&name),
        );
        let title = headline(&name);

        let contents = format!(
            r###"use laravel_mcp::Server;

/// The `{title}` MCP server. Register it in src/app.rs:
///
/// ```ignore
/// providers.add(laravel_mcp::Mcp::new().web("/mcp/{kebab}", crate::mcp::servers::{function}::{function}()));
/// ```
pub fn {function}() -> Server {{
    Server::new("{title}")
        .version("0.0.1")
        .instructions("Describe where a model should start and in what order to call the tools.")
    // .tool(crate::mcp::tools::current_weather_tool::CurrentWeatherTool)
}}
"###,
            kebab = function.replace('_', "-"),
        );

        let mut generated = primitive("servers", &name, contents);
        generated.path = format!("src/mcp/servers/{function}.rs");
        generated.modules[1].1 = format!("pub mod {function};");
        write(console, &generated)
    }
}

/// Create a new MCP tool.
#[derive(clap::Parser)]
#[command(name = "make:mcp-tool")]
pub struct MakeTool {
    /// The tool's type name, such as `CurrentWeatherTool`.
    name: String,
}

#[laravel::console::command]
impl MakeTool {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = type_name(&self.name)?;
        let advertised = kebab_name(&name, "Tool");

        let contents = format!(
            r###"use laravel_mcp::{{JsonSchema, Request, Response, Tool, ToolAnnotations}};

/// Advertised as `{advertised}`.
pub struct {name};

impl Tool for {name} {{
    fn description(&self) -> String {{
        "Describe what the tool does and when a model should call it.".into()
    }}

    fn schema(&self) -> JsonSchema {{
        JsonSchema::object().property(
            "query",
            JsonSchema::string().description("Describe the argument.").required(),
        )
    }}

    fn annotations(&self) -> ToolAnnotations {{
        ToolAnnotations::new().read_only()
    }}

    async fn handle(&self, request: Request) -> laravel::Result<Response> {{
        let query = request.string("query").unwrap_or_default();

        Ok(Response::text(format!("You asked for {{query}}.")))
    }}
}}
"###
        );

        write(console, &primitive("tools", &name, contents))
    }
}

/// Create a new MCP resource.
#[derive(clap::Parser)]
#[command(name = "make:mcp-resource")]
pub struct MakeResource {
    /// The resource's type name, such as `WeatherGuidelinesResource`.
    name: String,
}

#[laravel::console::command]
impl MakeResource {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = type_name(&self.name)?;
        let advertised = kebab_name(&name, "Resource");

        let contents = format!(
            r###"use laravel_mcp::{{Request, Resource, Response}};

/// Served at `file://resources/{advertised}`.
pub struct {name};

impl Resource for {name} {{
    fn description(&self) -> String {{
        "Describe what the resource holds.".into()
    }}

    fn mime_type(&self) -> String {{
        "text/markdown".into()
    }}

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {{
        Ok(Response::text("# {title}"))
    }}
}}
"###,
            title = headline(&name),
        );

        write(console, &primitive("resources", &name, contents))
    }
}

/// Create a new MCP prompt.
#[derive(clap::Parser)]
#[command(name = "make:mcp-prompt")]
pub struct MakePrompt {
    /// The prompt's type name, such as `DescribeWeatherPrompt`.
    name: String,
}

#[laravel::console::command]
impl MakePrompt {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = type_name(&self.name)?;
        let advertised = kebab_name(&name, "Prompt");

        let contents = format!(
            r###"use laravel_mcp::{{Argument, Content, Prompt, Request, Response}};

/// Advertised as `{advertised}`.
pub struct {name};

impl Prompt for {name} {{
    fn description(&self) -> String {{
        "Describe what the prompt is for.".into()
    }}

    fn arguments(&self) -> Vec<Argument> {{
        vec![Argument::new("topic", "Describe the argument.").required()]
    }}

    async fn handle(&self, request: Request) -> laravel::Result<Response> {{
        let topic = request.string("topic").unwrap_or_default();

        Ok(Response::many([
            Content::text("You are a helpful assistant.").as_assistant(),
            Content::text(format!("Tell me about {{topic}}.")),
        ]))
    }}
}}
"###
        );

        write(console, &primitive("prompts", &name, contents))
    }
}

/// Create a new MCP App: interactive HTML a tool renders.
#[derive(clap::Parser)]
#[command(name = "make:mcp-app")]
pub struct MakeApp {
    /// The app's type name, such as `WeatherDashboardApp`.
    name: String,
}

#[laravel::console::command]
impl MakeApp {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = type_name(&self.name)?;
        let advertised = kebab_name(&name, "App");

        let contents = format!(
            r###"use laravel_mcp::{{App, AppMeta, Library, Request, Response}};

/// Served at `ui://resources/{advertised}`. Register it with `Server::app({name})`, and link a
/// tool to it with `fn app(&self) -> Option<AppLink> {{ Some(AppLink::to(&{name})) }}`.
pub struct {name};

impl App for {name} {{
    fn description(&self) -> String {{
        "Describe what the app shows.".into()
    }}

    fn meta(&self) -> AppMeta {{
        AppMeta::new().libraries([Library::Tailwind])
    }}

    async fn handle(&self, _request: Request) -> laravel::Result<Response> {{
        Ok(self
            .page()
            .head(
                r##"<script type="module">
    createMcpApp(async (app) => {{
        app.autoResize();
        app.onToolResult((result) => {{
            document.getElementById('output').textContent = result.content?.[0]?.text ?? '';
        }});
    }});
</script>"##,
            )
            .body(r##"<main class="p-4"><p id="output">Loading…</p></main>"##)
            .into())
    }}
}}
"###
        );

        write(console, &primitive("apps", &name, contents))
    }
}

/// Create a new agent skill: a SKILL.md for clients that read skills.
#[derive(clap::Parser)]
#[command(name = "make:mcp-skill")]
pub struct MakeSkill {
    /// The skill's name, such as `release-checklist`.
    name: String,
}

#[laravel::console::command]
impl MakeSkill {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let name = kebab_name(&self.name, "Skill");
        if name.is_empty() {
            return Err(laravel::Error::msg(
                "Give the skill a name, such as `release-checklist`.",
            ));
        }

        let contents = format!(
            "---\nname: {name}\ndescription: Describe when to use this skill, in one sentence.\n---\n# {title}\n\nWrite the instructions here. Link supporting files in this directory, such as [the checklist](references/checklist.md).\n",
            title = headline(&self.name),
        );
        let generated = Generated {
            path: format!("resources/skills/{name}/SKILL.md"),
            contents,
            modules: Vec::new(),
        };

        let status = write(console, &generated)?;
        if status == 0 {
            console.note(
                "Register",
                format!(
                    "Server::new(..).skill(laravel_mcp::Skill::from_files(\"{name}\", [(\"SKILL.md\", include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/resources/skills/{name}/SKILL.md\")))]))"
                ),
            );
        }
        Ok(status)
    }
}
