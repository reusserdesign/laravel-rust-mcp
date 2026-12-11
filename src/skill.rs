//! [Agent Skills](https://agentskills.io/specification) served through the
//! [MCP Skills extension](https://skills.extensions.modelcontextprotocol.io/specification/beta/skills):
//! a `SKILL.md` with its supporting files, which clients discover with `skills/list` and read
//! with `resources/read`.

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{BoxFuture, Request};

/// The extension's identifier.
pub(crate) const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";

/// The most files one skill may hold.
const MAX_FILES: usize = 512;

/// The largest one skill may be, in bytes.
const MAX_BYTES: usize = 16 * 1024 * 1024;

type Condition = Arc<dyn Fn(Request) -> BoxFuture<'static, bool> + Send + Sync>;

/// A skill: a directory with a `SKILL.md`, whose YAML frontmatter has a `name` matching the
/// directory and a `description`, and any supporting files the instructions refer to.
///
/// ```
/// use laravel_mcp::Skill;
///
/// let skill = Skill::from_files(
///     "release-checklist",
///     [
///         ("SKILL.md", "---\nname: release-checklist\ndescription: Prepare a release.\n---\nRead [the checklist](references/checklist.md).\n"),
///         ("references/checklist.md", "- Bump the version\n- Tag the release\n"),
///     ],
/// );
///
/// assert_eq!(skill.name(), "release-checklist");
/// assert_eq!(skill.uri(), "skill://release-checklist/SKILL.md");
/// ```
///
/// A deployed application is a single binary, so embed the files with `include_str!` or
/// `include_bytes!` and [`from_files`](Self::from_files), or ship the directory alongside the
/// binary and use [`from_directory`](Self::from_directory). Skills kept elsewhere, such as in a
/// database, are built from their contents with [`new`](Self::new).
#[derive(Clone)]
pub struct Skill {
    path: String,
    frontmatter: Map<String, Value>,
    files: Vec<(String, Arc<[u8]>)>,
    condition: Option<Condition>,
}

