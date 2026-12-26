use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use crate::{process::Settings, server};

pub const DEFAULT_ADDRESS: &str = "127.0.0.1:8750";
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 32;

struct State {
    settings: Settings,
    token: String,
    host: String,
    origin: String,
}

type Reply = Response<Full<Bytes>>;

pub async fn serve(settings: Settings, address: SocketAddr) -> Result<(), &'static str> {
    if !address.ip().is_loopback() {
        return Err("The HTTP listener requires a loopback IP address.");
    }
    let token = std::env::var("PROTON_MCP_HTTP_TOKEN")
        .ok()
        .filter(|token| {
            (32..=256).contains(&token.len())
                && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .ok_or("Set PROTON_MCP_HTTP_TOKEN to a random token of 32 to 256 letters, digits, hyphens or underscores.")?;
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| "Could not bind the MCP HTTP listener.")?;
    let host = listener
        .local_addr()
        .map_err(|_| "Could not read the MCP HTTP address.")?
        .to_string();
    let origin = format!("http://{host}");
    let state = Arc::new(State {
        settings,
        token,
        host,
        origin,
    });
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let shutdown = shutdown_signal()?;
    tokio::pin!(shutdown);
    eprintln!("proton-cli-mcp listening at {}/mcp", state.origin);

    loop {
        let (stream, _) = tokio::select! {
            _ = &mut shutdown => return Ok(()),
            result = listener.accept() => result.map_err(|_| "The MCP HTTP listener could not accept a connection.")?,
        };
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(respond(&state, request).await) }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(IO_TIMEOUT)
                .max_buf_size(32 * 1024)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn shutdown_signal() -> Result<impl Future<Output = ()>, &'static str> {
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|_| "Could not register the HTTP shutdown signal.")?;
    Ok(async move {
        #[cfg(unix)]
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    })
}

