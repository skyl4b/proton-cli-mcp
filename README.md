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

The endpoint is `http://127.0.0.1:8750/mcp`. You can pass a different loopback socket address after `--http`. The listener requires `Authorization: Bearer <token>` and validates `Host` and any `Origin` header against the configured loopback address. It returns JSON over Streamable HTTP and supports MCP `2026-07-28` discovery and legacy initialization through `2025-11-25`. HTTP calls run to completion or the server timeout if the client disconnects.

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

## Run in a container

On Linux, build the archive and load it with Podman or Docker. The image includes the server, Proton CLI, CA certificates, and timezone data. It runs as UID and GID `10001`.

```sh
nix --extra-experimental-features 'nix-command flakes' build 'path:.#container' --out-link result-container
podman load -i result-container
podman volume create proton-mcp-state
```

Sign in once using the same named volume you will mount on the server. The volume holds the Proton session and profile data. For a named Proton profile, pass `--profile=work` before `account login` and set `PROTON_MCP_PROFILE=work` on the server container.

```sh
podman run --rm -it -v proton-mcp-state:/var/lib/proton \
  --entrypoint /bin/proton proton-cli-mcp:0.1.0 account login
```

Export `PROTON_MCP_HTTP_TOKEN` as described above and start the server. The host tunnel client can use `http://127.0.0.1:8750/mcp` with this port mapping. Pass additional `-e` options for any command policy you want to configure.

```sh
podman run --rm --name proton-cli-mcp \
  -p 127.0.0.1:8750:8750 -v proton-mcp-state:/var/lib/proton \
  -e PROTON_MCP_HTTP_TOKEN --cap-drop=ALL --security-opt=no-new-privileges \
  proton-cli-mcp:0.1.0
```

For a different host port, update both the published port and `PROTON_MCP_HTTP_HOST`. For example, use `-p 127.0.0.1:9000:8750 -e PROTON_MCP_HTTP_HOST=127.0.0.1:9000`. Keep the host mapping on loopback. [Docker port publishing](https://docs.docker.com/engine/network/port-publishing/)

To use the image with a stdio MCP client, run it with `-i` and pass `--stdio` after the image name. Mount the same named volume and omit the TTY flag so stdout carries only protocol messages.

```sh
podman run --rm -i -v proton-mcp-state:/var/lib/proton proton-cli-mcp:0.1.0 --stdio
```

## Tools

Each enabled Proton CLI command has its own MCP tool. The catalog generator reads the pinned upstream documentation to produce tool names, descriptions, named positional arguments, and typed flags. `tools/list` advertises the tools available under the launch policy, while the lookup tools can show the full command catalog.

| Tool | Use |
| --- | --- |
| `proton_mail_messages_list` | List messages with typed filters such as `unread`, `folder`, and `limit`. |
| `proton_contacts_get` | Look up a contact using `ref`. |
| `proton_catalog` | Find commands and their tool names by namespace or keywords. Set `enabled_only` to `false` to see all 466 documented commands. Pass the returned `next_offset` as `offset` to fetch the next page. |
| `proton_describe` | Inspect a command's tool name, positional usage, flag types, and current access. |

Call `proton_mail_messages_list` with these arguments to list ten unread messages.

```json
{ "unread": true, "limit": 10 }
```

Use the field names from each tool's input schema. A positional `REF` becomes `ref`, a repeatable `REF...` becomes a `refs` array, and a flag such as `--include-inline` becomes `include_inline`. Repeatable string flags also take arrays. Set `output_format` to request plain text or YAML. By default, parsed JSON is returned in `structuredContent.data`, with a text copy for MCP clients. Binary stdout that cannot be decoded as UTF-8 is returned as base64.

If you registered an earlier build, refresh the tool list in your MCP client and migrate `proton_run` calls to the corresponding command tools. [Refresh tools in ChatGPT](https://developers.openai.com/plugins/deploy/connect-chatgpt#refresh-metadata)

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
| `PROTON_MCP_PROFILE` | Proton CLI profile. Defaults to `default`. Start with a letter or digit and use up to 64 letters, digits, dots, underscores, or hyphens. |
| `PROTON_MCP_DEFAULT_READS` | `1` enables the built-in read set. Set `0` to require opt-in for every command. |
| `PROTON_MCP_ALLOW` | Comma-separated canonical commands without the `proton` prefix. Grants the command's local options and stdin access. |
| `PROTON_MCP_APPROVE` | Comma-separated subset of `PROTON_MCP_ALLOW` whose calls receive upstream `--yes`. Proton CLI still enforces explicit denies. Leave unset to preserve interactive confirmation requirements. |
| `PROTON_MCP_TIMEOUT_SECONDS` | Per-call execution timeout, from 1 to 600 seconds. Defaults to 60. |
| `PROTON_MCP_BIN` | Optional absolute path to a trusted Proton CLI v5.10.1 executable. The Nix build sets a pinned default. |

An opted-in command that supports upstream previews can use `dry_run: true` with JSON or YAML output. Opted-in commands that read standard input take either `stdin` or `stdin_base64`. File-capable commands run with the launcher user's filesystem permissions. Enable them only for clients you trust. Tool results can include decrypted account data and become visible to the client and its model provider.

The server uses direct process arguments and strips the child environment down to OS paths, timezone and trust-store settings, and the operator's `PROTON_CONFIRM` policy. It reserves the account profile, endpoint, confirmation, and logging flags at the server boundary. Opted-in account commands such as `account logout --all` can affect other profiles by design. Upstream stderr stays out of MCP responses. [Proton CLI account commands](https://github.com/roman-16/proton-cli/blob/v5.10.1/docs/account/account.md)

The server runs one CLI call at a time and enforces a 256 KiB request limit and a 1 MiB CLI output limit. A server shutdown, CLI timeout, or stdio cancellation stops the active CLI and its process group on Unix. After an interrupted change, check Proton state before retrying. [Proton CLI output and exit codes](https://github.com/roman-16/proton-cli/blob/v5.10.1/docs/using/output.md)

## Develop

```sh
nix --extra-experimental-features 'nix-command flakes' develop path:.
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Run `nix --extra-experimental-features 'nix-command flakes' flake check path:.` to build and test the package and verify the generated catalog against the pinned upstream source. The flake targets x86-64 Linux, ARM64 Linux, and Apple Silicon macOS.

To regenerate the catalog from an upstream v5.10.1 checkout, run `python3 scripts/generate_catalog.py /path/to/proton-cli data/commands.json`. When upgrading the pin, review the default reads and terminal-only entries against the updated commands. The generated catalog includes [upstream MIT-licensed metadata](data/LICENSE.proton-cli).
