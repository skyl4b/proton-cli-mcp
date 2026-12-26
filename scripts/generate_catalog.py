#!/usr/bin/env python3
"""Extract canonical commands and local options from a proton-cli checkout."""

import argparse
import json
import re
from pathlib import Path


COMMAND = re.compile(r"^\| \[`proton ([a-z0-9 -]+)`\]\(([^)]+)\) \| (.*) \|$", re.M)
HEADING = re.compile(r"^#{1,3} (.+)$", re.M)
SYNOPSIS = re.compile(r"^```\n(proton [^\n]+)\n```$", re.M)
FLAG = re.compile(r"^\| `(?:-[a-zA-Z0-9], )?--([a-z0-9-]+)(?: (\w+))?` \| (.*) \|$", re.M)
TYPES = {"bool", "int", "string", "stringArray", "stringSlice"}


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

    return {
        "name": name,
        "summary": summary.replace(r"\|", "|"),
        "usage": synopsis[1],
        "options": flags,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("upstream", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    index = args.upstream / "docs/about/commands.md"
    page = index.read_text()
    rows = COMMAND.findall(page)
    if not rows or len(rows) != page.count("| [`proton "):
        raise ValueError("upstream command table could not be parsed in full")
    if len({row[0] for row in rows}) != len(rows):
        raise ValueError("duplicate command in upstream index")
    entries = [read_command(index, *row) for row in sorted(rows)]
    encoded = [json.dumps(entry, ensure_ascii=False, separators=(",", ":")) for entry in entries]
    args.output.write_text("[\n  " + ",\n  ".join(encoded) + "\n]\n")


if __name__ == "__main__":
    main()