async fn respond(state: &State, request: Request<Incoming>) -> Reply {
    let headers = request.headers();
    // Use the actual listener authority. Forwarded host and origin headers are untrusted.
    if !only_header(headers, header::HOST).is_some_and(|host| host == state.host.as_bytes())
        || (headers.contains_key(header::ORIGIN)
            && !only_header(headers, header::ORIGIN)
                .is_some_and(|origin| origin == state.origin.as_bytes()))
        || request
            .uri()
            .authority()
            .is_some_and(|authority| authority.as_str() != state.host)
    {
        return empty(StatusCode::FORBIDDEN);
    }
    if request.uri().path() != "/mcp" || request.uri().query().is_some() {
        return empty(StatusCode::NOT_FOUND);
    }
    if !only_header(headers, header::AUTHORIZATION)
        .is_some_and(|value| authorized(value, &state.token))
    {
        let mut response = empty(StatusCode::UNAUTHORIZED);
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"proton-cli-mcp\""),
        );
        return response;
    }
    // This server replies with JSON to POSTs. GET has no unsolicited event stream.
    if request.method() != Method::POST {
        let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    if !only_header(headers, header::CONTENT_TYPE).is_some_and(|value| {
        value
            .split(|byte| *byte == b';')
            .next()
            .is_some_and(|media| media.trim_ascii().eq_ignore_ascii_case(b"application/json"))
    }) {
        return empty(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    let (parts, incoming) = request.into_parts();
    let body = tokio::time::timeout(
        IO_TIMEOUT,
        Limited::new(incoming, server::MAX_REQUEST).collect(),
    )
    .await;
    let bytes = match body {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(error)) if error.is::<LengthLimitError>() => {
            return empty(StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(Err(_)) => return empty(StatusCode::BAD_REQUEST),
        Err(_) => return empty(StatusCode::REQUEST_TIMEOUT),
    };
    let message = match serde_json::from_slice(&bytes) {
        Ok(message) => message,
        Err(_) => return json_reply(StatusCode::BAD_REQUEST, server::parse_error()),
    };
    let modern = match validate_protocol(&parts.headers, &message) {
        Ok(modern) => modern,
        Err(error) => return json_reply(StatusCode::BAD_REQUEST, error),
    };
    match server::stateless(&state.settings, message, modern).await {
        Some(message) => {
            let status = match message["error"]["code"].as_i64() {
                Some(-32600) => StatusCode::BAD_REQUEST,
                Some(-32601) if modern => StatusCode::NOT_FOUND,
                Some(-32602) if modern => StatusCode::BAD_REQUEST,
                _ => StatusCode::OK,
            };
            json_reply(status, message)
        }
        None => empty(StatusCode::ACCEPTED),
    }
}

fn validate_protocol(headers: &HeaderMap, message: &Value) -> Result<bool, Value> {
    let version_header = HeaderName::from_static("mcp-protocol-version");
    let version = only_header(headers, version_header.clone())
        .and_then(|value| std::str::from_utf8(value).ok());
    let meta = &message["params"]["_meta"];
    let body_version = &meta["io.modelcontextprotocol/protocolVersion"];
    if !headers.contains_key(version_header) && body_version.is_null() {
        return Ok(false);
    }

    let id = message
        .get("id")
        .filter(|id| id.is_string() || id.is_i64() || id.is_u64())
        .cloned()
        .unwrap_or(Value::Null);
    let mismatch = || {
        server::rpc_error(
            id.clone(),
            -32020,
            "MCP headers must match the request metadata.",
        )
    };
    let version = version.ok_or_else(mismatch)?;
    if !server::HTTP_VERSIONS.contains(&version) {
        let mut error = server::rpc_error(id, -32022, "Unsupported protocol version.");
        error["error"]["data"] = json!({"supported": server::HTTP_VERSIONS, "requested": version});
        return Err(error);
    }
    if version != server::MODERN_VERSION && body_version.is_null() {
        return Ok(false);
    }
    let Some(body_version) = body_version.as_str() else {
        return Err(server::rpc_error(
            id,
            -32602,
            "MCP request metadata requires a protocol version.",
        ));
    };
    let method = message["method"].as_str();
    if version != server::MODERN_VERSION
        || body_version != version
        || only_header(headers, HeaderName::from_static("mcp-method")) != method.map(str::as_bytes)
        || method.is_none()
        || (method == Some("tools/call") && !matches_mcp_name(headers, &message["params"]["name"]))
    {
        return Err(mismatch());
    }
    if !meta["io.modelcontextprotocol/clientCapabilities"].is_object() {
        return Err(server::rpc_error(
            id,
            -32602,
            "MCP request metadata requires client capabilities.",
        ));
    }
    Ok(true)
}

fn matches_mcp_name(headers: &HeaderMap, name: &Value) -> bool {
    let (Some(name), Some(value)) = (
        name.as_str(),
        only_header(headers, HeaderName::from_static("mcp-name")),
    ) else {
        return false;
    };
    if let Some(encoded) = value
        .strip_prefix(b"=?base64?")
        .and_then(|value| value.strip_suffix(b"?="))
    {
        return STANDARD
            .decode(encoded)
            .is_ok_and(|decoded| decoded == name.as_bytes());
    }
    value == name.as_bytes()
}

fn only_header(headers: &HeaderMap, name: HeaderName) -> Option<&[u8]> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then_some(value.as_bytes())
}

fn authorized(value: &[u8], token: &str) -> bool {
    let Some(space) = value.iter().position(|byte| *byte == b' ') else {
        return false;
    };
    value[..space].eq_ignore_ascii_case(b"Bearer")
        && bool::from(value[space + 1..].ct_eq(token.as_bytes()))
}

fn empty(status: StatusCode) -> Reply {
    reply(status, Bytes::new())
}

fn json_reply(status: StatusCode, message: Value) -> Reply {
    let mut response = reply(status, Bytes::from(message.to_string()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn reply(status: StatusCode, body: Bytes) -> Reply {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
