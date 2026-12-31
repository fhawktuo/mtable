"""Read-only checks and release notes for the GitHub tag workflow (Python 3.11+)."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
STABLE = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")


def version(tag):
    match = STABLE.fullmatch(tag)
    if not match:
        raise ValueError("Expected a stable vX.Y.Z tag")
    return tuple(map(int, match.groups()))


def api(path, *flags):
    return json.loads(subprocess.check_output(["gh", "api", path, *flags]))


def check(repo, tag, sha, workspace_version):
    candidate = version(tag)
    if tag != "v" + workspace_version:
        raise ValueError("Tag does not match the Cargo workspace version")
    prefix = f"repos/{repo}"
    comparison = api(f"{prefix}/compare/{sha}...main?per_page=1")
    if comparison["status"] not in ("identical", "ahead"):
        raise ValueError("Tagged commit is not on main")

    runs = api(f"{prefix}/actions/workflows/release.yml/runs"
               f"?branch=main&head_sha={sha}&exclude_pull_requests=true&per_page=100")
    # Only the latest matching main build counts. A PR or a fork may have the same SHA.
    last = next((run for run in runs["workflow_runs"]
                 if run["event"] in ("push", "workflow_dispatch")
                 and run["head_branch"] == "main" and run["head_sha"] == sha
                 and (run["head_repository"] or {}).get("full_name") == repo), None)
    if not last or last["conclusion"] != "success":
        raise ValueError("Complete a successful Build and release run on main for this commit first")

    pages = api(f"{prefix}/releases?per_page=100", "--paginate", "--slurp")
    for page in pages:
        for release in page:
            other = release["tag_name"]
            if tag == other:
                raise ValueError(f"Release or draft already exists for {tag}")
            if release["draft"] or release["prerelease"] or not STABLE.fullmatch(other):
                continue
            if candidate <= version(other):
                raise ValueError(f"{tag} must be newer than published release {other}")


def notes(repo, tag, digest):
    version(tag)
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError("Expected a multi-platform image digest")
    template = (ROOT / ".github/release-notes.md").read_text(encoding="utf-8")
    return template.format(repo=repo, tag=tag, image=f"ghcr.io/{repo.lower()}", digest=digest)


if __name__ == "__main__":
    repo = os.environ["GITHUB_REPOSITORY"]
    tag = os.environ["GITHUB_REF_NAME"]
    if sys.argv[1:] == ["check"]:
        with (ROOT / "Cargo.toml").open("rb") as source:
            package = tomllib.load(source)["workspace"]["package"]
        check(repo, tag, os.environ["GITHUB_SHA"], package["version"])
        print(f"Eligible for release: {tag}")
    elif len(sys.argv) == 3 and sys.argv[1] == "notes":
        print(notes(repo, tag, sys.argv[2]))
    else:
        raise SystemExit("Usage: release.py check | notes DIGEST")
