//! The names and titles tools, resources, and prompts take from their types.

/// The last path segment of a type's name, without generics: `app::mcp::CurrentWeatherTool`
/// becomes `CurrentWeatherTool`.
pub(crate) fn type_basename<T: ?Sized>() -> &'static str {
    let name = std::any::type_name::<T>();
    let name = name.split('<').next().unwrap_or(name);
    name.rsplit("::").next().unwrap_or(name)
}

/// The words of a type name: `CurrentWeatherTool` gives `Current`, `Weather`, `Tool`, and
/// `HTTPStatus` gives `HTTP`, `Status`.
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();

    for (index, &ch) in chars.iter().enumerate() {
        if ch == '_' || ch == '-' || ch == ' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }

        let previous = index.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(index + 1).copied();
        let starts_word = ch.is_uppercase()
            && previous.is_some_and(|p| {
                p.is_lowercase() || p.is_ascii_digit() || (p.is_uppercase() && next.is_some_and(char::is_lowercase))
            });

        if starts_word && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }

    if !current.is_empty() {
        words.push(current);
    }

    words
}

/// The name a primitive is advertised under: the kebab-cased type name without the given suffix.
/// `CurrentWeatherTool` becomes `current-weather`.
pub(crate) fn kebab_name(basename: &str, suffix: &str) -> String {
    let trimmed = basename
        .strip_suffix(suffix)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(basename);

    words(trimmed)
        .iter()
        .map(|word| word.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

/// A type name as a Rust module or function name: `CurrentWeatherTool` becomes
/// `current_weather_tool`.
pub(crate) fn snake_name(basename: &str) -> String {
    words(basename)
        .iter()
        .map(|word| word.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

/// The title a primitive is shown with: the type name's words. `CurrentWeatherTool` becomes
/// `Current Weather Tool`.
pub(crate) fn headline(basename: &str) -> String {
    words(basename)
        .iter()
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CurrentWeatherTool;

    #[test]
    fn names_come_from_the_type() {
        assert_eq!(type_basename::<CurrentWeatherTool>(), "CurrentWeatherTool");
        assert_eq!(kebab_name("CurrentWeatherTool", "Tool"), "current-weather");
        assert_eq!(kebab_name("Tool", "Tool"), "tool");
        assert_eq!(kebab_name("HTTPStatusCheck", "Tool"), "http-status-check");
        assert_eq!(kebab_name("Top10Posts", "Tool"), "top10-posts");
        assert_eq!(headline("CurrentWeatherTool"), "Current Weather Tool");
    }
}
