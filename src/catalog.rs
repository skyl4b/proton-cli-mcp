use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// Keep this list explicit. Some upstream `get` commands have side effects
// (for example, reading mail can record an invitation response in Calendar).
const DEFAULT_READS: &[&str] = &[
    "account get",
    "calendar events get",
    "calendar events list",
    "calendar reminders list",
    "calendar settings calendars get",
    "calendar settings calendars list",
    "contacts emails list",
    "contacts get",
    "contacts groups get",
    "contacts groups list",
    "contacts list",
    "drive computers list",
    "drive items get",
    "drive items list",
    "drive photos albums list",
    "drive photos list",
    "drive trash list",
    "mail conversations attachments list",
    "mail conversations count",
    "mail conversations list",
    "mail drafts list",
    "mail messages attachments list",
    "mail messages count",
    "mail messages list",
    "mail settings folders list",
    "mail settings labels list",
    "meet meetings list",
    "meet rooms list",
    "version",
];

const TERMINAL_ONLY: &[&str] = &[
    "account login",
    "account sessions create",
    "account settings emergency-access access",
    "api",
    "calendar reminders watch",
    "completion",
    "drive sync watch",
    "index watch",
    "mail messages watch",
    "report",
    "skill",
    "uninstall",
    "update",
];

#[derive(Deserialize)]
pub struct Entry {
    pub name: String,
    pub tool: String,
    pub summary: String,
    pub usage: String,
    pub positionals: Vec<Positional>,
    pub options: BTreeMap<String, Flag>,
}

impl Entry {
    pub fn is_reviewed_read(&self) -> bool {
        DEFAULT_READS.contains(&self.name.as_str())
    }
}

#[derive(Deserialize, Serialize)]
pub struct Positional {
    pub name: String,
    pub placeholder: String,
    pub required: bool,
    pub variadic: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FlagType {
    Bool,
    Int,
    String,
    StringArray,
    StringSlice,
}

#[derive(Deserialize, Serialize)]
pub struct Flag {
    #[serde(rename = "type")]
    pub kind: FlagType,
    pub description: String,
}

#[derive(Deserialize)]
struct Catalog {
    upstream_version: String,
    commands: Vec<Entry>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/commands.json")).expect("valid embedded catalog")
});

pub fn entry(name: &str) -> Option<&'static Entry> {
    let index = CATALOG
        .commands
        .binary_search_by_key(&name, |entry| entry.name.as_str())
        .ok()?;
    CATALOG.commands.get(index)
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    DefaultRead,
    Allowed,
    OptInRequired,
    TerminalOnly,
}

impl Access {
    pub fn enabled(self) -> bool {
        matches!(self, Self::DefaultRead | Self::Allowed)
    }
}

pub struct Policy {
    default_reads: bool,
    allowed: BTreeSet<String>,
    approved: BTreeSet<String>,
    confirmation_required: BTreeSet<String>,
}

