#!/usr/bin/env python3
"""Extract MCP names, positional arguments and options from proton-cli docs."""

import argparse
import json
import re
from pathlib import Path


COMMAND = re.compile(r"^\| \[`proton ([a-z0-9 -]+)`\]\(([^)]+)\) \| (.*) \|$", re.M)
HEADING = re.compile(r"^#{1,3} (.+)$", re.M)
SYNOPSIS = re.compile(r"^```\n(proton [^\n]+)\n```$", re.M)
FLAG = re.compile(r"^\| `(?:-[a-zA-Z0-9], )?--([a-z0-9-]+)(?: (\w+))?` \| (.*) \|$", re.M)
TYPES = {"bool", "int", "string", "stringArray", "stringSlice"}
POSITIONAL = re.compile(r"([A-Z][A-Z0-9_]*)(\.\.\.)?")
RESERVED_FIELDS = {
    "output_format", "dry_run", "stdin", "stdin_base64", "zone", "upload_limit", "download_limit",
}
RESERVED_TOOLS = {"proton_catalog", "proton_describe", "proton_run"}


def command_section(page, anchor):
    headings = list(HEADING.finditer(page))
    for index, heading in enumerate(headings):
        slug = heading[1].strip("`").replace(" ", "-")
        if slug == anchor or (not anchor and index == 0):
            end = headings[index + 1].start() if index + 1 < len(headings) else len(page)
            return page[heading.end():end]
    raise ValueError(f"missing section {anchor}")


def read_command(index, name, link, summary):
    file_name, _, anchor = link.partition("#")
    section = command_section((index.parent / file_name).read_text(), anchor)
    synopsis = SYNOPSIS.search(section)
    if not synopsis or not (synopsis[1] + " ").startswith(f"proton {name} "):
        raise ValueError(f"missing synopsis for {name}")

    flags = {}
    for row in section.splitlines():
        if not row.startswith(("| `--", "| `-")):
            continue
        match = FLAG.fullmatch(row)
        if not match:
            raise ValueError(f"unrecognized flag row for {name}: {row}")
        flag, kind, description = match.groups()
        kind = kind or "bool"
        if kind not in TYPES or flag in flags:
            raise ValueError(f"unrecognized or duplicate flag for {name}: {flag} {kind}")
        flags[flag] = {"type": kind, "description": description.replace(r"\|", "|")}

    positionals = []
    argument_tokens = synopsis[1][len(f"proton {name}"):].split()
    option_fields = {flag.replace("-", "_") for flag in flags}
    if RESERVED_FIELDS & option_fields:
        raise ValueError(f"reserved field in option table for {name}")
    fields = RESERVED_FIELDS | option_fields
    for position, token in enumerate(argument_tokens):
        optional = token.startswith("[") and token.endswith("]")
        match = POSITIONAL.fullmatch(token[1:-1] if optional else token)
        if not match:
            raise ValueError(f"unrecognized positional argument for {name}: {token}")
        placeholder, variadic = match.groups()
        argument = placeholder.lower() + ("s" if variadic else "")
        if argument in fields or ((optional or variadic) and position != len(argument_tokens) - 1):
            raise ValueError(f"ambiguous positional argument for {name}: {token}")
        fields.add(argument)
        positionals.append({
            "name": argument, "placeholder": placeholder,
            "required": not optional, "variadic": bool(variadic),
        })

    return {
        "name": name,
        "tool": "proton_" + name.replace("-", "_").replace(" ", "_"),
        "summary": summary.replace(r"\|", "|"),
        "usage": synopsis[1],
        "positionals": positionals,
        "options": flags,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("upstream", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    release = json.loads((args.upstream / "flake.release.json").read_text(encoding="utf-8"))
    version = release.get("version")
    if not isinstance(version, str) or not version:
        raise ValueError("upstream flake.release.json is missing a release version")
    index = args.upstream / "docs/about/commands.md"
    page = index.read_text()
    rows = COMMAND.findall(page)
    if not rows or len(rows) != page.count("| [`proton "):
        raise ValueError("upstream command table could not be parsed in full")
    if len({row[0] for row in rows}) != len(rows):
        raise ValueError("duplicate command in upstream index")
    entries = [read_command(index, *row) for row in sorted(rows)]
    tools = {entry["tool"] for entry in entries}
    if len(tools) != len(entries) or RESERVED_TOOLS & tools or any(len(tool) > 64 for tool in tools):
        raise ValueError("duplicate, reserved or overly long MCP tool name")
    encoded = [json.dumps(entry, ensure_ascii=False, separators=(",", ":")) for entry in entries]
    args.output.write_text(
        f'{{\n  "upstream_version": {json.dumps(version)},\n  "commands": [\n    '
        + ",\n    ".join(encoded) + "\n  ]\n}\n",
        encoding="utf-8",
    )


if __name__ == "__main__":
    main()
