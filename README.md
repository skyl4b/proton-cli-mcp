# Proton CLI MCP

A local Rust MCP server for [Proton CLI](https://github.com/roman-16/proton-cli). It wraps Proton Mail, Drive, Calendar, Pass, Meet, Contacts, account management, and the local index over stdio or Streamable HTTP.

## Sign in and run

The build system is based on [Nix](https://github.com/nixos/nix). Enable the `nix-command` and `flakes` experimental features, then run the sign-in command from this checkout.

```sh
nix run 'path:.#proton' -- account login
```

Sign in at the Proton CLI prompt. For a named profile, pass `--profile=work` before `account login` and set `PROTON_MCP_PROFILE` to `work` in the MCP client. Use the same OS user and XDG directories for login and the server.

Add a stdio server that launches through `nix run`. In a client that uses `mcpServers` JSON, replace the path in `args` with the absolute path to this checkout, retaining the `path:` prefix.

```json
{
  "mcpServers": {
    "proton": {
      "command": "nix",
      "args": ["run", "path:/absolute/path/to/proton-cli-mcp", "--", "--stdio"],
      "env": { "PROTON_MCP_PROFILE": "default" }
    }
  }
}
```

## Run over HTTP

Start the HTTP listener from the same account that signed into Proton CLI. Set `PROTON_MCP_HTTP_TOKEN` to a random value and configure your MCP client to use it. The example grants access to mail message listings and the CLI version.

```sh
export PROTON_MCP_HTTP_TOKEN="$(openssl rand -hex 32)"
PROTON_MCP_DEFAULT_READS=0 PROTON_MCP_ALLOW='mail messages list, version' \
  nix run path:. -- --http
```

The default endpoint is `http://127.0.0.1:8750/mcp`. You can pass a different IP address and port after `--http`. For a non-loopback listener, set `PROTON_MCP_HTTP_HOST` to the DNS name or loopback IP address and port that clients use. The listener requires `Authorization: Bearer <token>`, an exact `Host` match, and an exact `http://<host>:<port>` match for any supplied `Origin`.

The listener returns JSON over Streamable HTTP and supports MCP `2026-07-28` discovery and legacy initialization through `2025-11-25`. HTTP calls run to completion or the server timeout if the client disconnects.

## Run in a container

Pull the public image from GitHub Container Registry with Podman or Docker. It supports Linux on x86-64 and ARM64, includes the server, Proton CLI, CA certificates, and timezone data, and runs as UID and GID `10001`. [Published image tags](https://github.com/skyl4b/proton-cli-mcp/pkgs/container/proton-cli-mcp)

```sh
IMAGE=ghcr.io/skyl4b/proton-cli-mcp:0.1.2
podman pull "$IMAGE"
podman volume create proton-mcp-state
```

Sign in once using the same named volume you will mount on the server. The volume holds the Proton session and profile data. For a named Proton profile, pass `--profile=work` before `account login` and set `PROTON_MCP_PROFILE=work` on the server container.

```sh
podman run --rm -it -v proton-mcp-state:/var/lib/proton \
  --entrypoint /bin/proton "$IMAGE" account login
```

Export `PROTON_MCP_HTTP_TOKEN` as described above and start the server. This port mapping makes the endpoint available on the host at `http://127.0.0.1:8750/mcp`. Pass additional `-e` options for any command policy you want to configure.

```sh
podman run --rm --name proton-cli-mcp \
  -p 127.0.0.1:8750:8750 -v proton-mcp-state:/var/lib/proton \
  -e PROTON_MCP_HTTP_TOKEN --cap-drop=ALL --security-opt=no-new-privileges \
  "$IMAGE"
```

For a different host port, update both the published port and `PROTON_MCP_HTTP_HOST`. For example, use `-p 127.0.0.1:9000:8750 -e PROTON_MCP_HTTP_HOST=127.0.0.1:9000`. Keep the host mapping on loopback. [Docker port publishing](https://docs.docker.com/engine/network/port-publishing/)

For clients on a shared container network, set `PROTON_MCP_HTTP_HOST` to the container's DNS name and port. For example, use `-e PROTON_MCP_HTTP_HOST=proton-mcp:8750` and configure the client to connect to `http://proton-mcp:8750/mcp` with the bearer token.

To use the image with a stdio MCP client, run it with `-i` and pass `--stdio` after the image name. Mount the same named volume and omit the TTY flag so stdout carries only protocol messages.

```sh
podman run --rm -i -v proton-mcp-state:/var/lib/proton "$IMAGE" --stdio
```

### Build the image locally with Nix

On Linux, build the archive from this checkout and load it directly from the Nix store.

```sh
archive="$(nix build 'path:.#container' --no-link --print-out-paths)"
podman load -i "$archive"
```

Set `IMAGE` to the reference shown by `podman load`, then use the volume, sign-in, and run commands above.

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

If you registered an earlier build, refresh the tool list in your MCP client and migrate `proton_run` calls to the corresponding command tools.

## Access and session behavior

A reviewed set of commands is enabled by default for listing mail, calendars, contacts, Drive items, and Meet rooms and meetings, among other reads. Proton Pass, file transfers, and writes require exact-command operator opt-in. Reading a full message or conversation also requires opt-in because Proton CLI can record calendar invitation replies while opening mail. Interactive sign-in, raw API requests, continuous watchers, and CLI maintenance run in the terminal. [Upstream command reference](https://github.com/roman-16/proton-cli/blob/main/docs/about/commands.md)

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
| `PROTON_MCP_APPROVE` | Comma-separated subset of `PROTON_MCP_ALLOW` whose calls receive standing approval through upstream `--yes`. Proton CLI still enforces explicit denies. |
| `PROTON_MCP_CONFIRM` | Comma-separated subset of `PROTON_MCP_ALLOW` whose calls require per-call confirmation. Leave these commands out of `PROTON_MCP_APPROVE`. |
| `PROTON_MCP_TIMEOUT_SECONDS` | Per-call execution timeout, from 1 to 600 seconds. Defaults to 60. |
| `PROTON_MCP_BIN` | Optional absolute path to a trusted Proton CLI executable that matches the release pinned by the flake. |

An opted-in command that supports upstream previews can use `dry_run: true` with JSON or YAML output. Opted-in commands that read standard input take either `stdin` or `stdin_base64`. File-capable commands run with the launcher user's filesystem permissions. Enable them only for clients you trust. Tool results can include decrypted account data and become visible to the client and its model provider.

The server uses direct process arguments and strips the child environment down to OS paths, timezone and trust-store settings, and the operator's `PROTON_CONFIRM` policy. It reserves the account profile, endpoint, confirmation, and logging flags at the server boundary. Opted-in account commands such as `account logout --all` can affect other profiles by design. Upstream stderr stays out of MCP responses. [Proton CLI account commands](https://github.com/roman-16/proton-cli/blob/main/docs/account/account.md)

The server runs one CLI call at a time and enforces a 256 KiB request limit and a 1 MiB CLI output limit. A server shutdown, CLI timeout, or stdio cancellation stops the active CLI and its process group on Unix. After an interrupted change, check Proton state before retrying. [Proton CLI output and exit codes](https://github.com/roman-16/proton-cli/blob/main/docs/using/output.md)

### Approve a specific call

To ask before deleting events, include `calendar events delete` in both `PROTON_MCP_ALLOW` and `PROTON_MCP_CONFIRM`. Use Streamable HTTP with an MCP `2026-07-28` client that supports form elicitation, such as FastMCP 4 with a handler that presents the prompt to the user. The prompt shows the Proton profile and exact arguments, including the event references and any recurring-event options. [FastMCP protocol negotiation](https://gofastmcp.com/docs/clients/client#protocol-negotiation)

Approval expires after two minutes and can be used once for the same tool and arguments. The server adds `--yes` only after acceptance, and Proton CLI still enforces its explicit denies. Dry runs still use `--dry-run` without approval or `--yes`. Guarded changes fail for stdio, older HTTP clients, and clients without form elicitation. The server trusts the authenticated client to obtain the user's decision. Event-level rules belong in the client or proxy. [MCP form elicitation](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)

## Develop

```sh
nix develop path:.
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Run `nix flake check path:.` to build and test the package, regenerate the catalog against the pinned upstream source, and verify its version against the packaged Proton CLI. The flake targets x86-64 Linux, ARM64 Linux, and Apple Silicon macOS. The server version and container image tag come from `Cargo.toml`.

### Dependency updates

Dependabot opens weekly pull requests for Cargo dependencies, GitHub Actions, and the `nixpkgs` revision in `flake.lock`. Pull request checks run `nix flake check` and build the container.

The [Proton CLI update workflow](.github/workflows/update-proton-cli.yml) opens a PR when a newer packaging commit matches the latest published release. It updates the pin and lockfile, regenerates the catalog from that revision, and runs the Nix checks and container build. You can also run it from the Actions tab. Review the default reads and terminal-only entries against the updated commands before merging.

To activate PR creation, enable **Allow GitHub Actions to create and approve pull requests** in **Settings → Actions → General**. The updater opens review PRs with the repository token. GitHub may ask a maintainer to approve the separate pull request checks before they run. [GitHub Actions settings](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/managing-github-actions-settings-for-a-repository#preventing-github-actions-from-creating-or-approving-pull-requests)

## Release

Update the package version in `Cargo.toml` and `Cargo.lock`, then commit and push the changes to the default branch on `origin`. Run this from the checkout to preview the version, tag, and commit locally.

```sh
nix run .#release
```

Sign in to the GitHub CLI with `gh auth login` before publishing. Publication requires a clean checkout at the current tip of the remote default branch. The command runs `nix flake check`, creates and pushes an annotated tag if needed, and publishes a GitHub source release with generated notes. Pass `--notes-file /path/to/notes.md` after `--publish` to supply your own notes.

```sh
nix run .#release -- --publish
```

Publishing the GitHub release triggers the workflow that builds and pushes the versioned GHCR image for both Linux architectures. [Container publishing workflow](.github/workflows/publish-container.yml)

If the tag was pushed but GitHub release creation failed, rerun the same command from the release commit to finish publishing.

## License

This project uses the [MIT License](LICENSE). The generated catalog carries the [upstream MIT notice](data/LICENSE.proton-cli).
