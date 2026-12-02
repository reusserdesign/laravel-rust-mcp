//! The `mcp:start` and `mcp:inspector` commands.

use laravel::console::{Console, clap};
use laravel::container::Inject;

use crate::Servers;

/// Start a local MCP server over stdin and stdout. MCP clients run this for you.
#[derive(clap::Parser)]
#[command(name = "mcp:start")]
pub struct Start {
    /// The handle the server is registered under with `Mcp::local`.
    handle: String,
}

#[laravel::console::command(long_running)]
impl Start {
    async fn handle(self, servers: Inject<Servers>) -> laravel::Result<u8> {
        let Some(server) = servers.local.get(&self.handle) else {
            let handles = servers.local.keys().cloned().collect::<Vec<_>>().join(", ");
            return Err(laravel::Error::msg(format!(
                "No local MCP server is registered as `{}`. Registered: {}.",
                self.handle,
                if handles.is_empty() { "none" } else { &handles }
            )));
        };

        crate::serve_stdio(server.clone(), tokio::io::stdin(), tokio::io::stdout()).await?;
        Ok(0)
    }
}

/// Open the MCP Inspector for a server, to try its tools, resources, and prompts.
#[derive(clap::Parser)]
#[command(name = "mcp:inspector")]
pub struct Inspector {
    /// A local server's handle, or a web server's path such as `/mcp/weather`.
    server: String,
}

#[laravel::console::command]
impl Inspector {
    async fn handle(self, console: &mut Console, servers: Inject<Servers>) -> laravel::Result<u8> {
        let path = format!("/{}", self.server.trim_start_matches('/'));

        let arguments: Vec<String> = if servers.local.contains_key(&self.server) {
            let executable = std::env::current_exe()?.to_string_lossy().into_owned();
            console.info(format!(
                "Starting the MCP Inspector for the local server `{}`.",
                self.server
            ));
            console.note("Command", &executable);
            console.note("Arguments", format!("mcp:start {}", self.server));
            vec![executable, "mcp:start".into(), self.server.clone()]
        } else if servers.web.contains_key(&path) {
            let url = crate::content::app_url(&path);
            console.info(format!("Starting the MCP Inspector for the web server at {url}."));
            console.note("Transport", "Streamable HTTP");
            console.note("URL", &url);
            console.note("Auth", "Add an Authorization header if the route requires one.");
            Vec::new()
        } else {
            let mut known: Vec<String> = servers.local.keys().cloned().collect();
            known.extend(servers.web.keys().cloned());
            console.error(format!(
                "No MCP server is registered as `{}`. Registered: {}.",
                self.server,
                if known.is_empty() {
                    "none".to_owned()
                } else {
                    known.join(", ")
                }
            ));
            return Ok(1);
        };

        let status = laravel::task::spawn_blocking(move || {
            std::process::Command::new("npx")
                .arg("@modelcontextprotocol/inspector")
                .args(arguments)
                .status()
        })
        .await??;

        Ok(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
    }
}
