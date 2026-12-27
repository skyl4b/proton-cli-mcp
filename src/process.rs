use std::env;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::catalog::{Access, Entry, FlagType, Policy};
use crate::confirmation::Confirmations;

const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_ARG: usize = 64 * 1024;
const YES: &str = "--yes";
pub const MAX_VALUES: usize = 64;

pub struct Settings {
    pub policy: Policy,
    pub confirmations: Confirmations,
    binary: PathBuf,
    pub profile: String,
    timeout: Duration,
    execution_slot: Arc<Semaphore>,
    stopping: watch::Sender<bool>,
}

impl Settings {
    pub fn load() -> Result<Self, &'static str> {
        let binary = env::var_os("PROTON_MCP_BIN")
            .or_else(|| option_env!("PROTON_MCP_PACKAGED_BIN").map(Into::into))
            .map(PathBuf::from)
            .ok_or("Set PROTON_MCP_BIN to the absolute path of a Proton CLI executable that matches the bundled catalog.")?;
        if !binary.is_absolute() || !binary.is_file() {
            return Err("PROTON_MCP_BIN must be an absolute path to a Proton CLI executable.");
        }
        let profile = setting("PROTON_MCP_PROFILE", "default")?;
        if profile.len() > 64
            || !profile
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !profile
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(
                "PROTON_MCP_PROFILE must start with a letter or digit and use up to 64 letters, digits, dots, underscores or hyphens.",
            );
        }
        let timeout = setting("PROTON_MCP_TIMEOUT_SECONDS", "60")?
            .parse::<u64>()
            .ok()
            .filter(|seconds| (1..=600).contains(seconds))
            .ok_or("PROTON_MCP_TIMEOUT_SECONDS must be between 1 and 600.")?;
        let default_reads = match setting("PROTON_MCP_DEFAULT_READS", "1")?.as_str() {
            "0" => false,
            "1" => true,
            _ => return Err("PROTON_MCP_DEFAULT_READS must be 0 or 1."),
        };
        let policy = Policy::new(
            default_reads,
            &setting("PROTON_MCP_ALLOW", "")?,
            &setting("PROTON_MCP_APPROVE", "")?,
            &setting("PROTON_MCP_CONFIRM", "")?,
        )?;
        Ok(Self {
            policy,
            confirmations: Confirmations::default(),
            binary,
            profile,
            timeout: Duration::from_secs(timeout),
            execution_slot: Arc::new(Semaphore::new(1)),
            stopping: watch::Sender::new(false),
        })
    }

    pub async fn shutdown(&self) {
        self.stopping.send_replace(true);
        // A worker releases its permit only after it has reaped the CLI.
        let _permit = self.execution_slot.acquire().await;
    }
}

fn setting(name: &str, default: &str) -> Result<String, &'static str> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(env::VarError::NotUnicode(_)) => Err("MCP configuration values must be UTF-8."),
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    #[default]
    Json,
    Text,
    Yaml,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
            Self::Yaml => "yaml",
        }
    }
}

pub struct Invocation {
    _permit: OwnedSemaphorePermit,
    command: Command,
    stdin: Option<Vec<u8>>,
    format: Format,
    timeout: Duration,
    stopping: watch::Receiver<bool>,
}

pub struct PreparedInvocation {
    argv: Vec<String>,
    stdin: Option<Vec<u8>>,
    format: Format,
    pub dry_run: bool,
}

impl Settings {
    pub fn prepare(
        &self,
        entry: &Entry,
        mut arguments: Map<String, Value>,
    ) -> Result<PreparedInvocation, &'static str> {
        let access = self.policy.access(entry);
        if !access.enabled() {
            return Err("This Proton command is disabled by the launch policy.");
        }
        if arguments.len() > MAX_VALUES {
            return Err("Too many tool arguments.");
        }
        let format = take_argument::<Format>(&mut arguments, "output_format")?.unwrap_or_default();
        let dry_run = take_argument::<bool>(&mut arguments, "dry_run")?;
        let stdin = take_argument::<String>(&mut arguments, "stdin")?;
        let stdin_base64 = take_argument::<String>(&mut arguments, "stdin_base64")?;
        if access != Access::Allowed
            && (dry_run.is_some() || stdin.is_some() || stdin_base64.is_some())
        {
            return Err("Standard input and dry runs require exact-command operator opt-in.");
        }
        let dry_run = dry_run.unwrap_or_default();
        if dry_run && matches!(format, Format::Text) {
            return Err("Use JSON or YAML format for dry-run output.");
        }
        let stdin = match (stdin, stdin_base64) {
            (Some(_), Some(_)) => return Err("Set only one of stdin and stdin_base64."),
            (Some(text), None) => Some(text.into_bytes()),
            (None, Some(encoded)) => Some(
                STANDARD
                    .decode(encoded)
                    .map_err(|_| "Invalid base64 stdin.")?,
            ),
            (None, None) => None,
        };

