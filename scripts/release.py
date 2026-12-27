"""Preview or publish a source release from the current Git checkout."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib


def run(*command, capture=True):
    result = subprocess.run(
        command, text=True, check=True, stdout=subprocess.PIPE if capture else None
    )
    return result.stdout.strip() if capture else None


def github_repo(url):
    match = re.fullmatch(
        r"(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)"
        r"([a-zA-Z0-9-]+/[a-zA-Z0-9_.-]+)",
        url,
    )
    if not match:
        raise ValueError("origin must point to a github.com repository over HTTPS or SSH.")
    return match[1].removesuffix(".git")


def check_checkout(commit):
    if run("git", "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("Commit or remove working tree changes before publishing.")
    if run("git", "rev-parse", "HEAD") != commit:
        raise ValueError("HEAD changed during release preparation. Run the command again.")


def publish(repo, commit, tag, local_tag_commit, notes):
    check_checkout(commit)
    push_urls = run("git", "remote", "get-url", "--push", "--all", "origin").splitlines()
    if len(push_urls) != 1 or github_repo(push_urls[0]).lower() != repo.lower():
        raise ValueError("The origin fetch and push URLs must point to the same GitHub repository.")

    branch = run("git", "branch", "--show-current")
    github_target = f"github.com/{repo}"
    default_branch = run(
        "gh", "repo", "view", github_target, "--json", "defaultBranchRef", "--jq", ".defaultBranchRef.name"
    )
    if not branch or branch != default_branch:
        raise ValueError(f"Check out the default branch ({default_branch}) before publishing.")

    branch_ref = f"refs/heads/{branch}"
    tag_ref = f"refs/tags/{tag}"
    peeled_ref = tag_ref + "^{}"
    git = ("git", "-c", "credential.https://github.com.helper=!gh auth git-credential")
    refs = run(*git, "ls-remote", "origin", branch_ref, tag_ref, peeled_ref)
    remote = {ref: oid for oid, ref in (line.split("\t") for line in refs.splitlines())}
    if remote.get(branch_ref) != commit:
        raise ValueError(f"HEAD must match origin/{branch}. Push or update the branch first.")

    remote_tag_commit = remote.get(peeled_ref, remote.get(tag_ref))
    if local_tag_commit not in (None, commit) or remote_tag_commit not in (None, commit):
        raise ValueError(f"{tag} already points to a different commit. Choose a new version.")

    releases = run(
        "gh", "api", "--paginate", f"repos/{repo}/releases", "--hostname", "github.com",
        "--jq", ".[].tag_name",
    )
    if tag in releases.splitlines():
        raise ValueError(f"A GitHub release for {tag} already exists. Choose a new version.")

    run("nix", "flake", "check", ".", capture=False)
    check_checkout(commit)

    title = f"Proton CLI MCP {tag}"
    if remote_tag_commit is None:
        if local_tag_commit is None:
            run("git", "tag", "-a", tag, commit, "-m", title, capture=False)
        tag_oid = run("git", "rev-parse", tag_ref)
        if run("git", "rev-parse", f"{tag_oid}^{{commit}}") != commit:
            raise ValueError(f"Local tag {tag} changed during release preparation.")
        run(*git, "push", "--no-follow-tags", "origin", f"{tag_oid}:{tag_ref}", capture=False)

    note_args = ("--notes-file", str(notes)) if notes else ("--generate-notes",)
    run(
        "gh", "release", "create", tag, "--repo", github_target, "--verify-tag", "--title", title,
        *note_args, capture=False,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publish", action="store_true", help="run checks, push the tag, and publish on GitHub")
    parser.add_argument("--notes-file", type=Path, help="use Markdown notes from this file")
    args = parser.parse_args()
    notes = args.notes_file.resolve() if args.notes_file else None
    if notes and not notes.is_file():
        parser.error(f"notes file does not exist: {notes}")

    try:
        os.chdir(run("git", "rev-parse", "--show-toplevel"))
        with open("Cargo.toml", "rb") as manifest:
            version = tomllib.load(manifest)["package"]["version"]
        if not re.fullmatch(r"(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}", version):
            raise ValueError("Use a release version in MAJOR.MINOR.PATCH format in Cargo.toml.")

        tag = f"v{version}"
        commit = run("git", "rev-parse", "HEAD")
        repo = github_repo(run("git", "remote", "get-url", "origin"))
        local_tag = run("git", "tag", "--list", tag)
        local_tag_commit = (
            run("git", "rev-parse", f"refs/tags/{tag}^{{commit}}") if local_tag else None
        )

        print(f"{repo} {tag} at {commit}", flush=True)
        if local_tag_commit:
            print(f"Local tag {tag} points to {local_tag_commit}", flush=True)
        print(f"Release notes: {notes if notes else 'generated by GitHub'}", flush=True)

        if args.publish:
            publish(repo, commit, tag, local_tag_commit, notes)
        else:
            print("Pass --publish to run the release checks and publish to GitHub.")
        return 0
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Release failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
