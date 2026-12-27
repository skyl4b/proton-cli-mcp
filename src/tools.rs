use serde_json::{Map, Value, json};

use crate::catalog::{Access, Entry, FlagType, GLOBAL_OPTIONS, Policy};
use crate::process::MAX_VALUES;

const PAGE_SIZE: usize = 64;
const CURSOR_PREFIX: &str = "tools-";

pub fn list(policy: &Policy, cursor: Option<&Value>) -> Result<Value, &'static str> {
    const INVALID_CURSOR: &str = "Invalid tool list cursor.";
    let lookup_tools = lookup_tools();
    let commands: Vec<_> = policy.enabled_entries().collect();
    let total = lookup_tools.len() + commands.len();
    let start = match cursor {
        None => 0,
        Some(cursor) => cursor
            .as_str()
            .and_then(|value| value.strip_prefix(CURSOR_PREFIX))
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&offset| offset != 0 && offset < total && offset.is_multiple_of(PAGE_SIZE))
            .ok_or(INVALID_CURSOR)?,
    };
    let command_start = start.saturating_sub(lookup_tools.len());
    let tools: Vec<_> = lookup_tools
        .into_iter()
        .skip(start)
        .chain(
            commands
                .into_iter()
                .skip(command_start)
                .map(|entry| command_tool(policy, entry)),
        )
        .take(PAGE_SIZE)
        .collect();
    let next = start + tools.len();
    let mut result = json!({"tools": tools});
    if next < total {
        result["nextCursor"] = json!(format!("{CURSOR_PREFIX}{next}"));
    }
    Ok(result)
}

fn command_tool(policy: &Policy, entry: &Entry) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (position, argument) in entry.positionals.iter().enumerate() {
        let description = match argument.placeholder.as_str() {
            "REF" => "The Proton object ID or another reference accepted by this command.".into(),
            placeholder => {
                format!("The {placeholder} positional argument in the Proton CLI synopsis.")
            }
        };
        let mut schema = if argument.variadic {
            json!({"type": "array", "items": {"type": "string"}, "maxItems": MAX_VALUES - position})
        } else {
            json!({"type": "string"})
        };
        if argument.required {
            required.push(&argument.name);
            if argument.variadic {
                schema["minItems"] = json!(1);
            }
        }
        schema["description"] = json!(description);
        properties.insert(argument.name.clone(), schema);
    }
    for (name, flag) in &entry.options {
        if let Some(kind) = policy.option(entry, name) {
            properties.insert(
                name.replace('-', "_"),
                option_schema(kind, &flag.description),
            );
        }
    }
    for (name, description) in GLOBAL_OPTIONS {
        properties.insert(
            name.replace('-', "_"),
            option_schema(FlagType::String, description),
        );
    }
    properties.insert(
        "output_format".into(),
        json!({
            "type": "string", "enum": ["json", "text", "yaml"], "default": "json",
            "description": "The response format to request from Proton CLI."
        }),
    );
    let mut input_schema = json!({
        "type": "object", "additionalProperties": false, "required": required,
    });
    if policy.access(entry) == Access::Allowed {
        properties.insert("dry_run".into(), json!({
            "type": "boolean", "default": false,
            "description": "Pass --dry-run to Proton CLI for a command that supports previews. Use JSON or YAML output."
        }));
        properties.insert(
            "stdin".into(),
            json!({
                "type": "string", "description": "Text input when the command reads standard input."
            }),
        );
        properties.insert(
            "stdin_base64".into(),
            json!({
                "type": "string", "description": "Binary standard input encoded as base64."
            }),
        );
    }
    input_schema["properties"] = json!(properties);
    let read_only = entry.is_reviewed_read();
    let confirmation = if policy.requires_confirmation(entry) {
        " Calls require confirmation unless they are dry runs."
    } else {
        ""
    };
    json!({
        "name": entry.tool,
        "description": format!("{}. CLI syntax is `{}`.{confirmation}", entry.summary.trim_end_matches('.'), entry.usage),
        "annotations": {"readOnlyHint": read_only, "destructiveHint": !read_only, "idempotentHint": read_only, "openWorldHint": true},
        "inputSchema": input_schema,
    })
}

fn option_schema(kind: FlagType, description: &str) -> Value {
    let mut schema = match kind {
        FlagType::Bool => json!({"type": "boolean"}),
        FlagType::Int => json!({"type": "integer"}),
        FlagType::String => json!({"type": "string"}),
        FlagType::StringArray | FlagType::StringSlice => {
            json!({"type": "array", "items": {"type": "string"}, "maxItems": MAX_VALUES})
        }
    };
    schema["description"] = json!(description);
    schema
}

fn lookup_tools() -> [Value; 2] {
    [
        json!({
            "name": "proton_catalog",
            "description": "Search the Proton CLI command catalog and get the matching MCP tool names. Set enabled_only to false to see commands requiring operator opt-in or a terminal.",
            "annotations": {"readOnlyHint": true, "openWorldHint": false},
            "inputSchema": {
                "type": "object", "additionalProperties": false,
                "properties": {
                    "prefix": {"type": "string", "description": "Canonical namespace or command, e.g. mail messages"},
                    "query": {"type": "string", "description": "Words to match in command names and summaries"},
                    "enabled_only": {"type": "boolean", "default": true},
                    "offset": {"type": "integer", "minimum": 0, "default": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 30}
                }
            }
        }),
        json!({
            "name": "proton_describe",
            "description": "Show the MCP tool name, positional synopsis, long options and access policy for a Proton CLI command.",
            "annotations": {"readOnlyHint": true, "openWorldHint": false},
            "inputSchema": {
                "type": "object", "additionalProperties": false, "required": ["command"],
                "properties": {"command": {"type": "string", "description": "Canonical command without proton, e.g. contacts list"}}
            }
        }),
    ]
}
