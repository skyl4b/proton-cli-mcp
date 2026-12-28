#!/usr/bin/env python3
"""Find a published Proton CLI packaging commit or prepare its dependency update."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys


UPSTREAM = "roman-16/proton-cli"
MANIFEST = "flake.release.json"
REVISION = re.compile(r"[0-9a-f]{40}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")
FLAKE = Path("flake.nix")
LOCK = Path("flake.lock")
CATALOG = Path("data/commands.json")


def github(path, *options):
    response = subprocess.check_output(
        ["gh", "api", f"repos/{UPSTREAM}/{path}", *options], text=True
    )
    return json.loads(response)


def version(value):
    if not isinstance(value, str) or not VERSION.fullmatch(value):
        raise ValueError("Expected a stable Proton CLI release version.")
    return tuple(int(part) for part in value.split("."))


def proton_input(lock):
    node = lock["nodes"][lock["root"]]["inputs"]["proton-cli"]
    return lock["nodes"][node]


def pinned_revision(lock):
    node = proton_input(lock)
    revision = node["locked"]["rev"]
    if revision != node["original"]["rev"] or not REVISION.fullmatch(revision):
        raise ValueError("The Proton CLI input must be locked to its explicit Git revision.")
    return revision


def discover():
    current = pinned_revision(json.loads(LOCK.read_text()))
    commits = github(f"commits?path={MANIFEST}&per_page=1")
    if not commits:
        raise ValueError("Upstream has no Proton CLI packaging commits.")
    candidate = commits[0]["sha"]
    if not REVISION.fullmatch(candidate):
        raise ValueError("Upstream returned an invalid packaging revision.")

    status = github(f"compare/{current}...{candidate}")["status"]
    if status in ("identical", "behind"):
        print("The Proton CLI pin already includes the latest packaging commit.", file=sys.stderr)
        return None
    if status != "ahead":
        raise ValueError("The upstream packaging commit has diverged from the current Proton CLI pin.")

    packaged = github(f"contents/{MANIFEST}?ref={candidate}", "-H", "Accept: application/vnd.github.raw+json")["version"]
    latest = github("releases/latest")["tag_name"]
    if latest != f"v{packaged}":
        print(f"Packaging version {packaged} does not match the latest published release {latest}.", file=sys.stderr)
        return None
    if version(packaged) < version(json.loads(CATALOG.read_text())["upstream_version"]):
        raise ValueError("The candidate would downgrade the packaged Proton CLI version.")
    return {"revision": candidate, "version": packaged}


def apply(revision):
    if not REVISION.fullmatch(revision):
        raise ValueError("Expected a full Git revision for the Proton CLI update.")
    before = json.loads(LOCK.read_text())
    current = pinned_revision(before)
    old_url = f'"github:{UPSTREAM}/{current}"'
    flake = FLAKE.read_text()
    if flake.count(old_url) != 1:
        raise ValueError("The current Proton CLI pin must appear exactly once in flake.nix.")
    FLAKE.write_text(flake.replace(old_url, f'"github:{UPSTREAM}/{revision}"'))

    subprocess.run(["nix", "flake", "update", "--flake", "path:.", "proton-cli"], check=True)
    after = json.loads(LOCK.read_text())
    if pinned_revision(after) != revision:
        raise ValueError("Nix locked a different Proton CLI revision than requested.")
    # An upstream flake must not change the repository's other inputs.
    before_input = proton_input(before)
    after_input = proton_input(after)
    after_input["locked"] = before_input["locked"]
    after_input["original"] = before_input["original"]
    if after != before:
        raise ValueError("The Proton CLI update changed the flake input graph. Review it manually.")

    archive = subprocess.check_output(
        ["nix", "flake", "archive", "--json", "--no-update-lock-file", "path:."], text=True
    )
    upstream = Path(json.loads(archive)["inputs"]["proton-cli"]["path"])
    subprocess.run(
        [sys.executable, "scripts/generate_catalog.py", upstream, CATALOG], check=True
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", metavar="REVISION", help="update the pin, lockfile and catalog")
    args = parser.parse_args()
    try:
        if args.apply:
            apply(args.apply)
        else:
            print(json.dumps(discover()))
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Proton CLI update failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
