//! URI templates for resources that answer a family of URIs, such as `file://users/{id}`.

use serde_json::{Map, Value};

/// A level 1 [RFC 6570](https://datatracker.ietf.org/doc/html/rfc6570) URI template. Each
/// `{variable}` matches one path segment: any characters except `/`.
///
/// ```
/// use laravel_mcp::UriTemplate;
///
/// let template = UriTemplate::new("file://users/{user}/files/{file}");
/// let variables = template.matches("file://users/7/files/notes.txt").unwrap();
///
/// assert_eq!(variables["user"], "7");
/// assert_eq!(variables["file"], "notes.txt");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UriTemplate {
    template: String,
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Literal(String),
    Variable(String),
}

impl UriTemplate {
    /// # Panics
    ///
    /// Panics when a `{` isn't closed, or a variable is empty or follows another variable with
    /// nothing between them, since such a template couldn't match a URI unambiguously.
    pub fn new(template: impl Into<String>) -> Self {
        let template = template.into();
        let mut parts = Vec::new();
        let mut rest = template.as_str();

        while let Some(start) = rest.find('{') {
            if start > 0 {
                parts.push(Part::Literal(rest[..start].to_owned()));
            }
            let end = rest[start..]
                .find('}')
                .unwrap_or_else(|| panic!("the URI template `{template}` doesn't close a `{{`"));
            let name = &rest[start + 1..start + end];
            assert!(!name.is_empty(), "the URI template `{template}` has an empty variable");
            assert!(
                !matches!(parts.last(), Some(Part::Variable(_))),
                "the URI template `{template}` has two variables with nothing between them"
            );
            parts.push(Part::Variable(name.to_owned()));
            rest = &rest[start + end + 1..];
        }
        if !rest.is_empty() {
            parts.push(Part::Literal(rest.to_owned()));
        }

        Self { template, parts }
    }

    /// The template as written.
    pub fn as_str(&self) -> &str {
        &self.template
    }

    /// The template's variable names, in order.
    pub fn variables(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|part| match part {
            Part::Variable(name) => Some(name.as_str()),
            Part::Literal(_) => None,
        })
    }

    /// The variables a URI fills in, or `None` when the URI doesn't match the template.
    pub fn matches(&self, uri: &str) -> Option<Map<String, Value>> {
        let mut variables = Map::new();
        let mut rest = uri;

        for (index, part) in self.parts.iter().enumerate() {
            match part {
                Part::Literal(literal) => rest = rest.strip_prefix(literal.as_str())?,
                Part::Variable(name) => {
                    let end = match self.parts.get(index + 1) {
                        Some(Part::Literal(next)) => rest.find(next.as_str())?,
                        _ => rest.len(),
                    };
                    let value = &rest[..end];
                    if value.is_empty() || value.contains('/') {
                        return None;
                    }
                    variables.insert(name.clone(), Value::String(value.to_owned()));
                    rest = &rest[end..];
                }
            }
        }

        rest.is_empty().then_some(variables)
    }

    /// The URI the template gives for the variables, leaving unknown variables as written.
    pub fn expand(&self, variables: &Map<String, Value>) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Literal(literal) => literal.clone(),
                Part::Variable(name) => match variables.get(name) {
                    Some(Value::String(value)) => value.clone(),
                    Some(value) => value.to_string(),
                    None => format!("{{{name}}}"),
                },
            })
            .collect()
    }

    /// The URI the template gives for the variables, each percent-encoded so it stays one
    /// segment. Fails when a variable is missing, empty, or neither a string nor an integer.
    pub(crate) fn expand_encoded(&self, variables: &Map<String, Value>) -> laravel::Result<String> {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Literal(literal) => Ok(literal.clone()),
                Part::Variable(name) => {
                    let value = match variables.get(name) {
                        Some(Value::String(value)) if !value.is_empty() => value.clone(),
                        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => number.to_string(),
                        _ => {
                            return Err(laravel::Error::msg(format!(
                                "Missing a value for the [{name}] variable of URI template [{}].",
                                self.template
                            )));
                        }
                    };
                    Ok(percent_encode(&value))
                }
            })
            .collect()
    }
}

/// Percent-encode everything but the unreserved characters of RFC 3986.
fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

impl From<&str> for UriTemplate {
    fn from(template: &str) -> Self {
        Self::new(template)
    }
}

impl From<String> for UriTemplate {
    fn from(template: String) -> Self {
        Self::new(template)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn variables_match_one_segment() {
        let template = UriTemplate::new("weather://cities/{city}");

        assert_eq!(template.matches("weather://cities/paris").unwrap()["city"], "paris");
        assert!(template.matches("weather://cities/").is_none());
        assert!(template.matches("weather://cities/paris/today").is_none());
        assert!(template.matches("weather://towns/paris").is_none());
    }

    #[test]
    fn variables_stop_at_the_next_literal() {
        let template = UriTemplate::new("db://{table}.{column}/rows");
        let variables = template.matches("db://users.email/rows").unwrap();

        assert_eq!(variables["table"], "users");
        assert_eq!(variables["column"], "email");
        assert_eq!(
            template.expand(&json!({ "table": "posts", "column": "id" }).as_object().unwrap().clone()),
            "db://posts.id/rows"
        );
    }

    #[test]
    fn variables_expand_percent_encoded() {
        let template = UriTemplate::new("file://users/{user_id}/files/{file_id}");
        let variables = json!({ "user_id": 42, "file_id": "notes.md" });
        assert_eq!(
            template.expand_encoded(variables.as_object().unwrap()).unwrap(),
            "file://users/42/files/notes.md"
        );

        let template = UriTemplate::new("file://files/{filename}");
        let uri = template
            .expand_encoded(json!({ "filename": "folder/my notes.md" }).as_object().unwrap())
            .unwrap();
        assert_eq!(uri, "file://files/folder%2Fmy%20notes.md");
        assert_eq!(template.matches(&uri).unwrap()["filename"], "folder%2Fmy%20notes.md");
    }

    #[test]
    fn expanding_needs_a_string_or_integer_for_every_variable() {
        let template = UriTemplate::new("file://users/{user_id}");
        for variables in [
            json!({}),
            json!({ "user_id": "" }),
            json!({ "user_id": [1] }),
            json!({ "user_id": null }),
        ] {
            let error = template.expand_encoded(variables.as_object().unwrap()).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Missing a value for the [user_id] variable of URI template [file://users/{user_id}]."
            );
        }
    }
}