impl std::fmt::Debug for Skill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Skill")
            .field("path", &self.path)
            .field("files", &self.files.iter().map(|(path, _)| path).collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Skill {
    /// A skill built from its contents rather than files, such as one stored in a database. The
    /// `SKILL.md` gets frontmatter with the `name` and `description`, then the instructions as its
    /// body. Add supporting files with [`file`](Self::file).
    ///
    /// ```
    /// use laravel_mcp::Skill;
    ///
    /// let skill = Skill::new("deploy", "Deploy the app to staging, then production.", "# Deploy")
    ///     .file("references/steps.md", "1. Run the tests.\n2. Ship it.\n");
    ///
    /// assert_eq!(skill.uri(), "skill://deploy/SKILL.md");
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the name isn't 1 to 64 lowercase letters and digits in hyphen-separated words,
    /// or the description is empty or longer than 1,024 characters.
    pub fn new(name: impl Into<String>, description: impl Into<String>, instructions: impl AsRef<str>) -> Self {
        let name = name.into();
        let description = description.into();
        assert!(
            valid_name(&name),
            "the skill name `{name}` must be 1 to 64 lowercase letters and digits in hyphen-separated words"
        );
        assert!(
            !description.trim().is_empty() && description.chars().count() <= 1024,
            "the skill `{name}` needs a description of 1 to 1024 characters"
        );

        let skill_md = format!(
            "---\nname: {name}\ndescription: {}\n---\n\n{}\n",
            yaml_string(&description),
            instructions.as_ref()
        );
        let mut skill = Self::from_files(name.clone(), [("SKILL.md", skill_md)]);
        skill.frontmatter = Map::from_iter([("name".into(), name.into()), ("description".into(), description.into())]);
        skill
    }

    /// Add a supporting file at a path inside the skill, such as `references/steps.md`, replacing
    /// any file already there.
    ///
    /// # Panics
    ///
    /// Panics when the path isn't plain or is `SKILL.md`, or the skill passes 512 files or 16 MiB.
    #[must_use]
    pub fn file(mut self, file: impl Into<String>, contents: impl AsRef<[u8]>) -> Self {
        let file = file.into();
        let path = &self.path;
        assert!(
            plain(&file),
            "the skill `{path}` has a file with a path that isn't plain: `{file}`"
        );
        assert!(file != "SKILL.md", "the skill `{path}` already has a SKILL.md");

        self.files.retain(|(existing, _)| *existing != file);
        self.files.push((file, Arc::from(contents.as_ref())));
        self.files.sort_by(|left, right| left.0.cmp(&right.0));
        within_limits(&self.path, &self.files);
        self
    }

    /// A skill made of the given files, by their paths inside the skill. `path` is where the
    /// skill sits under `skill://`, such as `release-checklist` or
    /// `engineering/release-checklist`; its last segment must be the frontmatter's `name`.
    ///
    /// # Panics
    ///
    /// Panics when there's no `SKILL.md`, its frontmatter lacks a `name` matching the path or a
    /// `description`, a file path isn't plain, or the skill passes 512 files or 16 MiB.
    pub fn from_files<P, C>(path: impl Into<String>, files: impl IntoIterator<Item = (P, C)>) -> Self
    where
        P: Into<String>,
        C: AsRef<[u8]>,
    {
        let path = path.into().trim_matches('/').to_owned();
        let mut files: Vec<(String, Arc<[u8]>)> = files
            .into_iter()
            .map(|(file, contents)| {
                let file: String = file.into();
                assert!(
                    plain(&file),
                    "the skill `{path}` has a file with a path that isn't plain: `{file}`"
                );
                (file, Arc::from(contents.as_ref()))
            })
            .collect();
        files.sort_by(|left, right| left.0.cmp(&right.0));
        files.dedup_by(|left, right| left.0 == right.0);

        within_limits(&path, &files);

        let skill_md = files
            .iter()
            .find(|(file, _)| file == "SKILL.md")
            .unwrap_or_else(|| panic!("the skill `{path}` has no SKILL.md"));
        let frontmatter = frontmatter(&String::from_utf8_lossy(&skill_md.1));

        let name = frontmatter.get("name").and_then(Value::as_str).unwrap_or_default();
        let last = path.rsplit('/').next().unwrap_or_default();
        assert!(
            !name.is_empty() && name == last,
            "the skill `{path}` needs a frontmatter `name` of `{last}`, found `{name}`"
        );
        assert!(
            frontmatter
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty()),
            "the skill `{path}` needs a frontmatter `description`"
        );

        Self {
            path,
            frontmatter,
            files,
            condition: None,
        }
    }

    /// A skill read from a directory on disk, named after the directory. Dotfiles and symbolic
    /// links are skipped. Relative paths resolve from the working directory, so prefer one built
    /// from `env!("CARGO_MANIFEST_DIR")` or the deployed application's base path.
    ///
    /// # Panics
    ///
    /// Panics when the directory can't be read, or when [`from_files`](Self::from_files) would.
    pub fn from_directory(directory: impl AsRef<Path>) -> Self {
        let directory = directory.as_ref();
        let name = directory
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| panic!("the skill directory `{}` has no name", directory.display()))
            .to_owned();

        let mut files = Vec::new();
        collect(directory, directory, &mut files);
        Self::from_files(name, files)
    }

    /// Serve the skill under a prefix, such as `engineering` for
    /// `skill://engineering/release-checklist/SKILL.md`.
    #[must_use]
    pub fn under(mut self, prefix: &str) -> Self {
        let prefix = prefix.trim_matches('/');
        if !prefix.is_empty() {
            self.path = format!("{prefix}/{}", self.path);
        }
        self
    }

    /// Offer the skill only when `condition` allows it for the request, such as to users who may
    /// prepare releases. A skill that isn't offered is hidden from every skill and resource method.
    #[must_use]
    pub fn when<F, Fut>(mut self, condition: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        self.condition = Some(Arc::new(move |request| Box::pin(condition(request))));
        self
    }

    /// The frontmatter's `name`.
    pub fn name(&self) -> &str {
        self.frontmatter.get("name").and_then(Value::as_str).unwrap_or_default()
    }

    /// The frontmatter's `description`.
    pub fn description(&self) -> &str {
        self.frontmatter
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// The URI of the skill's `SKILL.md`.
    pub fn uri(&self) -> String {
        self.file_uri("SKILL.md")
    }

    fn file_uri(&self, file: &str) -> String {
        format!("skill://{}/{file}", self.path)
    }

    pub(crate) async fn offered(&self, request: &Request) -> bool {
        match &self.condition {
            Some(condition) => condition(request.clone()).await,
            None => true,
        }
    }

    /// The skill's entry in `skills/list` and `skills/get`.
    pub(crate) fn entry(&self) -> Value {
        let resources: Vec<Value> = self
            .files
            .iter()
            .map(|(file, contents)| {
                let digest: String = Sha256::digest(contents)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                json!({ "uri": self.file_uri(file), "digest": format!("sha256:{digest}"), "size": contents.len() })
            })
            .collect();

        json!({ "uri": self.uri(), "frontmatter": self.frontmatter, "resources": resources })
    }

    /// The `SKILL.md`'s entry in `resources/list`.
    pub(crate) fn resource(&self) -> Value {
        let size = self
            .files
            .iter()
            .find(|(file, _)| file == "SKILL.md")
            .map_or(0, |(_, contents)| contents.len());
        json!({
            "uri": self.uri(),
            "name": self.name(),
            "description": self.description(),
            "mimeType": "text/markdown",
            "size": size,
        })
    }

    /// The contents of the file at `uri`, when it's one of this skill's.
    pub(crate) fn read(&self, uri: &str) -> Option<Value> {
        let file = uri.strip_prefix(&format!("skill://{}/", self.path))?;
        let (_, contents) = self.files.iter().find(|(path, _)| path == file)?;
        let mime_type = mime_type(file);

        Some(match std::str::from_utf8(contents) {
            Ok(text) if is_text(mime_type) => json!({ "uri": uri, "mimeType": mime_type, "text": text }),
            _ => json!({ "uri": uri, "mimeType": mime_type, "blob": STANDARD.encode(contents) }),
        })
    }
}

