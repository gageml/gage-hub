//! Tool definitions read from markdown.
//!
//! Each module under `tools/` has a companion `.md` file, which is the
//! single source of truth for the tool's name, parameter schema,
//! annotations, and description.

use std::collections::BTreeMap;
use std::sync::Arc;

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde::Deserialize;
use serde_json::{Value, json};

/// Claude Code 2.1.296 and later cut an MCP tool description and a
/// server's instructions at 4096 characters; anything past the cut is
/// silently invisible to the model. A tool loaded through tool search
/// gets 16384, but a server configured with `alwaysLoad` falls back to
/// 4096, so that is the bound every description observes. Bytes bound
/// characters from above. Each tool module enforces this at compile
/// time via [`description_byte_len`], and the server enforces it on its
/// instructions.
pub const MAX_DESCRIPTION_BYTES: usize = 4096;

/// Compile-time length of the description body in `md` (the bytes after
/// the `+++` frontmatter, with leading/trailing ASCII whitespace
/// trimmed). Mirrors what [`parse_md`] does at runtime so a `const _`
/// assertion can verify the body fits Claude Code's cap before the
/// crate even links.
#[allow(clippy::indexing_slicing)]
pub const fn description_byte_len(md: &str) -> usize {
    let bytes = md.as_bytes();
    assert!(
        bytes.len() >= 4
            && bytes[0] == b'+'
            && bytes[1] == b'+'
            && bytes[2] == b'+'
            && bytes[3] == b'\n',
        "tool .md must start with `+++` line",
    );
    let mut i = 4;
    let body_start = loop {
        assert!(
            i + 5 <= bytes.len(),
            "tool .md must close frontmatter with `+++` line",
        );
        if bytes[i] == b'\n'
            && bytes[i + 1] == b'+'
            && bytes[i + 2] == b'+'
            && bytes[i + 3] == b'+'
            && bytes[i + 4] == b'\n'
        {
            break i + 5;
        }
        i += 1;
    };
    let mut start = body_start;
    while start < bytes.len() && is_ascii_ws(bytes[start]) {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && is_ascii_ws(bytes[end - 1]) {
        end -= 1;
    }
    end - start
}

const fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// A tool result the model reads as the call's output
pub fn success(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text.into())])
}

/// A tool result flagged as an error the model can act on, as
/// distinct from a protocol error for a tool that is broken
pub fn domain_error(text: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text.into())])
}

/// Build the definition of a tool from its `.md` source.
pub fn build_tool(md: &str) -> Tool {
    let (fm, body) = parse_md(md);
    let tool = Tool::new(
        fm.name,
        body.to_string(),
        Arc::new(build_input_schema(&fm.parameters)),
    );
    match fm.annotations {
        Some(annotations) => tool.with_annotations(annotations.into()),
        None => tool,
    }
}

#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    #[serde(default)]
    parameters: BTreeMap<String, Parameter>,
    #[serde(default)]
    annotations: Option<Annotations>,
}

#[derive(Deserialize)]
struct Parameter {
    #[serde(rename = "type")]
    ty: String,
    #[serde(default)]
    required: bool,
    description: String,
    /// For `type = "array"`: declares the element type.
    #[serde(default)]
    items: Option<Items>,
}

#[derive(Deserialize)]
struct Items {
    #[serde(rename = "type")]
    ty: String,
}

#[derive(Deserialize)]
struct Annotations {
    #[serde(default)]
    read_only_hint: Option<bool>,
    #[serde(default)]
    destructive_hint: Option<bool>,
    #[serde(default)]
    idempotent_hint: Option<bool>,
    #[serde(default)]
    open_world_hint: Option<bool>,
}

fn parse_md(md: &str) -> (Frontmatter, &str) {
    let (fm, body) = md
        .strip_prefix("+++\n")
        .and_then(|rest| rest.split_once("\n+++\n"))
        .expect("tool .md should open with frontmatter between `+++` lines");
    (toml::from_str(fm).unwrap(), body.trim())
}

fn build_input_schema(parameters: &BTreeMap<String, Parameter>) -> JsonObject {
    let mut properties = JsonObject::new();
    let mut required: Vec<Value> = Vec::new();
    for (name, p) in parameters {
        let mut prop = JsonObject::new();
        prop.insert("type".into(), Value::String(p.ty.clone()));
        prop.insert("description".into(), Value::String(p.description.clone()));
        if let Some(items) = &p.items {
            prop.insert("items".into(), json!({ "type": items.ty }));
        }
        properties.insert(name.clone(), Value::Object(prop));
        if p.required {
            required.push(Value::String(name.clone()));
        }
    }
    let mut obj = JsonObject::new();
    obj.insert("type".into(), Value::String("object".into()));
    obj.insert("properties".into(), Value::Object(properties));
    obj.insert("required".into(), Value::Array(required));
    obj
}

impl From<Annotations> for ToolAnnotations {
    fn from(a: Annotations) -> Self {
        Self::from_raw(
            None,
            a.read_only_hint,
            a.destructive_hint,
            a.idempotent_hint,
            a.open_world_hint,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "+++\n\
        name = \"sample\"\n\
        \n\
        [parameters.foo]\n\
        type = \"string\"\n\
        required = true\n\
        description = \"the foo\"\n\
        \n\
        [parameters.tags]\n\
        type = \"array\"\n\
        description = \"tag list\"\n\
        items = { type = \"string\" }\n\
        \n\
        [annotations]\n\
        read_only_hint = true\n\
        +++\n\
        \n\
        Body text here.\n";

    #[test]
    fn parses_name_body_params_annotations() {
        let (fm, body) = parse_md(SAMPLE);
        assert_eq!(fm.name, "sample");
        assert_eq!(body, "Body text here.");
        let foo = fm.parameters.get("foo").expect("foo declared");
        assert_eq!(foo.ty, "string");
        assert!(foo.required);
        assert_eq!(foo.description, "the foo");
        assert_eq!(fm.annotations.and_then(|a| a.read_only_hint), Some(true));
    }

    #[test]
    fn meta_has_object_schema_with_required_and_array_items() {
        let meta = build_tool(SAMPLE);
        assert_eq!(meta.name, "sample");
        assert_eq!(meta.description.as_deref(), Some("Body text here."));
        let schema = &*meta.input_schema;
        assert_eq!(schema.get("type"), Some(&Value::String("object".into())));
        let required = schema
            .get("required")
            .and_then(|v| v.as_array())
            .expect("required array");
        assert_eq!(required, &vec![Value::String("foo".into())]);
        let tags = schema
            .get("properties")
            .and_then(|v| v.get("tags"))
            .expect("tags property");
        assert_eq!(
            tags.get("items").and_then(|v| v.get("type")),
            Some(&Value::String("string".into()))
        );
    }
}
