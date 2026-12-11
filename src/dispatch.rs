//! Answering JSON-RPC requests, whatever transport they arrive on.

use std::any::Any;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use crate::content::{Body, Content};
use crate::protocol::{Incoming, LEGACY_PROTOCOL_VERSIONS, MODERN_PROTOCOL_VERSIONS, RpcError, meta, result_message};
use crate::request::{Notifier, Request};
use crate::{Response, Server};

/// The methods whose results carry cache hints.
const CACHEABLE: [&str; 8] = [
    "server/discover",
    "skills/list",
    "skills/get",
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
    "resources/read",
];

/// What a transport knows about the request besides its message.
#[derive(Clone, Default)]
pub(crate) struct Call {
    pub http: Option<Arc<laravel::http::Request>>,
    pub actor: Option<Arc<dyn Any + Send + Sync>>,
    pub notifier: Option<Notifier>,
}

impl Server {
    /// Answer one message: the response to send, or `None` for a notification.
    pub(crate) async fn handle(&self, incoming: Incoming, call: Call) -> Option<Value> {
        let id = incoming.id.clone()?;

        if incoming.is_modern()
            && let Err(error) = incoming.check_modern()
        {
            return Some(error.into_message(Some(&id)));
        }

        Some(match self.answer(&incoming, &call).await {
            Ok(result) => result_message(&id, self.finish(&incoming, result)),
            Err(error) => error.into_message(Some(&id)),
        })
    }

    /// Answer a raw JSON message, as stdio and tests read it.
    pub(crate) async fn handle_value(&self, message: Value, call: Call) -> Option<Value> {
        match Incoming::parse(message) {
            Ok(incoming) => self.handle(incoming, call).await,
            Err((id, error)) => Some(error.into_message(id.as_ref())),
        }
    }

    /// Add what every result carries: its type, the server's identity, and cache hints.
    fn finish(&self, incoming: &Incoming, result: Value) -> Value {
        let Value::Object(result) = result else {
            return result;
        };

        let mut finished = Map::new();
        finished.insert("resultType".into(), "complete".into());

        let retried = incoming.params.contains_key("inputResponses") || incoming.params.contains_key("requestState");
        if CACHEABLE.contains(&incoming.method.as_str()) && !retried {
            let cacheable = self
                .inner
                .method_cache
                .get(&incoming.method)
                .copied()
                .unwrap_or(self.inner.cache);
            for (key, value) in cacheable.to_fields() {
                finished.insert(key.into(), value);
            }
        }

        finished.extend(result);

        let mut result_meta = match finished.remove("_meta") {
            Some(Value::Object(meta)) => meta,
            _ => Map::new(),
        };
        result_meta.insert(meta::SERVER_INFO.into(), self.implementation());
        finished.insert("_meta".into(), Value::Object(result_meta));

        Value::Object(finished)
    }

    async fn answer(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let params = &incoming.params;

        match incoming.method.as_str() {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "server/discover" => Ok(self.discover()),
            "tools/list" => self.list_tools(incoming, call).await,
            "tools/call" => self.call_tool(incoming, call).await,
            "resources/list" => self.list_resources(incoming, call, false).await,
            "resources/templates/list" => self.list_resources(incoming, call, true).await,
            "resources/read" => self.read_resource(incoming, call).await,
            "prompts/list" => self.list_prompts(incoming, call).await,
            "prompts/get" => self.get_prompt(incoming, call).await,
            "completion/complete" => self.complete(incoming, call).await,
            "subscriptions/listen" => Ok(self.listen(incoming, call)),
            "skills/list" if self.has_skills() => self.list_skills(incoming, call).await,
            "skills/get" if self.has_skills() => self.get_skill(incoming, call).await,
            method => Err(RpcError::new(
                crate::protocol::code::METHOD_NOT_FOUND,
                format!("The method [{method}] was not found."),
            )),
        }
    }

    fn initialize(&self, params: &Map<String, Value>) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = requested
            .filter(|version| LEGACY_PROTOCOL_VERSIONS.contains(version))
            .unwrap_or(LEGACY_PROTOCOL_VERSIONS[0]);

