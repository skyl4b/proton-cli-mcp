#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

const BINARY: &str = env!("CARGO_BIN_EXE_proton-cli-mcp");
const TOKEN: &str = "http-test-token-01-http-test-token-01";
const DELETE_EVENT: &str = "proton_calendar_events_delete";
const DELETE_COMMAND: &str = "calendar events delete";
const CONFIRMATION_CLI: &str = r#"
case " $* " in
  *' calendar events delete '*)
    printf '%s\n' "$*" >> "$HOME/calendar-calls"
    [ "$PROTON_CONFIRM" != 'deletions=deny' ] || exit 6
    case " $* " in
      *' --dry-run '*)
        case " $* " in *' --yes '*) exit 7 ;; esac
        printf '{"preview":true}\n'
        ;;
      *' --yes '*) printf '{"deleted":true}\n' ;;
      *) exit 6 ;;
    esac
    exit 0
    ;;
esac
"#;

struct Server {
    child: Child,
    address: SocketAddr,
    home: PathBuf,
}

impl Server {
    fn start(bind: &str, published_host: Option<&str>) -> Self {
        Self::start_configured(bind, published_host, &[])
    }

    fn start_configured(bind: &str, published_host: Option<&str>, env: &[(&str, &str)]) -> Self {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let home =
            std::env::temp_dir().join(format!("proton-mcp-http-{}-{sequence}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let cli = home.join("proton");
        let shell = option_env!("PROTON_MCP_TEST_SHELL").unwrap_or("/bin/sh");
        let sleep = option_env!("PROTON_MCP_TEST_SLEEP").unwrap_or("/bin/sleep");
        fs::write(&cli, format!("#!{shell}\n[ -z \"$PROTON_MCP_HTTP_TOKEN\" ] || exit 7\n{CONFIRMATION_CLI}\ncase \" $* \" in *' --keyword=slow '*) printf ready > \"$HOME/running\"; exec '{sleep}' 3;; esac\nprintf '{{\"fake\":true}}\\n'\n")).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = Command::new(BINARY);
        command
            .args(["--http", bind])
            .env_clear()
            .env("HOME", &home)
            .env("PROTON_MCP_BIN", cli)
            .env("PROTON_MCP_HTTP_TOKEN", TOKEN)
            .env("PROTON_MCP_TIMEOUT_SECONDS", "1")
            .envs(env.iter().copied())
            .stderr(Stdio::piped());
        if let Some(host) = published_host {
            command.env("PROTON_MCP_HTTP_HOST", host);
        }
        let mut child = command.spawn().unwrap();
        let mut startup = String::new();
        BufReader::new(child.stderr.take().unwrap())
            .read_line(&mut startup)
            .unwrap();
        let (_, url) = startup.trim_end().split_once("http://").expect(&startup);
        let mut address: SocketAddr = url.strip_suffix("/mcp").unwrap().parse().unwrap();
        if address.ip().is_unspecified() {
            address.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        }
        Self {
            child,
            address,
            home,
        }
    }

    fn send(&self, method: &str, host: &str, headers: &str, body: &str) -> TcpStream {
        let wait = Duration::from_secs(5);
        let mut socket = TcpStream::connect_timeout(&self.address, wait).unwrap();
        socket.set_read_timeout(Some(wait)).unwrap();
        socket.set_write_timeout(Some(wait)).unwrap();
        write!(socket, "{method} /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len()).unwrap();
        socket
    }

    fn request(&self, method: &str, host: &str, headers: &str, body: &str) -> (u16, String) {
        let mut response = String::new();
        self.send(method, host, headers, body)
            .read_to_string(&mut response)
            .unwrap();
        let status = response.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, response)
    }
}

#[test]
fn bridge_listener_uses_the_explicit_published_loopback_authority() {
    let host = "127.0.0.1:8750";
    let server = Server::start("0.0.0.0:0", Some(host));
    let headers = format!("Authorization: Bearer {TOKEN}\r\nOrigin: http://{host}\r\n");
    let ping = r#"{"jsonrpc":"2.0","method":"ping","id":10}"#;
    assert_eq!(server.request("POST", host, &headers, ping).0, 200);
    let foreign_origin = headers.replace("Origin: http://", "Origin: https://");
    assert_eq!(server.request("POST", host, &foreign_origin, ping).0, 403);
    assert_eq!(
        server.request("POST", "localhost:8750", &headers, ping).0,
        403
    );
}

#[test]
fn bridge_listener_enforces_the_configured_dns_authority() {
    let host = "proton-mcp:8750";
    let server = Server::start("0.0.0.0:0", Some(host));
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let origin = format!("Origin: http://{host}\r\n");
    let headers = format!("{auth}{origin}");
    let ping = r#"{"jsonrpc":"2.0","method":"ping","id":10}"#;
    assert_eq!(server.request("POST", host, &auth, ping).0, 200);
    assert_eq!(server.request("POST", host, &headers, ping).0, 200);
    assert_eq!(server.request("POST", host, &origin, ping).0, 401);
    let wrong_token = format!("Authorization: Bearer wrong-token\r\n{origin}");
    assert_eq!(server.request("POST", host, &wrong_token, ping).0, 401);
    for wrong_host in ["other-container:8750", "proton-mcp:8751", "PROTON-MCP:8750"] {
        assert_eq!(server.request("POST", wrong_host, &headers, ping).0, 403);
    }
    let foreign_origin = format!("{auth}Origin: http://other-container:8750\r\n");
    assert_eq!(server.request("POST", host, &foreign_origin, ping).0, 403);
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn parse_response(response: &str) -> Value {
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn modern_delete(server: &Server, id: u32, mut params: Value, capability: Value) -> Value {
    params["name"] = json!(DELETE_EVENT);
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": capability,
    });
    let body =
        json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":params}).to_string();
    let headers = format!(
        "Authorization: Bearer {TOKEN}\r\nMCP-Protocol-Version: 2026-07-28\r\nMCP-Method: tools/call\r\nMCP-Name: {DELETE_EVENT}\r\n"
    );
    let (status, response) = server.request("POST", &server.address.to_string(), &headers, &body);
    assert_eq!(status, 200, "{response}");
    parse_response(&response)["result"].clone()
}

#[test]
fn confirmation_allows_only_the_approved_invocation_once() {
    let server = Server::start_configured(
        "127.0.0.1:0",
        None,
        &[
            ("PROTON_MCP_PROFILE", "work"),
            ("PROTON_MCP_ALLOW", DELETE_COMMAND),
            ("PROTON_MCP_CONFIRM", DELETE_COMMAND),
        ],
    );
    let call =
        |id, params| modern_delete(&server, id, params, json!({"elicitation": {"form": {}}}));
    let arguments = json!({"refs":["event-1"], "onwards":false});
    let prompt = call(1, json!({"arguments":arguments}));
    assert_eq!(prompt["resultType"], "input_required");
    let elicitation = &prompt["inputRequests"]["confirm"];
    assert_eq!(elicitation["method"], "elicitation/create");
    let message = elicitation["params"]["message"].as_str().unwrap();
    for expected in [DELETE_COMMAND, "work", "event-1", "\"onwards\":false"] {
        assert!(message.contains(expected), "{message}");
    }
    let retry = json!({
        "arguments":arguments,
        "requestState":prompt["requestState"],
        "inputResponses":{"confirm":{"action":"accept"}},
    });
    let mut changed = retry.clone();
    changed["arguments"]["refs"] = json!(["event-2"]);
    assert_eq!(call(2, changed)["isError"], true);
    let mut changed = retry.clone();
    changed["arguments"]["onwards"] = json!(true);
    assert_eq!(call(3, changed)["isError"], true);
    assert_eq!(call(1, retry.clone())["isError"], true);
    let calls = server.home.join("calendar-calls");
    assert!(!calls.exists());

    assert_eq!(
        call(4, retry.clone())["structuredContent"]["data"]["deleted"],
        true
    );
    assert_eq!(call(5, retry)["isError"], true);
    let next = call(6, json!({"arguments":arguments}));
    assert_eq!(next["resultType"], "input_required");
    assert_ne!(next["requestState"], prompt["requestState"]);
    let mut decline = json!({
        "arguments":arguments,
        "requestState":next["requestState"],
        "inputResponses":{"confirm":{"action":"decline"}},
    });
    assert_eq!(call(7, decline.clone())["isError"], true);
    decline["inputResponses"]["confirm"] = json!({"action":"accept", "content":{}});
    assert_eq!(call(8, decline)["isError"], true);
    let recorded = fs::read_to_string(calls).unwrap();
    assert_eq!(recorded.lines().count(), 1);
    assert!(recorded.starts_with("--yes "));
    assert!(recorded.contains("--onwards=false -- event-1"));

    let preview = call(9, json!({"arguments":{"refs":["event-1"], "dry_run":true}}));
    assert_eq!(preview["structuredContent"]["data"]["preview"], true);
}

#[test]
fn confirmation_requires_a_capable_client_and_preserves_upstream_denials() {
    let server = Server::start_configured(
        "127.0.0.1:0",
        None,
        &[
            ("PROTON_MCP_ALLOW", DELETE_COMMAND),
            ("PROTON_MCP_CONFIRM", DELETE_COMMAND),
            ("PROTON_CONFIRM", "deletions=deny"),
        ],
    );
    let arguments = json!({"refs":["event-1"]});
    let params = json!({"name":DELETE_EVENT, "arguments":arguments});
    let legacy = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":params});
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let (_, response) = server.request(
        "POST",
        &server.address.to_string(),
        &auth,
        &legacy.to_string(),
    );
    assert_eq!(parse_response(&response)["result"]["isError"], true);
    let call = |id, params| modern_delete(&server, id, params, json!({"elicitation": {}}));
    let unsupported = modern_delete(
        &server,
        2,
        params.clone(),
        json!({"elicitation":{"url":{}}}),
    );
    assert_eq!(unsupported["isError"], true);
    let mut direct_yes = params.clone();
    direct_yes["arguments"]["yes"] = json!(true);
    assert_eq!(call(3, direct_yes)["isError"], true);
    assert!(!server.home.join("calendar-calls").exists());

    let prompt = call(4, params);
    let denied = call(
        5,
        json!({
            "arguments":arguments,
            "requestState":prompt["requestState"],
            "inputResponses":{"confirm":{"action":"accept", "content":{}}},
        }),
    );
    assert_eq!(denied["isError"], true);
    assert!(
        denied["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("code 6")
    );
}

#[test]
fn http_requires_a_token_and_explicit_host_for_non_loopback() {
    for (address, token, reason) in [
        ("127.0.0.1:0", "", "PROTON_MCP_HTTP_TOKEN"),
        ("0.0.0.0:0", TOKEN, "PROTON_MCP_HTTP_HOST"),
    ] {
        let result = Command::new(BINARY)
            .args(["--http", address])
            .env_clear()
            .env("PROTON_MCP_BIN", BINARY)
            .env("PROTON_MCP_HTTP_TOKEN", token)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(reason));
    }
}

#[test]
fn both_protocol_eras_share_proton_policy_over_http() {
    let server = Server::start("127.0.0.1:0", None);
    let host = server.address.to_string();
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let initialize = json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"test","version":"1"}}}).to_string();
    let (status, response) = server.request("POST", &host, "", &initialize);
    assert_eq!(status, 401);
    assert!(response.contains("www-authenticate: Bearer"));
    assert_eq!(
        server
            .request("POST", "example.invalid", &auth, &initialize)
            .0,
        403
    );
    let foreign_origin = format!("{auth}Origin: https://example.invalid\r\n");
    assert_eq!(
        server
            .request("POST", &host, &foreign_origin, &initialize)
            .0,
        403
    );
    let (status, response) = server.request("POST", &host, &auth, &initialize);
    assert_eq!(status, 200);
    assert_eq!(
        parse_response(&response)["result"]["protocolVersion"],
        "2025-11-25"
    );
    assert!(!response.contains("mcp-session-id"));
    let older = initialize.replace("2025-11-25", "2024-11-05");
    let (status, response) = server.request("POST", &host, &auth, &older);
    assert_eq!(status, 200);
    assert_eq!(
        parse_response(&response)["result"]["protocolVersion"],
        "2025-11-25"
    );
    let (status, response) = server.request(
        "POST",
        &host,
        &format!("{auth}Mcp-Method: ping\r\n"),
        &initialize,
    );
    assert_eq!(status, 400);
    assert_eq!(parse_response(&response)["error"]["code"], -32020);
    assert_eq!(server.request("GET", &host, &auth, "").0, 405);
    let notification = json!({"jsonrpc":"2.0", "method":"notifications/initialized"}).to_string();
    let (status, response) = server.request("POST", &host, &auth, &notification);
    assert_eq!(status, 202);
    assert!(response.ends_with("\r\n\r\n"));
    assert_eq!(
        server
            .request("POST", &host, &auth, &"x".repeat(256 * 1024 + 1))
            .0,
        413
    );

    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28", "io.modelcontextprotocol/clientCapabilities":{}});
    let discover =
        json!({"jsonrpc":"2.0", "id":2, "method":"server/discover", "params":{"_meta":meta}})
            .to_string();
    let modern = format!("{auth}MCP-Protocol-Version: 2026-07-28\r\n");
    let (status, response) = server.request(
        "POST",
        &host,
        &format!("{modern}Mcp-Method: server/discover\r\n"),
        &discover,
    );
    assert_eq!(status, 200);
    let result = &parse_response(&response)["result"];
    assert_eq!(result["supportedVersions"][0], "2026-07-28");
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["cacheScope"], "private");
    let (status, response) = server.request(
        "POST",
        &host,
        &format!("{modern}Mcp-Method: tools/list\r\n"),
        &discover,
    );
    assert_eq!(status, 400);
    assert_eq!(parse_response(&response)["error"]["code"], -32020);
    let list = json!({"jsonrpc":"2.0", "id":3, "method":"tools/list", "params":{"_meta":meta}})
        .to_string();
    let (status, response) = server.request(
        "POST",
        &host,
        &format!("{modern}Mcp-Method: tools/list\r\n"),
        &list,
    );
    assert_eq!(status, 200);
    let listing = parse_response(&response);
    let tools = listing["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "proton_version"));
    assert!(
        !tools
            .iter()
            .any(|tool| tool["name"] == "proton_pass_items_get")
    );
    let call = |name| {
        json!({"jsonrpc":"2.0", "id":4, "method":"tools/call", "params":{"_meta":meta,"name":name, "arguments":{}}}).to_string()
    };
    let version_headers = format!("{modern}Mcp-Method: tools/call\r\nMcp-Name: proton_version\r\n");
    let pass_headers =
        format!("{modern}Mcp-Method: tools/call\r\nMcp-Name: proton_pass_items_get\r\n");
    let (status, response) =
        server.request("POST", &host, &pass_headers, &call("proton_pass_items_get"));
    assert_eq!(status, 400);
    assert_eq!(parse_response(&response)["error"]["code"], -32602);
    let (status, response) =
        server.request("POST", &host, &version_headers, &call("proton_version"));
    assert_eq!(status, 200);
    assert_eq!(
        parse_response(&response)["result"]["structuredContent"]["data"]["fake"],
        true
    );

    let slow = json!({"jsonrpc":"2.0", "id":5, "method":"tools/call", "params":{"name":"proton_contacts_list", "arguments":{"keyword":"slow"}}}).to_string();
    let socket = server.send("POST", &host, &auth, &slow);
    let until = std::time::Instant::now() + Duration::from_millis(750);
    while !server.home.join("running").exists() {
        assert!(std::time::Instant::now() < until, "CLI call did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(socket);
    let (_, response) = server.request("POST", &host, &version_headers, &call("proton_version"));
    assert!(response.contains("already running"));
    // Let the bounded child complete cleanup before dropping the test listener.
    std::thread::sleep(Duration::from_secs(1));
    let (_, response) = server.request("POST", &host, &version_headers, &call("proton_version"));
    assert_eq!(
        parse_response(&response)["result"]["structuredContent"]["data"]["fake"],
        true
    );
}
