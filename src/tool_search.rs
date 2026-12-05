//! Searchable tool catalogs: tools a server offers through `search_tools` and `execute_tools`
//! instead of listing each one, which keeps a large server's tool list short.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::dispatch::tool_result;
use crate::tool::ErasedTool;
use crate::{JsonSchema, Request, Response, Server, Tool, ToolAnnotations};

/// How much one `execute_tools` or `search_tools` call may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSearchLimits {
    /// The most tool calls one `execute_tools` call may make. Defaults to 25.
    pub max_tool_calls: usize,
    /// The largest output, in bytes of JSON, either tool returns. Defaults to 64 KiB.
    pub max_output_bytes: usize,
}

impl Default for ToolSearchLimits {
    fn default() -> Self {
        Self {
            max_tool_calls: 25,
            max_output_bytes: 65_536,
        }
    }
}

/// `search_tools`: finds catalog tools by name, description, and input schema.
pub(crate) struct SearchTools {
    pub server: Server,
}

/// `execute_tools`: calls catalog tools that `search_tools` found.
pub(crate) struct ExecuteTools {
    pub server: Server,
}

impl Tool for SearchTools {
    fn name(&self) -> String {
        "search_tools".into()
    }

    fn title(&self) -> String {
        "Search Tools".into()
    }

    fn description(&self) -> String {
        "Search the tools available through execute_tools. Returns exact tool names, descriptions, and complete input \
         schemas. An empty query browses the catalog."
            .into()
    }

    fn schema(&self) -> JsonSchema {
        JsonSchema::object()
            .property(
                "query",
                JsonSchema::string()
                    .max(4096)
                    .description("Search terms. An empty query browses the catalog."),
            )
            .property(
                "limit",
                JsonSchema::integer()
                    .min(1)
                    .max(50)
                    .description("Maximum results to return. Defaults to 10."),
            )
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::new().read_only()
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let query = request.string("query").unwrap_or_default();
        if query.len() > 4096 {
            return Err(laravel::abort_with(
                422,
                "The query may not be longer than 4096 characters.",
            ));
        }
        let limit = match request.get("limit") {
            None | Some(Value::Null) => 10,
            Some(_) => match request.integer("limit") {
                Some(limit @ 1..=50) => usize::try_from(limit).unwrap_or(10),
                _ => {
                    return Err(laravel::abort_with(
                        422,
                        "The limit must be an integer between 1 and 50.",
                    ));
                }
            },
        };

        let result = search(&self.server, &request, query, limit).await;
        Ok(respond(&result))
    }
}

impl Tool for ExecuteTools {
    fn name(&self) -> String {
        "execute_tools".into()
    }

    fn title(&self) -> String {
        "Execute Tools".into()
    }

    fn description(&self) -> String {
        "Execute one or more independent catalog tools synchronously in order. Pass \
         {\"calls\":[{\"name\":\"tool_name\",\"arguments\":{\"key\":\"value\"}}]} using exact names and arguments \
         returned by search_tools. Execution stops on the first error. If a call depends on a previous result, invoke \
         execute_tools again with a new calls array."
            .into()
    }

    fn schema(&self) -> JsonSchema {
        let call = JsonSchema::object()
            .property(
                "name",
                JsonSchema::string()
                    .max(255)
                    .description("The exact tool name returned by search_tools.")
                    .required(),
            )
            .property(
                "arguments",
                JsonSchema::object().description("Arguments matching the tool input schema."),
            )
            .without_additional_properties();

        JsonSchema::object().property(
            "calls",
            JsonSchema::array()
                .items(call)
                .min(1)
                .max(self.server.inner.search_limits.max_tool_calls)
                .description("Independent tool calls to execute synchronously in order.")
                .required(),
        )
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::new().open_world(true)
    }

    async fn handle(&self, request: Request) -> laravel::Result<Response> {
        let limits = self.server.inner.search_limits;
        let Some(calls) = request.get("calls").and_then(Value::as_array) else {
            return Err(laravel::abort_with(
                422,
                "The calls field is required and must be a list.",
            ));
        };
        if calls.is_empty() || calls.len() > limits.max_tool_calls {
            return Err(laravel::abort_with(
                422,
                format!(
                    "The calls field must have between 1 and {} items.",
                    limits.max_tool_calls
                ),
            ));
        }

        let mut parsed = Vec::with_capacity(calls.len());
        for (index, call) in calls.iter().enumerate() {
            let Some(name) = call.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()) else {
                return Err(laravel::abort_with(
                    422,
                    format!("The calls.{index}.name field is required."),
                ));
            };
            let arguments = match call.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(arguments)) => arguments.clone(),
                Some(_) => {
                    return Err(laravel::abort_with(
                        422,
                        format!("The calls.{index}.arguments field must be an object."),
                    ));
                }
            };
            parsed.push((name.to_owned(), arguments));
        }

        Ok(respond(&execute(&self.server, &request, parsed).await))
    }
}