        let mut result = json!({
            "protocolVersion": version,
            "capabilities": self.capabilities(),
            "serverInfo": self.implementation(),
        });
        if let Some(instructions) = &self.inner.instructions {
            result["instructions"] = instructions.clone().into();
        }
        result
    }

    fn discover(&self) -> Value {
        let mut result = json!({
            "supportedVersions": MODERN_PROTOCOL_VERSIONS,
            "capabilities": self.capabilities(),
        });
        if let Some(instructions) = &self.inner.instructions {
            result["instructions"] = instructions.clone().into();
        }
        result
    }

    /// The request a tool, resource, or prompt sees.
    fn request(incoming: &Incoming, call: &Call, arguments: Map<String, Value>) -> Request {
        Request {
            arguments,
            uri: None,
            meta: incoming.meta().cloned().unwrap_or_default(),
            http: call.http.clone(),
            actor: call.actor.clone(),
            notifier: call.notifier.clone(),
        }
    }

    async fn list_tools(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let request = Self::request(incoming, call, Map::new());
        let mut tools = Vec::new();
        for tool in self.listed_tools() {
            if tool.should_register(&request).await {
                tools.push(tool.definition());
            }
        }
        self.paginate(incoming, "tools", tools)
    }

    async fn call_tool(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let name = required_string(&incoming.params, "name")?;
        let arguments = arguments(&incoming.params)?;
        let request = Self::request(incoming, call, arguments);

        let mut found = None;
        for tool in self.listed_tools() {
            if tool.name() == name && tool.should_register(&request).await {
                found = Some(tool);
                break;
            }
        }
        let Some(tool) = found else {
            return Err(RpcError::invalid_params(format!("Tool [{name}] not found.")));
        };

        Ok(tool_result(&self.invoke(tool, request).await))
    }

    async fn list_resources(&self, incoming: &Incoming, call: &Call, templates: bool) -> Result<Value, RpcError> {
        let request = Self::request(incoming, call, Map::new());
        let mut resources = Vec::new();
        for resource in &self.inner.resources {
            if resource.template().is_some() == templates && resource.should_register(&request).await {
                resources.push(resource.definition());
            }
        }
        if !templates {
            for skill in &self.skills(&request).await {
                if skill.offered(&request).await {
                    resources.push(skill.resource());
                }
            }
        }
        let key = if templates { "resourceTemplates" } else { "resources" };
        self.paginate(incoming, key, resources)
    }

    async fn read_resource(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let uri = required_string(&incoming.params, "uri")?;
        let mut request = Self::request(incoming, call, Map::new());
        request.uri = Some(uri.to_owned());

        let mut found = None;
        for resource in &self.inner.resources {
            if resource.template().is_none() && resource.uri() == uri && resource.should_register(&request).await {
                found = Some((resource.clone(), Map::new()));
                break;
            }
        }
        if found.is_none() {
            for resource in &self.inner.resources {
                if let Some(variables) = resource.template().and_then(|template| template.matches(uri))
                    && resource.should_register(&request).await
                {
                    found = Some((resource.clone(), variables));
                    break;
                }
            }
        }
        let Some((resource, variables)) = found else {
            for skill in &self.skills(&request).await {
                if let Some(contents) = skill.read(uri)
                    && skill.offered(&request).await
                {
                    return Ok(json!({ "contents": [contents] }));
                }
            }
            return Err(RpcError::invalid_params(format!("Resource [{uri}] not found.")));
        };

        request.arguments = variables;
        let mime_type = resource.mime_type();
        let cache = resource.cache();
        let contents_meta = resource.contents_meta(&request);
        let response = resource.read(request).await.map_err(rpc_error)?;
        if response.is_error {
            return Err(RpcError::internal(response.text_content()));
        }
        // A resource's contents are the resource: one embedded in them, as tools and prompts may
        // answer with, is a mistake laravel/mcp refuses.
        if response.content.iter().any(Content::is_embedded) {
            return Err(rpc_error(laravel::Error::msg(format!(
                "resource [{uri}] answered with an embedded resource, which only tools and prompts may return"
            ))));
        }

        let mut result = json!({
            "contents": response.content.iter().map(|content| {
                let mut contents = content.to_resource_contents(uri, &mime_type);
                if let (Some(Value::Object(extra)), Value::Object(contents)) = (&contents_meta, &mut contents) {
                    let meta = contents.entry("_meta").or_insert_with(|| Value::Object(Map::new()));
                    if let Value::Object(meta) = meta {
                        meta.extend(extra.clone());
                    }
                }
                contents
            }).collect::<Vec<_>>(),
        });
        if let Some(cache) = cache {
            for (key, value) in cache.to_fields() {
                result[key] = value;
            }
        }
        if !response.meta.is_empty() {
            result["_meta"] = Value::Object(response.meta);
        }
        Ok(result)
    }

    async fn list_prompts(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let request = Self::request(incoming, call, Map::new());
        let mut prompts = Vec::new();
        for prompt in &self.inner.prompts {
            if prompt.should_register(&request).await {
                prompts.push(prompt.definition());
            }
        }
        self.paginate(incoming, "prompts", prompts)
    }

    async fn get_prompt(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let name = required_string(&incoming.params, "name")?;
        let arguments = arguments(&incoming.params)?;
        let request = Self::request(incoming, call, arguments);

        let mut found = None;
        for prompt in &self.inner.prompts {
            if prompt.name() == name && prompt.should_register(&request).await {
                found = Some(prompt.clone());
                break;
            }
        }
        let Some(prompt) = found else {
            return Err(RpcError::invalid_params(format!("Prompt [{name}] not found.")));
        };

        let description = prompt.description();
        let response = prompt.get(request).await.map_err(rpc_error)?;
        if response.is_error {
            return Err(RpcError::internal(response.text_content()));
        }

        let messages: Vec<Value> = response
            .content
            .iter()
            .map(|content| json!({ "role": content.role, "content": content.to_block() }))
            .collect();
        let mut result = json!({ "description": description, "messages": messages });
        if !response.meta.is_empty() {
            result["_meta"] = Value::Object(response.meta);
        }
        Ok(result)
    }

    async fn complete(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let params = &incoming.params;
        let (Some(reference), Some(argument)) = (
            params.get("ref").and_then(Value::as_object),
            params.get("argument").and_then(Value::as_object),
        ) else {
            return Err(RpcError::invalid_params(
                "Missing required parameters: ref and argument",
            ));
        };
        let name = argument.get("name").and_then(Value::as_str).unwrap_or_default();
        let value = argument.get("value").and_then(Value::as_str).unwrap_or_default();
        let context = params
            .get("context")
            .and_then(|context| context.get("arguments"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let request = Self::request(incoming, call, Map::new());

        let mut values = match reference.get("type").and_then(Value::as_str) {
            Some("ref/prompt") => {
                let prompt_name = reference.get("name").and_then(Value::as_str).unwrap_or_default();
                let mut values = None;
                for prompt in &self.inner.prompts {
                    if prompt.name() == prompt_name && prompt.should_register(&request).await {
                        values = Some(prompt.complete(name, value, &context).await);
                        break;
                    }
                }
                values.ok_or_else(|| RpcError::invalid_params(format!("Prompt [{prompt_name}] not found.")))?
            }
            Some("ref/resource") => {
                let uri = reference.get("uri").and_then(Value::as_str).unwrap_or_default();
                let mut values = None;
                for resource in &self.inner.resources {
                    let matches = resource
                        .template()
                        .map_or_else(|| resource.uri() == uri, |template| template.as_str() == uri);
                    if matches && resource.should_register(&request).await {
                        values = Some(resource.complete(name, value, &context).await);
                        break;
                    }
                }
                values.ok_or_else(|| RpcError::invalid_params(format!("Resource [{uri}] not found.")))?
            }
            _ => {
                return Err(RpcError::invalid_params(
                    "The [ref] must be a ref/prompt or a ref/resource.",
                ));
            }
        };

        let total = values.len();
        values.truncate(100);
        Ok(json!({ "completion": { "values": values, "total": total, "hasMore": total > 100 } }))
    }

    /// Acknowledge a subscription. The server's lists never change, so it agrees to no
    /// notifications and ends the subscription straight away.
    fn listen(&self, incoming: &Incoming, call: &Call) -> Value {
        let id = incoming.id.clone().unwrap_or(Value::Null);
        if let Some(notifier) = &call.notifier {
            let _ = notifier.send(crate::protocol::notification_message(
                "notifications/subscriptions/acknowledged",
                json!({ "_meta": { meta::SUBSCRIPTION_ID: id }, "notifications": {} }),
            ));
        }
        json!({ "_meta": { meta::SUBSCRIPTION_ID: id } })
    }

    async fn list_skills(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let request = Self::request(incoming, call, Map::new());
        let mut skills = Vec::new();
        for skill in &self.skills(&request).await {
            if skill.offered(&request).await {
                skills.push(skill.entry());
            }
        }
        self.paginate(incoming, "skills", skills)
    }

    async fn get_skill(&self, incoming: &Incoming, call: &Call) -> Result<Value, RpcError> {
        let uri = required_string(&incoming.params, "uri")?;
        let request = Self::request(incoming, call, Map::new());
        for skill in &self.skills(&request).await {
            if skill.uri() == uri && skill.offered(&request).await {
                return Ok(json!({ "skill": skill.entry() }));
            }
        }
        Err(RpcError::invalid_params(format!("Skill [{uri}] not found.")))
    }

    /// One page of a listing, from the request's cursor.
    fn paginate(&self, incoming: &Incoming, key: &str, items: Vec<Value>) -> Result<Value, RpcError> {
        let offset = match incoming.params.get("cursor").and_then(Value::as_str) {
            Some(cursor) => decode_cursor(cursor)
                .ok_or_else(|| RpcError::invalid_params("Invalid params: the [cursor] is invalid."))?,
            None => 0,
        };
        let size = self.inner.page_size;

        let mut result = Map::new();
        if offset + size < items.len() {
            result.insert("nextCursor".into(), encode_cursor(offset + size).into());
        }
        result.insert(key.into(), items.into_iter().skip(offset).take(size).collect());
        Ok(Value::Object(result))
    }
}

fn encode_cursor(offset: usize) -> String {
    URL_SAFE_NO_PAD.encode(json!({ "offset": offset }).to_string())
}

fn decode_cursor(cursor: &str) -> Option<usize> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    usize::try_from(value.get("offset")?.as_u64()?).ok()
}

