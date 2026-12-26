# proton-cli-mcp

A local Rust MCP server for [Proton CLI](https://github.com/roman-16/proton-cli) v5.10.1. It wraps Proton Mail, Drive, Calendar, Pass, Meet, Contacts, account management, and the local index over stdio or Streamable HTTP. The Nix package includes the pinned Proton CLI executable and uses its existing local session.

## Build and sign in

Run these commands from this directory with Nix installed.

```sh
nix --extra-experimental-features 'nix-command flakes' build path:.
nix --extra-experimental-features 'nix-command flakes' run 'path:.#proton' -- account login
```

Sign in at the Proton CLI prompt. For a named profile, pass `--profile=work` before `account login` and set `PROTON_MCP_PROFILE` to `work` in the MCP client. Use the same OS user and XDG directories for login and the server.

Add the built binary as a stdio server in your MCP client. In a client that uses `mcpServers` JSON, replace the path with the absolute path to this checkout.

```json
{
  "mcpServers": {
    "proton": {
      "command": "/absolute/path/to/proton-cli-mcp/result/bin/proton-cli-mcp",
      "env": { "PROTON_MCP_PROFILE": "default" }
    }
  }
}
```

## Connect privately to ChatGPT over HTTP

Start the HTTP listener from the same account that signed into Proton CLI. Generate a random token with `openssl rand -hex 32` and put it in `PROTON_MCP_HTTP_TOKEN` in your local environment. Use the same token in the tunnel process. The example grants access to mail message listings and the CLI version.

```sh
PROTON_MCP_DEFAULT_READS=0 PROTON_MCP_ALLOW='mail messages list, version' \
  ./result/bin/proton-cli-mcp --http
```

The endpoint is `http://127.0.0.1:8750/mcp`. You can pass a different loopback socket address after `--http`. The listener requires `Authorization: Bearer <token>` and validates `Host` and any `Origin` header against its local address. It returns JSON over Streamable HTTP and supports MCP `2026-07-28` discovery and legacy initialization through `2025-11-25`. HTTP calls run to completion or the server timeout if the client disconnects.

When you want to connect ChatGPT, create a [Secure MCP Tunnel](https://platform.openai.com/settings/organization/tunnels), associate it with your intended ChatGPT workspace, and install `tunnel-client`. Run these commands on the same machine as the MCP server, with the tunnel ID in `CONTROL_PLANE_TUNNEL_ID` and its restricted runtime key in `CONTROL_PLANE_API_KEY`. [Secure MCP Tunnel guide](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)

```sh
export MCP_SERVER_URL='http://127.0.0.1:8750/mcp'
export PROTON_MCP_TUNNEL_AUTH="Bearer ${PROTON_MCP_HTTP_TOKEN:?set the server token}"
export MCP_EXTRA_HEADERS='Authorization: env:PROTON_MCP_TUNNEL_AUTH'
export MCP_OAUTH_DISCOVERY=disabled
tunnel-client doctor --explain
tunnel-client run
```

In [ChatGPT Plugins](https://chatgpt.com/plugins), choose **Add custom MCP server**, select **Tunnel**, then choose the tunnel or enter its ID. Select the option for no additional ChatGPT authentication. The tunnel client supplies the bearer token on its local connection to Proton MCP. Keep the tunnel limited to people who are authorized to use the configured Proton profile. [OpenAI plugin connection guide](https://developers.openai.com/plugins/deploy/connect-chatgpt)

## Tools

| Tool | Use |
| --- | --- |
| `proton_catalog` | Find commands by namespace or keywords. Set `enabled_only` to `false` to see all 466 documented commands. Pass the returned `next_offset` as `offset` to fetch the next page. |
| `proton_describe` | Inspect a command's positional usage, option types, and current access. |
| `proton_run` | Execute an enabled command on the configured profile. |

These `proton_run` arguments list ten unread messages.

```json
{
  "command": "mail messages list",
  "options": { "unread": true, "limit": 10 }
}
```

Use `positionals` for inputs in the order shown in the command synopsis. Use long option names without `--`, with JSON values matching the types from `proton_describe`. Both upstream repeatable string types take arrays. JSON is the default output format. Parsed JSON is returned in `structuredContent.data`, with a text copy for MCP clients. Plain text and YAML are also available through `format`. Binary stdout that cannot be decoded as UTF-8 is returned as base64.

## Access and session behavior

A reviewed set of commands is enabled by default for listing mail, calendars, contacts, Drive items, and Meet rooms and meetings, among other reads. Proton Pass, file transfers, and writes require exact-command operator opt-in. Reading a full message or conversation also requires opt-in because Proton CLI can record calendar invitation replies while opening mail. Interactive sign-in, raw API requests, continuous watchers, and CLI maintenance run in the terminal. [Upstream command reference](https://github.com/roman-16/proton-cli/blob/v5.10.1/docs/about/commands.md)

These launch variables expose calendar event reads and creation.

```json
{
  "PROTON_MCP_DEFAULT_READS": "0",
  "PROTON_MCP_ALLOW": "calendar events list, calendar events get, calendar events create"
}
```

| Launch variable | Behavior |
| --- | --- |
| `PROTON_MCP_PROFILE` | Proton CLI profile. Defaults to `default`. |
| `PROTON_MCP_DEFAULT_READS` | `1` enables the built-in read set. Set `0` to require opt-in for every command. |
| `PROTON_MCP_ALLOW` | Comma-separated canonical commands without the `proton` prefix. Grants the command's local options and stdin access. |
| `PROTON_MCP_APPROVE` | Comma-separated subset of `PROTON_MCP_ALLOW` whose calls receive upstream `--yes`. Proton CLI still enforces explicit denies. Leave unset to preserve interactive confirmation requirements. |
| `PROTON_MCP_TIMEOUT_SECONDS` | Per-call execution timeout, from 1 to 600 seconds. Defaults to 60. |
| `PROTON_MCP_BIN` | Optional absolute path to a trusted Proton CLI v5.10.1 executable. The Nix build sets a pinned default. |

An opted-in command that supports upstream previews can use `dry_run: true` with JSON or YAML output. Opted-in commands that read standard input take either `stdin` or `stdin_base64`. File-capable commands run with the launcher user's filesystem permissions. Enable them only for clients you trust. Tool results can include decrypted account data and become visible to the client and its model provider.

The server uses direct process arguments and strips the child environment down to OS paths, timezone and trust-store settings, and the operator's `PROTON_CONFIRM` policy. It reserves the account profile, endpoint, confirmation, and logging flags at the server boundary. Upstream stderr stays out of MCP responses. The server runs one CLI call at a time with cancellation, a 256 KiB request limit, and a 1 MiB CLI output limit. After a timeout or cancellation during a change, check Proton state before retrying. [Proton CLI output and exit codes](https://github.com/roman-16/proton-cli/blob/v5.10.1/docs/using/output.md)

## Develop

```sh
nix --extra-experimental-features 'nix-command flakes' develop path:.
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Run `nix --extra-experimental-features 'nix-command flakes' flake check path:.` to build and test through the Nix package. The flake targets x86-64 Linux, ARM64 Linux, and Apple Silicon macOS.

To regenerate the catalog from an upstream v5.10.1 checkout, run `python3 scripts/generate_catalog.py /path/to/proton-cli data/commands.json`. When upgrading the pin, review the default reads and terminal-only entries against the updated commands. The generated catalog includes [upstream MIT-licensed metadata](data/LICENSE.proton-cli).