        let mut positionals = Vec::new();
        for argument in &entry.positionals {
            let values = if argument.variadic {
                take_argument::<Vec<String>>(&mut arguments, &argument.name)?.unwrap_or_default()
            } else {
                take_argument::<String>(&mut arguments, &argument.name)?
                    .into_iter()
                    .collect()
            };
            if argument.required && values.is_empty() {
                return Err(
                    "A required positional argument is missing. Check the tool's input schema.",
                );
            }
            if positionals.len() + values.len() > MAX_VALUES {
                return Err("Too many positional arguments.");
            }
            positionals.extend(values);
        }

        let mut argv = vec![
            format!("--profile={}", self.profile),
            format!("--output={}", format.name()),
            "--no-input".into(),
            "--no-color".into(),
            "--no-log".into(),
            "--full-ids".into(),
            "--quiet".into(),
        ];
        if dry_run {
            argv.push("--dry-run".into());
        } else if self.policy.approved(entry) {
            argv.push(YES.into());
        }
        argv.extend(entry.name.split(' ').map(str::to_owned));
        for (field, value) in arguments {
            const UNKNOWN_OPTION: &str =
                "An argument is unknown or disabled. Check the tool's input schema.";
            if field.contains('-') {
                return Err(UNKNOWN_OPTION);
            }
            let name = field.replace('_', "-");
            let kind = self.policy.option(entry, &name).ok_or(UNKNOWN_OPTION)?;
            push_option(&mut argv, &name, kind, &value)?;
        }
        if !positionals.is_empty() {
            argv.push("--".into());
            argv.extend(positionals);
        }
        let confirmation_bytes = if self.policy.requires_confirmation(entry) && !dry_run {
            YES.len() + 1
        } else {
            0
        };
        if argv
            .iter()
            .any(|arg| arg.len() > MAX_ARG || arg.contains('\0'))
            || argv.iter().map(|arg| arg.len() + 1).sum::<usize>() + confirmation_bytes
                > 2 * MAX_ARG
        {
            return Err("Arguments exceed the allowed size or contain a NUL character.");
        }

        Ok(PreparedInvocation {
            argv,
            stdin,
            format,
            dry_run,
        })
    }

    pub fn invocation(
        &self,
        mut prepared: PreparedInvocation,
        per_call_approval: bool,
    ) -> Result<Invocation, &'static str> {
        if *self.stopping.borrow() {
            return Err("The Proton MCP server is shutting down.");
        }
        let permit = self
            .execution_slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| "A Proton CLI call is already running. Wait for it to finish.")?;

        if per_call_approval && !prepared.dry_run {
            prepared.argv.insert(0, YES.into());
        }
        let mut command = Command::new(&self.binary);
        command.args(prepared.argv).env_clear();
        for name in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "TMPDIR",
            "TZ",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "PROTON_CONFIRM",
        ] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .env("PROTON_NO_UPDATE_CHECK", "1")
            .stdin(if prepared.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        Ok(Invocation {
            _permit: permit,
            command,
            stdin: prepared.stdin,
            format: prepared.format,
            timeout: self.timeout,
            stopping: self.stopping.subscribe(),
        })
    }
}

fn take_argument<T: DeserializeOwned>(
    arguments: &mut Map<String, Value>,
    name: &str,
) -> Result<Option<T>, &'static str> {
    arguments
        .remove(name)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "A tool argument has the wrong type. Check the tool's input schema.")
}

fn push_option(
    argv: &mut Vec<String>,
    name: &str,
    kind: FlagType,
    value: &Value,
) -> Result<(), &'static str> {
    const BAD_VALUE: &str = "An option has the wrong type or too many values. See proton_describe.";
    match kind {
        FlagType::Bool => argv.push(format!("--{name}={}", value.as_bool().ok_or(BAD_VALUE)?)),
        FlagType::Int => argv.push(format!("--{name}={}", value.as_i64().ok_or(BAD_VALUE)?)),
        FlagType::String => argv.push(format!("--{name}={}", value.as_str().ok_or(BAD_VALUE)?)),
        FlagType::StringArray | FlagType::StringSlice => {
            let items = value
                .as_array()
                .filter(|items| items.len() <= MAX_VALUES)
                .ok_or(BAD_VALUE)?;
            let items = items
                .iter()
                .map(|item| item.as_str().ok_or(BAD_VALUE))
                .collect::<Result<Vec<_>, _>>()?;
            if matches!(kind, FlagType::StringArray) {
                argv.extend(items.iter().map(|item| format!("--{name}={item}")));
            } else if !items.is_empty() {
                // pflag stringSlice is a CSV record. Quote each field, including empty ones.
                let csv = items
                    .iter()
                    .map(|item| format!("\"{}\"", item.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(",");
                argv.push(format!("--{name}={csv}"));
            }
        }
    }
    Ok(())
}

async fn collect(child: &mut Child, input: Option<Vec<u8>>) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut stdout = child
        .stdout
        .take()
        .expect("stdout was piped")
        .take((MAX_OUTPUT + 1) as u64);
    let mut stdin = child.stdin.take();
    let write = async {
        if let (Some(pipe), Some(input)) = (&mut stdin, input) {
            let result = pipe.write_all(&input).await;
            drop(stdin.take());
            match result {
                Err(error) if error.kind() != ErrorKind::BrokenPipe => return Err(error),
                _ => {}
            }
        }
        Ok(())
    };
    let read = async {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await?;
        if bytes.len() > MAX_OUTPUT {
            return Err(io::Error::new(ErrorKind::FileTooLarge, "output size limit"));
        }
        Ok(bytes)
    };
    let ((), bytes) = tokio::try_join!(write, read)?;
    Ok((child.wait().await?, bytes))
}

