#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

struct Client {
    directory: PathBuf,
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
}

impl Client {
    fn new(config: &[(&str, &str)]) -> Self {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "proton-mcp-test-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        let binary = directory.join("proton");
        let shell = option_env!("PROTON_MCP_TEST_SHELL").unwrap_or("/bin/sh");
        let sleep = option_env!("PROTON_MCP_TEST_SLEEP").unwrap_or("/bin/sleep");
        fs::write(
            &binary,
            format!("#!{shell}\n{}", FAKE_CLI.replace("@sleep@", sleep)),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_proton-cli-mcp"))
            .env_clear()
            .env("HOME", &directory)
            .env("PROTON_MCP_BIN", binary)
            .env("PROTON_API_URL", "unexpected")
            .env("PROTON_PASSWORD", "unexpected")
            .envs(config.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let response =
                    serde_json::from_str(&line.unwrap()).expect("stdout is JSON-RPC only");
                if sender.send(response).is_err() {
                    break;
                }
            }
        });
        Self {
            directory,
            child,
            input,
            output,
        }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.input.as_mut().unwrap(), "{message}").unwrap();
    }

    fn receive(&self) -> Value {
        self.output
            .recv_timeout(Duration::from_secs(5))
            .expect("server reply before deadline")
    }

    fn request(&mut self, id: u32, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    fn initialize(&mut self) {
        self.request(1, "initialize", json!({
            "protocolVersion": "2025-11-25", "clientInfo": {"name": "test", "version": "1"}, "capabilities": {}
        }));
        assert_eq!(self.receive()["result"]["protocolVersion"], "2025-11-25");
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    fn call(&mut self, id: u32, tool: &str, args: Value) {
        self.request(id, "tools/call", json!({"name": tool, "arguments": args}));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.input.take();
        if !matches!(
            self.output.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

const FAKE_CLI: &str = r#"
case " $* " in
  *' --keyword=fail '*) printf 'private diagnostic\n' >&2; exit 2 ;;
  *' --keyword=slow '*) exec '@sleep@' 3 ;;
  *' --keyword=shutdown '*)
    ('@sleep@' 2; printf 'finished\n' > "$HOME/helper-finished") &
    printf 'started\n' > "$HOME/cli-started"
    wait
    ;;
  *' --keyword=large '*)
    n=0
    while [ "$n" -lt 1025 ]; do printf '%1024s' ''; n=$((n + 1)); done
    ;;
  *' --output=text '*) printf 'argv=%s\n' "$@"; printf 'endpoint=%s\ncredential=%s\n' "$PROTON_API_URL" "$PROTON_PASSWORD"
    if IFS= read -r data; then printf 'stdin=%s\n' "$data"; fi ;;
  *) printf '{"fake":true}\n' ;;
esac
"#;

