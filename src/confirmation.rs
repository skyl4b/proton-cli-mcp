use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};

use crate::catalog::Entry;

const TTL: Duration = Duration::from_secs(120);
const MAX_PENDING: usize = 32;
const MAX_PROMPT_BYTES: usize = 4096;

struct Pending {
    tool: &'static str,
    arguments: Map<String, Value>,
    request_id: Value,
    expires: Instant,
}

#[derive(Default)]
pub struct Confirmations {
    pending: Mutex<HashMap<String, Pending>>,
}

pub fn supports_form(params: &Value) -> bool {
    params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"]
        .as_object()
        .is_some_and(|capability| {
            capability.is_empty() || capability.get("form").is_some_and(Value::is_object)
        })
}

impl Confirmations {
    pub fn request(
        &self,
        entry: &'static Entry,
        arguments: Map<String, Value>,
        request_id: Value,
        profile: &str,
    ) -> Result<Value, &'static str> {
        let arguments_json = serde_json::to_string(&arguments)
            .map_err(|_| "Could not display the Proton tool arguments for confirmation.")?;
        let message = format!(
            "Approve Proton CLI command {} on profile {} with arguments {}?",
            entry.name, profile, arguments_json
        );
        if message.len() > MAX_PROMPT_BYTES {
            return Err("Tool arguments are too large to display for confirmation.");
        }

        // The single HTTP bearer token authenticates both rounds. This opaque handle
        // binds the response to one invocation without putting arguments in the token.
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| "Could not create a confirmation request.")?;
        let state = URL_SAFE_NO_PAD.encode(nonce);
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| "Could not access pending confirmations.")?;
        let now = Instant::now();
        pending.retain(|_, request| request.expires > now);
        if pending.len() >= MAX_PENDING || pending.contains_key(&state) {
            return Err(
                "Could not queue another confirmation. Wait for a pending request to finish or expire.",
            );
        }
        pending.insert(
            state.clone(),
            Pending {
                tool: &entry.tool,
                arguments,
                request_id,
                expires: now + TTL,
            },
        );
        Ok(json!({
            "resultType": "input_required",
            "inputRequests": {
                "confirm": {
                    "method": "elicitation/create",
                    "params": {
                        "mode": "form",
                        "message": message,
                        "requestedSchema": {"type": "object", "properties": {}}
                    }
                }
            },
            "requestState": state
        }))
    }

    pub fn accept(
        &self,
        entry: &Entry,
        arguments: &Map<String, Value>,
        request_id: &Value,
        params: &Value,
    ) -> Result<(), &'static str> {
        const INVALID: &str =
            "Confirmation is invalid, expired, or already used. Start a new tool call.";
        let state = params["requestState"].as_str().ok_or(INVALID)?;
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| "Could not access pending confirmations.")?;
            let now = Instant::now();
            pending.retain(|_, request| request.expires > now);
            let request = pending.get(state).ok_or(INVALID)?;
            if request.tool != entry.tool
                || request.arguments != *arguments
                || request.request_id == *request_id
            {
                return Err(INVALID);
            }
            // A matching retry consumes the handle before any CLI process can start.
            pending.remove(state);
        }
        let response = &params["inputResponses"]["confirm"];
        let empty_form = response.get("content").is_none_or(|content| {
            content.is_null() || content.as_object().is_some_and(Map::is_empty)
        });
        match response["action"].as_str() {
            Some("accept") if empty_form => Ok(()),
            Some("decline") => Err("User declined the Proton CLI invocation."),
            Some("cancel") => Err("User cancelled the Proton CLI invocation."),
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{self, Policy};

    #[test]
    fn per_call_confirmation_requires_opt_in_and_excludes_standing_approval() {
        let command = "calendar events delete";
        assert!(Policy::new(true, "", "", command).is_err());
        assert!(Policy::new(true, command, command, command).is_err());
        let policy = Policy::new(true, command, "", command).unwrap();
        let entry = catalog::entry(command).unwrap();
        assert!(policy.requires_confirmation(entry));
        assert!(!policy.approved(entry));
    }

    #[test]
    fn expired_confirmation_cannot_be_accepted() {
        let confirmations = Confirmations::default();
        let entry = catalog::entry("calendar events delete").unwrap();
        let arguments = Map::new();
        let prompt = confirmations
            .request(entry, arguments.clone(), json!(1), "work")
            .unwrap();
        let token = prompt["requestState"].as_str().unwrap();
        confirmations
            .pending
            .lock()
            .unwrap()
            .get_mut(token)
            .unwrap()
            .expires = Instant::now();
        let retry = json!({
            "requestState": token,
            "inputResponses": {"confirm": {"action": "accept", "content": {}}},
        });
        assert!(
            confirmations
                .accept(entry, &arguments, &json!(2), &retry)
                .is_err()
        );
        assert!(!confirmations.pending.lock().unwrap().contains_key(token));
    }
}
