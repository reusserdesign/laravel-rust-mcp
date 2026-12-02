//! A fluent builder for the JSON Schemas that describe tool input and output.

use serde_json::{Map, Value};

/// A JSON Schema, built fluently:
///
/// ```
/// use laravel_mcp::JsonSchema;
///
/// let schema = JsonSchema::object()
///     .property("location", JsonSchema::string().description("The city to get the weather for.").required())
///     .property(
///         "units",
///         JsonSchema::string().one_of(["celsius", "fahrenheit"]).default("celsius"),
///     );
///
/// assert_eq!(schema.to_value()["required"], serde_json::json!(["location"]));
/// ```
///
/// `required` marks a property as required by the object it's added to. `min` and `max` bound a
/// number's value, a string's length, or an array's items, depending on the schema's type. Any
/// other JSON Schema 2020-12 keyword can be set with [`keyword`](Self::keyword).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JsonSchema {
    schema: Map<String, Value>,
    required: bool,
}

impl JsonSchema {
    fn typed(kind: &str) -> Self {
        let mut schema = Map::new();
        schema.insert("type".into(), kind.into());
        Self {
            schema,
            required: false,
        }
    }

    pub fn string() -> Self {
        Self::typed("string")
    }

    pub fn integer() -> Self {
        Self::typed("integer")
    }

    pub fn number() -> Self {
        Self::typed("number")
    }

    pub fn boolean() -> Self {
        Self::typed("boolean")
    }

    /// An array, whose items [`items`](Self::items) describes.
    pub fn array() -> Self {
        Self::typed("array")
    }

    /// An object, whose properties [`property`](Self::property) adds.
    pub fn object() -> Self {
        let mut object = Self::typed("object");
        object.schema.insert("properties".into(), Value::Object(Map::new()));
        object
    }

    /// A schema written out in full, such as one generated from a type. A tool's input schema
    /// must be an object.
    pub fn from_value(schema: Value) -> Self {
        match schema {
            Value::Object(schema) => Self {
                schema,
                required: false,
            },
            _ => <Self as Default>::default(),
        }
    }

    fn kind(&self) -> Option<&str> {
        self.schema.get("type").and_then(Value::as_str)
    }

    #[must_use]
    pub fn title(self, title: impl Into<String>) -> Self {
        self.keyword("title", title.into())
    }

    /// What the value means. Models read it to decide what to pass, so be specific.
    #[must_use]
    pub fn description(self, description: impl Into<String>) -> Self {
        self.keyword("description", description.into())
    }

    /// Mark the property as required by the object it's added to.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Allow `null` as well as the schema's type.
    #[must_use]
    pub fn nullable(mut self) -> Self {
        if let Some(kind) = self.schema.get("type").cloned() {
            let kinds = match kind {
                Value::Array(mut kinds) => {
                    if !kinds.contains(&Value::from("null")) {
                        kinds.push("null".into());
                    }
                    kinds
                }
                kind => vec![kind, "null".into()],
            };
            self.schema.insert("type".into(), Value::Array(kinds));
        }
        self
    }

    #[must_use]
    pub fn default(self, value: impl Into<Value>) -> Self {
        self.keyword("default", value)
    }

    /// The values allowed, as the `enum` keyword.
    #[must_use]
    pub fn one_of<V: Into<Value>>(self, values: impl IntoIterator<Item = V>) -> Self {
        self.keyword("enum", Value::Array(values.into_iter().map(Into::into).collect()))
    }

    /// The least value of a number, the shortest length of a string, or the fewest items of an
    /// array.
    #[must_use]
    pub fn min(self, min: impl Into<Value>) -> Self {
        let keyword = match self.kind() {
            Some("string") => "minLength",
            Some("array") => "minItems",
            Some("object") => "minProperties",
            _ => "minimum",
        };
        self.keyword(keyword, min)
    }

    /// The greatest value of a number, the longest length of a string, or the most items of an
    /// array.
    #[must_use]
    pub fn max(self, max: impl Into<Value>) -> Self {
        let keyword = match self.kind() {
            Some("string") => "maxLength",
            Some("array") => "maxItems",
            Some("object") => "maxProperties",
            _ => "maximum",
        };
        self.keyword(keyword, max)
    }

    /// A string format, such as `email`, `uri`, `date-time`, or `uuid`.
    #[must_use]
    pub fn format(self, format: impl Into<String>) -> Self {
        self.keyword("format", format.into())
    }

    /// A regular expression a string must match.
    #[must_use]
    pub fn pattern(self, pattern: impl Into<String>) -> Self {
        self.keyword("pattern", pattern.into())
    }

    /// The schema of an array's items.
    #[must_use]
    pub fn items(self, items: JsonSchema) -> Self {
        self.keyword("items", items.to_value())
    }

    /// Add a property to an object.
    #[must_use]
    pub fn property(mut self, name: impl Into<String>, property: JsonSchema) -> Self {
        let name = name.into();

        if property.required {
            let required = self
                .schema
                .entry("required")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(required) = required
                && !required.contains(&Value::from(name.as_str()))
            {
                required.push(name.clone().into());
            }
        }

        let properties = self
            .schema
            .entry("properties")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(properties) = properties {
            properties.insert(name, property.to_value());
        }
        self
    }

    /// Reject properties an object doesn't declare.
    #[must_use]
    pub fn without_additional_properties(self) -> Self {
        self.keyword("additionalProperties", false)
    }

    /// Mirror the argument into the `Mcp-Param-{name}` header of Streamable HTTP requests, so
    /// gateways can route on it without reading the body. Only strings, integers, and booleans
    /// declared directly under the input schema's properties may be mirrored.
    #[must_use]
    pub fn header(self, name: impl Into<String>) -> Self {
        self.keyword("x-mcp-header", name.into())
    }

    /// Set any other keyword.
    #[must_use]
    pub fn keyword(mut self, keyword: impl Into<String>, value: impl Into<Value>) -> Self {
        self.schema.insert(keyword.into(), value.into());
        self
    }

    /// Whether the schema was marked [`required`](Self::required).
    pub fn is_required(&self) -> bool {
        self.required
    }

    /// The schema as JSON.
    pub fn to_value(&self) -> Value {
        Value::Object(self.schema.clone())
    }

    /// The property names mirrored into headers, with the property each reads.
    pub(crate) fn headers(&self) -> Vec<(String, String)> {
        let Some(Value::Object(properties)) = self.schema.get("properties") else {
            return Vec::new();
        };

        properties
            .iter()
            .filter_map(|(property, schema)| {
                let header = schema.get("x-mcp-header")?.as_str()?;
                Some((header.to_owned(), property.clone()))
            })
            .collect()
    }
}

impl From<Value> for JsonSchema {
    fn from(schema: Value) -> Self {
        Self::from_value(schema)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn objects_collect_their_required_properties() {
        let schema = JsonSchema::object()
            .property("name", JsonSchema::string().min(1).max(100).required())
            .property("tags", JsonSchema::array().items(JsonSchema::string()).max(5))
            .property("age", JsonSchema::integer().min(0).nullable())
            .without_additional_properties();

        assert_eq!(
            schema.to_value(),
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 100 },
                    "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 5 },
                    "age": { "type": ["integer", "null"], "minimum": 0 },
                },
                "required": ["name"],
                "additionalProperties": false,
            })
        );
    }
}