impl Policy {
    pub fn new(
        default_reads: bool,
        allow: &str,
        approve: &str,
        confirm: &str,
    ) -> Result<Self, &'static str> {
        let allowed = names(
            allow,
            "PROTON_MCP_ALLOW contains an unknown or terminal-only command.",
        )?;
        let approved = names(
            approve,
            "PROTON_MCP_APPROVE contains an unknown or terminal-only command.",
        )?;
        if !approved.is_subset(&allowed) {
            return Err("PROTON_MCP_APPROVE requires the same commands in PROTON_MCP_ALLOW.");
        }
        let confirmation_required = names(
            confirm,
            "PROTON_MCP_CONFIRM contains an unknown or terminal-only command.",
        )?;
        if !confirmation_required.is_subset(&allowed) {
            return Err("PROTON_MCP_CONFIRM requires the same commands in PROTON_MCP_ALLOW.");
        }
        if !confirmation_required.is_disjoint(&approved) {
            return Err("Choose either PROTON_MCP_CONFIRM or PROTON_MCP_APPROVE for each command.");
        }
        Ok(Self {
            default_reads,
            allowed,
            approved,
            confirmation_required,
        })
    }

    pub fn access(&self, entry: &Entry) -> Access {
        if TERMINAL_ONLY.contains(&entry.name.as_str()) {
            Access::TerminalOnly
        } else if self.allowed.contains(&entry.name) {
            Access::Allowed
        } else if self.default_reads && entry.is_reviewed_read() {
            Access::DefaultRead
        } else {
            Access::OptInRequired
        }
    }

    pub fn approved(&self, entry: &Entry) -> bool {
        self.approved.contains(&entry.name)
    }

    pub fn requires_confirmation(&self, entry: &Entry) -> bool {
        self.confirmation_required.contains(&entry.name)
    }

    pub fn enabled_entries(&self) -> impl Iterator<Item = &'static Entry> + '_ {
        CATALOG
            .commands
            .iter()
            .filter(|entry| self.access(entry).enabled())
    }

    pub fn enabled_tool(&self, name: &str) -> Option<&'static Entry> {
        CATALOG
            .commands
            .iter()
            .find(|entry| entry.tool == name && self.access(entry).enabled())
    }

    pub fn option(&self, entry: &Entry, flag: &str) -> Option<FlagType> {
        if self.access(entry) == Access::DefaultRead
            && matches!(flag, "link" | "link-password-file")
        {
            return None;
        }
        if GLOBAL_OPTIONS.iter().any(|(name, _)| flag == *name) {
            return Some(FlagType::String);
        }
        match flag {
            // Never let a request change server policy, profile, endpoint, or diagnostics.
            "api-url" | "config" | "confirm" | "dry-run" | "force-color" | "full-ids" | "help"
            | "log-level" | "no-color" | "no-input" | "no-log" | "output" | "profile" | "quiet"
            | "verified" | "version" | "yes" => None,
            _ => entry.options.get(flag).map(|flag| flag.kind),
        }
    }

    pub fn describe(&self, entry: &Entry) -> Value {
        let access = self.access(entry);
        let options: BTreeMap<_, _> = entry
            .options
            .iter()
            .map(|(name, flag)| {
                (
                    name,
                    json!({
                        "type": flag.kind,
                        "description": flag.description,
                        "enabled": access.enabled() && self.option(entry, name).is_some(),
                    }),
                )
            })
            .collect();
        json!({
            "command": entry.name,
            "tool": entry.tool,
            "summary": entry.summary,
            "usage": entry.usage,
            "access": access,
            "positionals": entry.positionals,
            "local_options": options,
            "global_string_options": if access.enabled() { GLOBAL_OPTIONS.iter().map(|(name, _)| *name).collect::<Vec<_>>() } else { Vec::new() },
            "stdin_allowed": access == Access::Allowed,
            "upstream_confirmation_preapproved": self.approved(entry),
            "requires_per_call_confirmation": self.requires_confirmation(entry),
        })
    }

    pub fn search(&self, query: &Search) -> Result<Value, &'static str> {
        if !(1..=100).contains(&query.limit) {
            return Err("Catalog limit must be between 1 and 100.");
        }
        let prefix = query.prefix.trim();
        let query_text = query.query.to_lowercase();
        let words: BTreeSet<_> = query_text.split_whitespace().collect();
        let mut total = 0;
        let mut commands = Vec::new();
        for entry in &CATALOG.commands {
            let access = self.access(entry);
            if (query.enabled_only && !access.enabled())
                || (!prefix.is_empty()
                    && entry.name != prefix
                    && !entry
                        .name
                        .strip_prefix(prefix)
                        .is_some_and(|tail| tail.starts_with(' ')))
            {
                continue;
            }
            if !words.is_empty() {
                let summary = entry.summary.to_lowercase();
                if !words
                    .iter()
                    .all(|word| entry.name.contains(word) || summary.contains(word))
                {
                    continue;
                }
            }
            if total >= query.offset && commands.len() < query.limit {
                commands.push(json!({
                    "command": entry.name,
                    "tool": entry.tool,
                    "summary": entry.summary,
                    "access": access,
                }));
            }
            total += 1;
        }
        let end = query.offset.saturating_add(commands.len());
        Ok(json!({
            "upstream_version": CATALOG.upstream_version,
            "commands": commands,
            "total": total,
            "next_offset": (end < total).then_some(end),
        }))
    }
}

pub const GLOBAL_OPTIONS: [(&str, &str); 3] = [
    (
        "zone",
        "IANA time zone for interpreting and displaying dates and times.",
    ),
    (
        "upload-limit",
        "Upload rate limit, for example 5MB/s or none.",
    ),
    (
        "download-limit",
        "Download rate limit, for example 20MB/s or none.",
    ),
];

fn names(list: &str, error: &'static str) -> Result<BTreeSet<String>, &'static str> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            if entry(name).is_none() || TERMINAL_ONLY.contains(&name) {
                return Err(error);
            }
            Ok(name.to_owned())
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    query: String,
    #[serde(default = "enabled_only")]
    enabled_only: bool,
    #[serde(default)]
    offset: usize,
    #[serde(default = "limit")]
    limit: usize,
}

fn enabled_only() -> bool {
    true
}
fn limit() -> usize {
    30
}