/// The JSON a catalog tool answers with, as text.
fn respond(result: &Value) -> Response {
    let text = serde_json::to_string(result).unwrap_or_default();
    if result.get("ok") == Some(&Value::Bool(false)) {
        Response::error(text)
    } else {
        Response::text(text)
    }
}

fn size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

fn terms(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_owned)
        .collect()
}

fn output_limit_exceeded(limits: ToolSearchLimits, completed: usize, attempted: usize) -> Value {
    json!({
        "ok": false,
        "error": {
            "kind": "OutputLimitExceeded",
            "message": format!("The tool output exceeded {} bytes.", limits.max_output_bytes),
        },
        "completedToolCalls": completed,
        "attemptedToolCalls": attempted,
    })
}

/// The catalog tools offered for this request.
async fn offered(server: &Server, request: &Request) -> Vec<Arc<dyn ErasedTool>> {
    let mut tools = Vec::new();
    for tool in &server.inner.catalog {
        if tool.should_register(request).await {
            tools.push(tool.clone());
        }
    }
    tools
}

async fn search(server: &Server, request: &Request, query: &str, limit: usize) -> Value {
    let limits = server.inner.search_limits;
    let terms = terms(query);

    let mut candidates: Vec<(usize, usize, Value)> = offered(server, request)
        .await
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let definition = tool.definition();
            let name = tool.name().to_lowercase();
            let description = definition["description"].as_str().unwrap_or_default().to_lowercase();
            let schema = definition["inputSchema"].clone();
            let schema_text = schema.to_string().to_lowercase();

            let mut score = if !terms.is_empty() && terms == self::terms(&name) {
                8
            } else {
                0
            };
            for term in &terms {
                score += if name.contains(term.as_str()) { 4 } else { 0 };
                score += if description.contains(term.as_str()) { 2 } else { 0 };
                score += usize::from(schema_text.contains(term.as_str()));
            }

            let mut entry = json!({
                "name": tool.name(),
                "description": definition["description"],
                "inputSchema": schema,
            });
            if let Some(annotations) = definition.get("annotations") {
                entry["annotations"] = annotations.clone();
            }
            (index, score, entry)
        })
        .filter(|(_, score, _)| terms.is_empty() || *score > 0)
        .collect();
    candidates.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));

    let mut has_more = candidates.len() > limit;
    let mut used = size(&json!({ "ok": true, "tools": [], "hasMore": false }));
    let mut tools = Vec::new();
    for (_, _, entry) in candidates.into_iter().take(limit) {
        used += size(&entry) + 1;
        if used > limits.max_output_bytes {
            if tools.is_empty() {
                return output_limit_exceeded(limits, 0, 0);
            }
            has_more = true;
            break;
        }
        tools.push(entry);
    }

    json!({ "ok": true, "tools": tools, "hasMore": has_more })
}

/// Run the calls in order, stopping at the first error.
async fn execute(server: &Server, parent: &Request, calls: Vec<(String, Map<String, Value>)>) -> Value {
    let limits = server.inner.search_limits;
    let tools = offered(server, parent).await;
    let mut results: Vec<Value> = Vec::new();
    let mut used = size(&json!({ "ok": true, "results": [] }));

    for (index, (name, arguments)) in calls.into_iter().enumerate() {
        let mut request = parent.clone();
        request.arguments = arguments;

        let result = match tools.iter().find(|tool| tool.name() == name) {
            Some(tool) => tool_result(&server.invoke(tool.clone(), request).await),
            None => {
                let known = server.inner.catalog.iter().any(|tool| tool.name() == name);
                let message = if known {
                    format!("Tool [{name}] is not available.")
                } else {
                    format!("Tool [{name}] was not found in the catalog.")
                };
                tool_result(&Response::error(message))
            }
        };

        let failed = result["isError"] == Value::Bool(true);
        let mut entry = Map::new();
        entry.insert("name".into(), name.into());
        if let Value::Object(result) = result {
            entry.extend(result);
        }
        let entry = Value::Object(entry);

        used += size(&entry) + 1;
        results.push(entry);
        if used > limits.max_output_bytes {
            return output_limit_exceeded(limits, results.len(), index + 1);
        }
        if failed {
            return json!({ "ok": false, "results": results });
        }
    }

    json!({ "ok": true, "results": results })
}
