//! The package's settings, a config section read from the environment.
//!
//! ```ini
//! # Web pages on these origins may call MCP endpoints, besides the application's own.
//! MCP_ALLOWED_ORIGINS=https://inspector.example.com
//!
//! # Where clients get access tokens. Setting it publishes OAuth protected resource metadata.
//! MCP_AUTHORIZATION_SERVERS=https://auth.example.com
//! MCP_SCOPES=mcp:read,mcp:write
//! ```

use laravel::config::Env;

/// The MCP settings.
#[derive(Debug, Clone, Default)]
pub struct McpConfig {
    /// Origins whose web pages may call the MCP endpoints, besides the application's own. `*`
    /// allows any. Read from `MCP_ALLOWED_ORIGINS`, separated by commas.
    pub allowed_origins: Vec<String>,
    /// The OAuth authorization servers that issue access tokens for the MCP endpoints, such as
    /// `https://auth.example.com`. When set, `/.well-known/oauth-protected-resource` names them
    /// and a `401` points clients there. Read from `MCP_AUTHORIZATION_SERVERS`.
    pub authorization_servers: Vec<String>,
    /// The scopes the protected resource metadata advertises. Read from `MCP_SCOPES`.
    pub scopes: Vec<String>,
}

impl McpConfig {
    pub(crate) fn from_env(env: &Env) -> Self {
        Self {
            allowed_origins: list(env, "MCP_ALLOWED_ORIGINS"),
            authorization_servers: list(env, "MCP_AUTHORIZATION_SERVERS"),
            scopes: list(env, "MCP_SCOPES"),
        }
    }
}

fn list(env: &Env, key: &str) -> Vec<String> {
    env.get::<String>(key)
        .unwrap_or_default()
        .split([',', ' '])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_read_from_the_environment() {
        let config = McpConfig::from_env(&Env::from_iter([
            ("MCP_ALLOWED_ORIGINS", "https://a.test, https://b.test"),
            ("MCP_SCOPES", "mcp:read mcp:write"),
        ]));

        assert_eq!(config.allowed_origins, ["https://a.test", "https://b.test"]);
        assert!(config.authorization_servers.is_empty());
        assert_eq!(config.scopes, ["mcp:read", "mcp:write"]);
    }
}