fn within_limits(path: &str, files: &[(String, Arc<[u8]>)]) {
    let total: usize = files.iter().map(|(_, contents)| contents.len()).sum();
    assert!(
        files.len() <= MAX_FILES,
        "the skill `{path}` has more than {MAX_FILES} files"
    );
    assert!(total <= MAX_BYTES, "the skill `{path}` is larger than 16 MiB");
}

/// Whether a name follows the Agent Skills rules: at most 64 characters of lowercase letters and
/// digits, in words joined by single hyphens.
fn valid_name(name: &str) -> bool {
    name.chars().count() <= 64
        && name.split('-').all(|word| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_numeric() || (c.is_alphabetic() && !c.is_uppercase()))
        })
}

/// A string as a YAML scalar, quoted when it would otherwise read as something else. JSON's
/// double-quoted strings are also YAML's.
fn yaml_string(text: &str) -> String {
    let plain = !text.is_empty()
        && text.trim() == text
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.ends_with(':')
        && !text.chars().any(char::is_control)
        && !text.starts_with(|c: char| "-?:,[]{}#&*!|>'\"%@`".contains(c))
        && matches!(scalar(text), Value::String(_));
    if plain {
        text.to_owned()
    } else {
        Value::String(text.to_owned()).to_string()
    }
}

fn plain(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    let entries = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("can't read the skill directory `{}`: {error}", directory.display()));

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        if name.starts_with('.') || kind.is_symlink() {
            continue;
        }

        let path = entry.path();
        if kind.is_dir() {
            collect(root, &path, files);
        } else if kind.is_file() {
            let relative = path
                .strip_prefix(root)
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let contents = std::fs::read(&path)
                .unwrap_or_else(|error| panic!("can't read the skill file `{}`: {error}", path.display()));
            files.push((relative, contents));
        }
    }
}

fn mime_type(file: &str) -> &'static str {
    let extension = file
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("md" | "markdown") => "text/markdown",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        Some("yaml" | "yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("csv") => "text/csv",
        Some("xml") => "application/xml",
        Some("js" | "mjs") => "text/javascript",
        Some("ts") => "text/typescript",
        Some("py") => "text/x-python",
        Some("rs") => "text/x-rust",
        Some("php") => "text/x-php",
        Some("sh") => "text/x-shellscript",
        Some("sql") => "application/sql",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn is_text(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || matches!(
            mime_type,
            "application/json"
                | "application/yaml"
                | "application/toml"
                | "application/xml"
                | "application/sql"
                | "image/svg+xml"
        )
}

/// The YAML frontmatter at the top of a `SKILL.md`: scalars, one level of nested maps, and lists
/// of scalars, which is what skill frontmatter uses.
fn frontmatter(markdown: &str) -> Map<String, Value> {
    let mut lines = markdown.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Map::new();
    }

    let mut map = Map::new();
    let mut current: Option<String> = None;
    for line in lines {
        if line.trim_end() == "---" {
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }

        let indented = line.starts_with(' ') || line.starts_with('\t');
        let trimmed = line.trim();

        if indented {
            let Some(key) = &current else { continue };
            if let Some(item) = trimmed.strip_prefix("- ") {
                let entry = map.entry(key.clone()).or_insert_with(|| Value::Array(Vec::new()));
                if let Value::Array(items) = entry {
                    items.push(scalar(item));
                }
            } else if let Some((child, value)) = trimmed.split_once(':') {
                let entry = map.entry(key.clone()).or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(children) = entry {
                    children.insert(child.trim().to_owned(), scalar(value.trim()));
                }
            }
            continue;
        }

        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().to_owned();
        let value = value.trim();
        if value.is_empty() || value == "|" || value == ">" {
            current = Some(key);
        } else {
            current = None;
            map.insert(key, scalar(value));
        }
    }

    map
}