fn required_string<'a>(params: &'a Map<String, Value>, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::invalid_params(format!("Missing [{key}] parameter.")))
}

fn arguments(params: &Map<String, Value>) -> Result<Map<String, Value>, RpcError> {
    match params.get("arguments") {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(arguments)) => Ok(arguments.clone()),
        Some(_) => Err(RpcError::invalid_params(
            "Invalid params: the [arguments] member must be an object.",
        )),
    }
}

/// A tool response as a `tools/call` result.
pub(crate) fn tool_result(response: &Response) -> Value {
    let content: Vec<Value> = response
        .content
        .iter()
        .filter(|content| !matches!(content.body, Body::Blob { .. }))
        .map(crate::content::Content::to_block)
        .collect();

    let mut result = json!({ "content": content, "isError": response.is_error });
    if let Some(structured) = &response.structured {
        result["structuredContent"] = structured.clone();
    }
    if !response.meta.is_empty() {
        result["_meta"] = Value::Object(response.meta.clone());
    }
    result
}

/// The messages of a validation failure, if the error is one.
fn validation_messages(error: &laravel::Error) -> Option<Vec<String>> {
    let invalid = error.downcast_ref::<laravel::validation::InvalidInput>()?;
    let value = serde_json::to_value(invalid).ok()?;
    let errors = value.get("errors").and_then(Value::as_object)?;
    Some(
        errors
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

fn debugging() -> bool {
    laravel::context::Context::current().is_some() && laravel::config().app.debug
}

/// What the model sees when a tool fails.
pub(crate) fn tool_error_message(error: laravel::Error) -> String {
    if let Some(messages) = validation_messages(&error) {
        return messages.join(" ");
    }
    if error.status().is_client_error() || debugging() {
        return error.to_string();
    }

    laravel::report(error);
    "An internal server error occurred.".into()
}

/// A resource or prompt failure as a JSON-RPC error.
pub(crate) fn rpc_error(error: laravel::Error) -> RpcError {
    if let Some(messages) = validation_messages(&error) {
        return RpcError::invalid_params(messages.join(" "));
    }
    if error.status().is_client_error() {
        return RpcError::invalid_params(error.to_string());
    }
    if debugging() {
        return RpcError::internal(error.to_string());
    }

    laravel::report(error);
    RpcError::internal("Something went wrong while processing the request.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip() {
        assert_eq!(decode_cursor(&encode_cursor(15)), Some(15));
        assert_eq!(decode_cursor("not a cursor"), None);
    }
}