pub async fn execute(
    mut invocation: Invocation,
    mut cancel: Option<oneshot::Receiver<()>>,
) -> Value {
    const CANCELLED: &str =
        "Proton CLI execution was cancelled. Check state before retrying a change.";
    if *invocation.stopping.borrow()
        || cancel.as_mut().is_some_and(|cancel| {
            !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty))
        })
    {
        return tool_error(CANCELLED);
    }
    let Ok(mut child) = invocation.command.spawn() else {
        return tool_error("Could not start the configured Proton CLI executable.");
    };
    let result = tokio::select! {
        biased;
        _ = invocation.stopping.wait_for(|stopping| *stopping) => None,
        _ = wait_for_cancellation(cancel) => None,
        result = tokio::time::timeout(invocation.timeout, collect(&mut child, invocation.stdin)) => Some(result),
    };
    match result {
        Some(Ok(Ok((status, bytes)))) if status.success() => output(bytes, invocation.format),
        Some(Ok(Ok((status, _)))) => tool_error(&exit_message(status)),
        other => {
            // Wait for termination before allowing another operation on this profile.
            terminate(&mut child).await;
            let message = match other {
                None => CANCELLED,
                Some(Err(_)) => "Proton CLI timed out. Check state before retrying a change.",
                Some(Ok(Err(error))) if error.kind() == ErrorKind::FileTooLarge => {
                    "Proton CLI output exceeded 1 MiB. Use a smaller page or narrower selection. Check state before retrying a change."
                }
                _ => {
                    "Proton CLI output could not be collected. Check state before retrying a change."
                }
            };
            tool_error(message)
        }
    }
}

async fn wait_for_cancellation(cancel: Option<oneshot::Receiver<()>>) {
    match cancel {
        Some(cancel) => {
            let _ = cancel.await;
        }
        None => std::future::pending().await,
    }
}

async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(group) = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()) {
        // SAFETY: spawn assigned this unreaped child a new group with its own PID.
        // Signal the group before waiting so helpers cannot hold our pipes open.
        unsafe {
            libc::killpg(group, libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

fn exit_message(status: ExitStatus) -> String {
    let info = match status.code() {
        Some(1) => "Check the command synopsis, required inputs and option values.",
        Some(2) => "Sign in or unlock this Proton profile in your terminal.",
        Some(3) => "The requested Proton object was not found.",
        Some(4) => "The reference was ambiguous or the operation conflicted.",
        Some(5) => "A Proton network or server error occurred.",
        Some(6) => "Proton CLI refused the operation under its confirmation policy.",
        Some(7) => "Proton CLI reported an internal error.",
        Some(8) => "Proton CLI does not support this operation.",
        Some(9 | 130) | None => "Check Proton state before retrying a change.",
        _ => "Proton CLI did not complete the command successfully.",
    };
    match status.code() {
        Some(code) => format!("Proton CLI exited with code {code}. {info}"),
        None => format!("Proton CLI was terminated. {info}"),
    }
}

fn output(bytes: Vec<u8>, format: Format) -> Value {
    if bytes.is_empty() {
        return json!({"content": [{"type": "text", "text": "Proton CLI completed successfully."}]});
    }
    match String::from_utf8(bytes) {
        Ok(text) => {
            if matches!(format, Format::Json)
                && let Ok(parsed) = serde_json::from_str::<Value>(&text)
            {
                return json!({"content": [{"type": "text", "text": text}], "structuredContent": {"data": parsed}});
            }
            json!({"content": [{"type": "text", "text": text}]})
        }
        Err(error) => {
            structured(json!({"encoding": "base64", "data": STANDARD.encode(error.into_bytes())}))
        }
    }
}

pub fn structured(value: Value) -> Value {
    json!({"content": [{"type": "text", "text": value.to_string()}], "structuredContent": value})
}

pub fn tool_error(message: &str) -> Value {
    json!({"isError": true, "content": [{"type": "text", "text": message}]})
}