#[test]
fn stdio_rejects_non_request_json_and_stays_usable() {
    let mut client = Client::new(&[]);
    client.initialize();
    for (input, code) in [
        (r#"["2.0","ping",40,{}]"#, -32600),
        (
            r#"{"jsonrpc":"2.0","id":40,"method":"ping","method":"ping"}"#,
            -32600,
        ),
        (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600),
        (r#"{"jsonrpc":"2.0","method":null,size}"#, -32700),
    ] {
        writeln!(client.input.as_mut().unwrap(), "{input}").unwrap();
        let response = client.receive();
        assert_eq!(response["error"]["code"], code);
        assert!(response["id"].is_null());
    }
    client.request(41, "ping", json!(null));
    let response = client.receive();
    assert_eq!(response["id"], 41);
    assert_eq!(response["error"]["code"], -32602);
    client.request(42, "ping", json!({}));
    assert_eq!(client.receive()["result"], json!({}));
}

#[test]
fn sigterm_reaps_active_cli_and_stops_its_helper() {
    let mut client = Client::new(&[]);
    client.initialize();
    client.call(2, "proton_contacts_list", json!({"keyword":"shutdown"}));
    let starts_before = std::time::Instant::now() + Duration::from_secs(3);
    while !client.directory.join("cli-started").exists() {
        assert!(
            std::time::Instant::now() < starts_before,
            "CLI did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let pid = libc::pid_t::try_from(client.child.id()).unwrap();
    // SAFETY: this PID belongs to the server subprocess owned by the fixture.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    assert!(matches!(
        client.output.recv_timeout(Duration::from_secs(3)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert!(client.child.wait().unwrap().success());
    std::thread::sleep(Duration::from_millis(2100));
    assert!(!client.directory.join("helper-finished").exists());
}

#[test]
fn catalog_and_policy_are_enforced_over_stdio() {
    let mut client = Client::new(&[]);
    client.request(0, "tools/list", json!({}));
    assert_eq!(client.receive()["error"]["code"], -32002);
    client.initialize();
    client.request(2, "tools/list", json!({}));
    let listing = client.receive();
    let listed = listing["result"]["tools"].as_array().unwrap();
    let mail_list = listed
        .iter()
        .find(|tool| tool["name"] == "proton_mail_messages_list")
        .unwrap();
    assert_eq!(mail_list["annotations"]["readOnlyHint"], true);
    assert_eq!(
        mail_list["inputSchema"]["properties"]["unread"]["type"],
        "boolean"
    );
    assert_eq!(
        mail_list["inputSchema"]["properties"]["limit"]["type"],
        "integer"
    );
    let contact = listed
        .iter()
        .find(|tool| tool["name"] == "proton_contacts_get")
        .unwrap();
    assert_eq!(contact["inputSchema"]["required"], json!(["ref"]));
    assert!(!listed.iter().any(|tool| matches!(
        tool["name"].as_str(),
        Some("proton_run" | "proton_mail_messages_send" | "proton_pass_items_get" | "proton_api")
    )));
    client.call(
        3,
        "proton_catalog",
        json!({"enabled_only": false, "limit": 1}),
    );
    let catalog = client.receive();
    let bundled_catalog: Value =
        serde_json::from_str(include_str!("../data/commands.json")).unwrap();
    assert_eq!(
        catalog["result"]["structuredContent"]["upstream_version"],
        bundled_catalog["upstream_version"]
    );
    assert_eq!(catalog["result"]["structuredContent"]["total"], 466);
    assert_eq!(catalog["result"]["structuredContent"]["next_offset"], 1);
    client.call(4, "proton_describe", json!({"command": "drive items get"}));
    let description = client.receive();
    assert_eq!(
        description["result"]["structuredContent"]["tool"],
        "proton_drive_items_get"
    );
    assert_eq!(
        description["result"]["structuredContent"]["local_options"]["link-password-file"]["enabled"],
        false
    );

    for (id, tool) in [
        (5, "proton_mail_messages_get"),
        (6, "proton_pass_items_get"),
        (7, "proton_api"),
        (8, "proton_run"),
    ] {
        client.call(id, tool, json!({}));
        assert_eq!(client.receive()["error"]["code"], -32602);
    }
    for (id, tool, args) in [
        (
            9,
            "proton_drive_items_list",
            json!({"link_password_file": "/tmp/secret"}),
        ),
        (
            10,
            "proton_contacts_list",
            json!({"api_url": "https://example.com"}),
        ),
        (11, "proton_contacts_list", json!({"limit": "1"})),
        (
            12,
            "proton_contacts_list",
            json!({"command": "pass items get"}),
        ),
        (13, "proton_contacts_get", json!({})),
    ] {
        client.call(id, tool, args);
        assert_eq!(client.receive()["result"]["isError"], true);
    }
    client.call(14, "proton_contacts_list", json!({"limit": 1}));
    assert_eq!(
        client.receive()["result"]["structuredContent"]["data"]["fake"],
        true
    );
}

#[test]
fn tool_listing_paginates_only_enabled_commands() {
    let mut lookup = Client::new(&[]);
    lookup.initialize();
    lookup.call(
        2,
        "proton_catalog",
        json!({"enabled_only": false, "limit": 100}),
    );
    let response = lookup.receive();
    let commands: Vec<_> = response["result"]["structuredContent"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["access"] != "terminal_only")
        .collect();
    let allow = commands
        .iter()
        .map(|entry| entry["command"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join(",");
    let mut client = Client::new(&[
        ("PROTON_MCP_DEFAULT_READS", "0"),
        ("PROTON_MCP_ALLOW", &allow),
    ]);
    client.initialize();
    client.request(2, "tools/list", json!({}));
    let first = client.receive();
    let cursor = first["result"]["nextCursor"]
        .as_str()
        .expect("a second page");
    client.request(3, "tools/list", json!({"cursor": cursor}));
    let second = client.receive();
    assert!(second["result"].get("nextCursor").is_none());
    let listed: Vec<_> = [&first, &second]
        .into_iter()
        .flat_map(|page| page["result"]["tools"].as_array().unwrap())
        .map(|tool| &tool["name"])
        .collect();
    assert_eq!(listed.len(), commands.len() + 2);
    assert!(
        commands
            .iter()
            .all(|entry| listed.contains(&&entry["tool"]))
    );
    client.request(4, "tools/list", json!({"cursor": "tools-1"}));
    assert_eq!(client.receive()["error"]["code"], -32602);
}

#[test]
fn invokes_cli_with_literal_arguments_and_cleared_credentials() {
    let mut client = Client::new(&[
        ("PROTON_MCP_PROFILE", "work"),
        ("PROTON_MCP_DEFAULT_READS", "0"),
        (
            "PROTON_MCP_ALLOW",
            "contacts get, contacts delete, drive items upload, mail messages send, mail messages attachments list",
        ),
        ("PROTON_MCP_APPROVE", "mail messages send"),
    ]);
    client.initialize();
    client.call(2, "proton_contacts_list", json!({}));
    assert_eq!(client.receive()["error"]["code"], -32602);
    client.call(
        3,
        "proton_contacts_get",
        json!({
            "output_format": "text", "ref": "--profile=other; echo injected",
        }),
    );
    let response = client.receive();
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("argv=--profile=work\n"));
    assert!(
        text.contains("argv=contacts\nargv=get\nargv=--\nargv=--profile=other; echo injected\n")
    );
    assert!(text.contains("endpoint=\ncredential=\n"));
    assert!(!text.contains("argv=--yes\n"));

    client.call(
        4,
        "proton_mail_messages_send",
        json!({
            "output_format": "text", "stdin_base64": "aGVsbG8K",
            "to": ["a@example.com", "b@example.com"], "subject": "literal", "html": false,
        }),
    );
    let response = client.receive();
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("argv=--yes\n"));
    assert!(text.contains("argv=--to=a@example.com\nargv=--to=b@example.com\n"));
    assert!(text.contains("argv=--html=false\n"));
    assert!(text.contains("stdin=hello\n"));

    client.call(5, "proton_contacts_delete", json!({"refs": []}));
    assert_eq!(client.receive()["result"]["isError"], true);
    client.call(
        6,
        "proton_contacts_delete",
        json!({"refs": ["contact-1", "contact-2"], "output_format": "text"}),
    );
    let response = client.receive();
    assert!(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("argv=--\nargv=contact-1\nargv=contact-2\n")
    );
    client.call(
        7,
        "proton_drive_items_upload",
        json!({"src": "team.csv", "output_format": "text"}),
    );
    let response = client.receive();
    assert!(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("argv=--\nargv=team.csv\nendpoint=\ncredential=\n")
    );
    client.call(
        8,
        "proton_mail_messages_attachments_list",
        json!({"ref": "message-1", "include_inline": true, "output_format": "text"}),
    );
    let response = client.receive();
    assert!(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("argv=--include-inline=true\nargv=--\nargv=message-1\n")
    );
}

#[test]
fn timeouts_cancellation_and_output_limits_keep_stdio_usable() {
    let mut client = Client::new(&[("PROTON_MCP_TIMEOUT_SECONDS", "1")]);
    client.initialize();
    for (id, keyword, expected) in [
        (2, "fail", "code 2"),
        (3, "large", "1 MiB"),
        (4, "slow", "timed out"),
    ] {
        client.call(id, "proton_contacts_list", json!({"keyword": keyword}));
        let response = client.receive();
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("private diagnostic"));
    }

    client.call(5, "proton_contacts_list", json!({"keyword": "slow"}));
    client.request(6, "ping", json!({}));
    assert_eq!(client.receive()["id"], 6);
    client.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 5}}),
    );
    assert!(
        client
            .output
            .recv_timeout(Duration::from_millis(1100))
            .is_err()
    );
    client.request(7, "ping", json!({}));
    assert_eq!(client.receive()["id"], 7);
}