fn scalar(value: &str) -> Value {
    let unquoted = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')));
    if let Some(text) = unquoted {
        return Value::String(text.to_owned());
    }
    match value {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" | "~" => Value::Null,
        _ => value
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(value.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_reads_scalars_maps_and_lists() {
        let parsed = frontmatter(
            "---\nname: release-checklist\ndescription: \"Prepare: a release.\"\nlicense: MIT\nmetadata:\n  author: reusser\n  version: 2\nallowed-tools:\n  - Bash\n  - Read\n---\n# Body\nname: not frontmatter\n",
        );

        assert_eq!(parsed["name"], "release-checklist");
        assert_eq!(parsed["description"], "Prepare: a release.");
        assert_eq!(parsed["metadata"], json!({ "author": "reusser", "version": 2 }));
        assert_eq!(parsed["allowed-tools"], json!(["Bash", "Read"]));
        assert_eq!(parsed.len(), 5);
    }

    #[test]
    fn entries_list_every_file_with_its_digest() {
        let skill = Skill::from_files(
            "house-style",
            [
                ("SKILL.md", "---\nname: house-style\ndescription: Write like us.\n---\n"),
                ("logo.png", "\u{89}PNG"),
            ],
        )
        .under("engineering");

        let entry = skill.entry();
        assert_eq!(entry["uri"], "skill://engineering/house-style/SKILL.md");
        assert_eq!(entry["resources"].as_array().unwrap().len(), 2);
        assert!(entry["resources"][0]["digest"].as_str().unwrap().starts_with("sha256:"));
        assert_eq!(
            skill.read("skill://engineering/house-style/logo.png").unwrap()["mimeType"],
            "image/png"
        );
        assert!(skill.read("skill://engineering/house-style/nope.md").is_none());
    }

    #[test]
    fn descriptions_are_quoted_only_when_they_must_be() {
        assert_eq!(yaml_string("Deploy the app."), "Deploy the app.");
        assert_eq!(
            yaml_string("Deploy the app: staging, then production."),
            "\"Deploy the app: staging, then production.\""
        );
        assert_eq!(yaml_string("true"), "\"true\"");
        assert_eq!(yaml_string("42"), "\"42\"");
        assert_eq!(yaml_string("- a list?"), "\"- a list?\"");
        assert_eq!(yaml_string("Two\nlines"), "\"Two\\nlines\"");
    }

    #[test]
    fn names_follow_the_agent_skills_rules() {
        assert!(valid_name("deploy"));
        assert!(valid_name("release-checklist-2"));
        assert!(!valid_name("Bad Name"));
        assert!(!valid_name("Deploy"));
        assert!(!valid_name("-deploy"));
        assert!(!valid_name("de--ploy"));
        assert!(!valid_name("engineering/deploy"));
        assert!(!valid_name(""));
        assert!(!valid_name(&"a".repeat(65)));
    }

    #[test]
    #[should_panic(expected = "the skill name `Bad Name` must be")]
    fn skills_built_from_contents_need_a_valid_name() {
        let _ = Skill::new("Bad Name", "A demo skill.", "# Demo");
    }

    #[test]
    #[should_panic(expected = "has more than 512 files")]
    fn skills_built_from_contents_keep_to_the_file_limit() {
        let mut skill = Skill::new("demo", "A demo skill.", "# Demo");
        for index in 1..=MAX_FILES {
            skill = skill.file(format!("file-{index}.md"), "x");
        }
    }

    #[test]
    #[should_panic(expected = "needs a frontmatter `name` of `checklist`")]
    fn the_name_must_match_the_directory() {
        let _ = Skill::from_files("checklist", [("SKILL.md", "---\nname: other\ndescription: x\n---\n")]);
    }
}
