use std::convert::Infallible;
use std::net::SocketAddr;
use std::num::NonZeroU16;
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

use crate::process::Settings;
use crate::server::{self, HttpProtocol, Request as RpcRequest};

pub const DEFAULT_ADDRESS: &str = "127.0.0.1:8750";
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 32;

struct State {
    settings: Arc<Settings>,
    token: String,
    host: String,
    origin: String,
}

type Reply = Response<Full<Bytes>>;

pub async fn serve(settings: Arc<Settings>, address: SocketAddr) -> Result<(), &'static str> {
    let published_host = published_host(address)?;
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
    let bound = listener
        .local_addr()
        .map_err(|_| "Could not read the MCP HTTP address.")?;
    let host = published_host.unwrap_or_else(|| bound.to_string());
    let origin = format!("http://{host}");
    let state = Arc::new(State {
        settings,
        token,
        host,
        origin,
    });
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    eprintln!("proton-cli-mcp listening at http://{bound}/mcp");

    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|_| "The MCP HTTP listener could not accept a connection.")?;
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

fn published_host(bind: SocketAddr) -> Result<Option<String>, &'static str> {
    const INVALID_HOST: &str =
        "PROTON_MCP_HTTP_HOST must be a DNS name or loopback IP address with a nonzero port.";
    match std::env::var("PROTON_MCP_HTTP_HOST") {
        Ok(host) => parse_published_host(&host).map(Some).ok_or(INVALID_HOST),
        Err(std::env::VarError::NotPresent) if bind.ip().is_loopback() => Ok(None),
        Err(std::env::VarError::NotPresent) => Err(
            "A non-loopback HTTP listener requires PROTON_MCP_HTTP_HOST to specify the published host and port.",
        ),
        Err(std::env::VarError::NotUnicode(_)) => Err(INVALID_HOST),
    }
}

fn parse_published_host(host: &str) -> Option<String> {
    if let Ok(address) = host.parse::<SocketAddr>() {
        return (address.ip().is_loopback() && address.port() != 0).then(|| address.to_string());
    }

    let (name, port) = host.rsplit_once(':')?;
    port.parse::<NonZeroU16>().ok()?;
    let name = name.strip_suffix('.').unwrap_or(name);
    // Numeric addresses must pass the loopback check above.
    let last_label = name.rsplit('.').next()?;
    let valid_name = name.len() <= 253
        && !last_label.bytes().all(|byte| byte.is_ascii_digit())
        && name.split('.').all(|label| {
            let bytes = label.as_bytes();
            bytes.len() <= 63
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        });
    (valid_name && port.bytes().all(|byte| byte.is_ascii_digit())).then(|| host.to_owned())
}

async fn respond(state: &State, request: Request<Incoming>) -> Reply {
    let headers = request.headers();
    // Use the configured authority. Ignore forwarded host and origin headers.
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
    let message = match RpcRequest::parse(&bytes) {
        Ok(message) => message,
        Err(error) => return json_reply(StatusCode::BAD_REQUEST, error),
    };
    let protocol = match validate_protocol(&parts.headers, &message) {
        Ok(protocol) => protocol,
        Err(error) => return json_reply(StatusCode::BAD_REQUEST, error),
    };
    let modern = protocol == HttpProtocol::Modern;
    if message.id.is_none()
        && message
            .params
            .as_ref()
            .is_some_and(|params| !params.is_object())
    {
        return empty(StatusCode::BAD_REQUEST);
    }
    match server::stateless(&state.settings, message, protocol).await {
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

fn validate_protocol(headers: &HeaderMap, message: &RpcRequest) -> Result<HttpProtocol, Value> {
    let version_header = HeaderName::from_static("mcp-protocol-version");
    let method_header = HeaderName::from_static("mcp-method");
    let name_header = HeaderName::from_static("mcp-name");
    let meta = message
        .params
        .as_ref()
        .and_then(|params| params.get("_meta"));
    let body_version = meta.and_then(|meta| meta.get("io.modelcontextprotocol/protocolVersion"));
    let id = || message.id.clone().unwrap_or(Value::Null);
    let mismatch =
        || server::rpc_error(id(), -32020, "MCP headers must match the request metadata.");
    let version = if headers.contains_key(&version_header) {
        let version = only_header(headers, version_header)
            .and_then(|value| std::str::from_utf8(value).ok())
            .ok_or_else(mismatch)?;
        if !server::HTTP_VERSIONS.contains(&version) {
            let mut error = server::rpc_error(id(), -32022, "Unsupported protocol version.");
            error["error"]["data"] =
                json!({"supported": server::HTTP_VERSIONS, "requested": version});
            return Err(error);
        }
        Some(version)
    } else {
        None
    };
    let modern = version == Some(server::MODERN_VERSION);
    if (modern || headers.contains_key(&method_header))
        && only_header(headers, method_header) != Some(message.method.as_bytes())
    {
        return Err(mismatch());
    }
    let name_key = match message.method.as_str() {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if headers.contains_key(&name_header) || (modern && name_key.is_some()) {
        let name = name_key.and_then(|key| message.params.as_ref()?.get(key)?.as_str());
        let header = only_header(headers, name_header);
        if !matches_mcp_name(header, name) {
            return Err(mismatch());
        }
    }
    if !modern {
        return if body_version.is_some() {
            Err(mismatch())
        } else {
            Ok(HttpProtocol::Legacy)
        };
    }
    let Some(body_version) = body_version.and_then(Value::as_str) else {
        return Err(server::rpc_error(
            id(),
            -32602,
            "MCP request metadata requires a protocol version.",
        ));
    };
    if body_version != server::MODERN_VERSION {
        return Err(mismatch());
    }
    if !meta
        .and_then(|meta| meta.get("io.modelcontextprotocol/clientCapabilities"))
        .is_some_and(Value::is_object)
    {
        return Err(server::rpc_error(
            id(),
            -32602,
            "MCP request metadata requires client capabilities.",
        ));
    }
    Ok(HttpProtocol::Modern)
}

fn matches_mcp_name(header: Option<&[u8]>, name: Option<&str>) -> bool {
    let (Some(value), Some(name)) = (header, name) else {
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

#[cfg(test)]
mod tests {
    use super::parse_published_host;

    #[test]
    fn published_host_requires_a_dns_name_or_loopback_ip_with_a_port() {
        for host in [
            "proton-mcp:8750",
            "Proton.Example.:8750",
            "127.0.0.1:8750",
            "[::1]:8750",
        ] {
            assert_eq!(parse_published_host(host).as_deref(), Some(host));
        }
        for host in [
            "proton-mcp",
            "proton-mcp:0",
            "proton-mcp:+8750",
            "proton-mcp:65536",
            "proton..example:8750",
            "-proton:8750",
            "http://proton-mcp:8750",
            "user@proton-mcp:8750",
            "0.0.0.0:8750",
            "192.168.1.256:8750",
            "[::]:8750",
        ] {
            assert_eq!(parse_published_host(host), None, "{host}");
        }
    }
}
