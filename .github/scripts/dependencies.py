"""Default-branch controller. Treat PR files and CI artifacts strictly as data."""
import base64
import io
import json
import os
import re
import subprocess
import tomllib
import zipfile
from pathlib import Path
from urllib.parse import urlencode

BOT = "dependabot[bot]"
NOTICE = "THIRD_PARTY_NOTICES.txt"
TITLE = "Refresh third-party notices [dependabot skip]"
REVIEW = "dependencies: review"
CHECKS = {
    "checks / web", "checks / preview", "checks / backend", "checks / e2e",
    "build (amd64, ubuntu-22.04)", "build (arm64, ubuntu-22.04-arm)",
}
MAX_COMMITS = 20
LIMIT = 2 * 1024 * 1024
ROOT = Path(__file__).resolve().parents[2]
# The trusted checkout defines the workspace, never a path supplied by a PR.
CARGO_MANIFESTS = {"Cargo.toml"} | {
    p.relative_to(ROOT).as_posix() for p in ROOT.glob("crates/mt-*/Cargo.toml")
    if p.is_file() and not p.is_symlink()
}


class Review(Exception):
    """A known policy exception. Leave this PR open and continue with the rest."""


class Wait(Exception):
    """The head, base or its checks are moving."""


def require(condition, message):
    if not condition:
        raise Review(message)


def api(path, *, app=False, body=None, method="POST", raw=False):
    # Use fixed API paths with numeric IDs / verified commit hashes, never a URL
    # supplied by a PR. Never pass credentials or generated content as arguments.
    env = os.environ.copy()
    token = env.pop("APP_TOKEN")
    if app:
        env["GH_TOKEN"] = token
    endpoint = "graphql" if path == "graphql" else f"repos/{env['GITHUB_REPOSITORY']}/{path}".rstrip("/")
    args = ["gh", "api", endpoint]
    if body is not None:
        if not app or env.get("APPLY") != "true":
            raise RuntimeError("Writes disabled")
        args.extend(["-X", method, "--input", "-"])
    data = subprocess.check_output(args, env=env, input=None if body is None else json.dumps(body).encode())
    return data if raw else json.loads(data or "null")


def cargo_shape(data, workspace):
    """Compare parsed manifests while ignoring only dependency version values."""
    try:
        manifest = tomllib.loads(data.decode("utf-8"))
    except ValueError as exc:
        raise Review("unreadable Cargo manifest") from exc
    tables = manifest.get("workspace", {}) if workspace else manifest
    require(isinstance(tables, dict), "invalid Cargo workspace")
    for section in ("dependencies", "build-dependencies", "dev-dependencies"):
        deps = tables.get(section, {})
        require(isinstance(deps, dict), "invalid Cargo dependency table")
        for name, spec in deps.items():
            entry, key = (spec, "version") if isinstance(spec, dict) else (deps, name)
            value = entry.get(key)
            if isinstance(value, str) and re.fullmatch(r"[=~^]?\d+(?:\.\d+){0,2}", value):
                entry[key] = None
    return manifest


def check_manifest(path, parent, head):
    def read(sha):
        if sha == os.environ.get("GITHUB_SHA"):
            return (ROOT / path).read_bytes()
        doc = api(f"contents/{path}?ref={sha}")
        require(doc.get("encoding") == "base64" and doc["type"] == "file", "unexpected manifest")
        return base64.b64decode(doc["content"])

    workspace = path == "Cargo.toml"
    require(cargo_shape(read(parent), workspace) == cargo_shape(read(head), workspace),
            "Cargo changes beyond dependency versions")


def validate_commits(pr, commits, app_login):
    """Accept a signed dependency update and only our App's notices and main syncs."""
    require(1 <= len(commits) <= MAX_COMMITS and len(commits) == pr["commits"], "unexpected commit count")
    for commit in commits:
        require(commit["commit"]["verification"]["verified"]
                and (commit["committer"] or {}).get("login") == "web-flow", "unsigned commit")
    first = commits[0]
    require((first["author"] or {}).get("login") == BOT and len(first["parents"]) == 1,
            "unexpected dependency commit")
    paths = {item["filename"] for item in first["files"]}
    branch = pr["head"]["ref"]
    cargo = branch.startswith("dependabot/cargo/")
    allowed = (cargo and "Cargo.lock" in paths and paths - {"Cargo.lock"} <= CARGO_MANIFESTS) or (
        branch.startswith("dependabot/npm_and_yarn/web/") and "web/pnpm-lock.yaml" in paths
        and paths <= {"web/package.json", "web/pnpm-lock.yaml"})
    require(allowed and all(f["status"] == "modified" for f in first["files"]),
            "workflow or non-dependency changes")
    parent = first["parents"][0]["sha"]
    synced = False
    has_notice = False
    for previous, commit in zip(commits, commits[1:]):
        parents = commit["parents"]
        require((commit["author"] or {}).get("login") == app_login
                and len(parents) in (1, 2) and parents[0]["sha"] == previous["sha"],
                "unexpected follow-up commit")
        if len(parents) == 1:
            require(commit["commit"]["message"].strip() == TITLE
                    and [(f["filename"], f["status"]) for f in commit["files"]] == [(NOTICE, "modified")],
                    "unexpected notice commit")
            has_notice = True
        else:
            # update-branch merges main into the PR. Its commit file list can
            # include unrelated changes from main, so check the PR diff below.
            parent = parents[1]["sha"]
            base = os.environ["GITHUB_SHA"]
            if parent != base:
                comparison = api(f"compare/{parent}...{base}?per_page=1")
                require(comparison["status"] == "ahead", "sync parent outside main")
            synced = True
    head = pr["head"]["sha"]
    require(commits[-1]["sha"] == head, "unexpected head")
    if synced:
        files = api(f"pulls/{pr['number']}/files?per_page=100")
        expected = paths | ({NOTICE} if has_notice else set())
        require(len(files) == pr["changed_files"]
                and all(f["status"] == "modified" and f["filename"] in expected for f in files),
                "unexpected changes after sync")
    if cargo:
        for path in sorted(paths - {"Cargo.lock"}):
            check_manifest(path, parent, head if synced else first["sha"])
    return parent


def read_notice(data):
    """Ignore only version identifiers and ordering, never changed license terms."""
    require(0 < len(data) <= LIMIT and b"\0" not in data, "invalid notice size or content")
    try:
        text = data.decode("utf-8")
        intro, rest = text.split("\nPackage index\n-------------\n", 1)
        index, text = rest.split("\n\nLicense texts and attributions\n\n", 1)
        licenses = {}
        for row in index.splitlines():
            kind, package, expression = row.split(None, 2)
            name, version = package.rsplit("@", 1)
            require(kind in ("npm", "cargo") and re.fullmatch(r"[0-9][a-zA-Z0-9.+_-]*", version),
                    "invalid version in notices")
            licenses[f"{kind} {package}"] = (kind, name, expression)
        terms = set()
        covered = set()
        for section in re.split(r"^={76}\n(?=(?:npm|cargo) )", text.strip(), flags=re.M):
            if not section:
                continue
            labels, body = section.split("\n\n", 1)
            for line in labels.splitlines():
                package, details = line.split(" (", 1)
                kind, name, expression = licenses[package]
                require(details.startswith(expression + ") / ") and body.strip(), "invalid attribution")
                # Bundlers may drop entire transitive packages. Keep the primary
                # text and each retained package's license and attribution intact.
                parts = re.split(r"\n-{20,}\n\n(?=## )", body) if name == "vite" else [body]
                for part in parts:
                    if name == "vite":
                        part = re.sub(r"(?m)^Repository: https://github\.com/[\w.-]+/[\w.-]+$",
                                      "Repository: <GitHub>", part)
                    terms.add((kind, name, details, part.rstrip()))
                covered.add(package)
        require(covered and covered == set(licenses), "incomplete notices")
        return re.sub(r"— \d+ (Cargo packages|production npm packages)", r"— # \1", intro), terms
    except (ValueError, KeyError) as exc:
        raise Review("unrecognized notice format") from exc


def generated_notice(run_id):
    files = api(f"actions/runs/{run_id}/artifacts?name=dependency-notices")["artifacts"]
    require(len(files) == 1 and files[0]["name"] == "dependency-notices"
            and not files[0]["expired"] and files[0]["size_in_bytes"] <= LIMIT,
            "missing or expired notice artifact")
    data = api(f"actions/artifacts/{files[0]['id']}/zip", raw=True)
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        items = archive.infolist()
        require(len(items) == 1 and items[0].filename == NOTICE and items[0].file_size <= LIMIT,
                "unexpected archive contents")
        return archive.read(items[0])


def run_for(workflow, ref, sha, event, checks):
    query = urlencode(dict(event=event, branch=ref, head_sha=sha, per_page=1))
    runs = api(f"actions/workflows/{workflow}.yml/runs?{query}")["workflow_runs"]
    if not runs or runs[0]["status"] != "completed":
        raise Wait(f"waiting for {workflow}")
    run = runs[0]
    require(run["event"] == event and run["head_sha"] == sha and run["head_branch"] == ref
            and run["path"] == f".github/workflows/{workflow}.yml"
            and (run["head_repository"] or {}).get("full_name") == os.environ["GITHUB_REPOSITORY"],
            "unexpected workflow source")
    require(run["conclusion"] == "success", f"{workflow} did not pass")
    jobs = api(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100")["jobs"]
    successful = [job["name"] for job in jobs if job["conclusion"] == "success"]
    require(sorted(successful) == sorted(checks), "missing, skipped or duplicated checks")
    return run["id"]


def write_notice(pr, data):
    # GitHub signs this commit as the App. The marker allows Dependabot to
    # discard it on rebase, when the notices must be computed again.
    mutation = """
      mutation($input: CreateCommitOnBranchInput!) {
        createCommitOnBranch(input: $input) { commit { oid } }
      }"""
    params = {
        "branch": {"repositoryNameWithOwner": os.environ["GITHUB_REPOSITORY"],
                   "branchName": pr["head"]["ref"]},
        "expectedHeadOid": pr["head"]["sha"], "message": {"headline": TITLE},
        "fileChanges": {"additions": [{"path": NOTICE, "contents": base64.b64encode(data).decode()}]},
    }
    result = api("graphql", app=True, body={"query": mutation, "variables": {"input": params}})
    if not result["data"]["createCommitOnBranch"]["commit"]["oid"]:
        raise RuntimeError("Commit failed")


def current(pr, base):
    latest = api(f"pulls/{pr['number']}")
    if (latest["state"] != "open" or latest["draft"] or latest["base"]["ref"] != "main"
            or latest["head"]["sha"] != pr["head"]["sha"]
            or latest["head"]["ref"] != pr["head"]["ref"]
            or latest["base"]["sha"] != pr["base"]["sha"]
            or {x["name"] for x in latest["labels"]} != {x["name"] for x in pr["labels"]}):
        raise Wait("PR changed during validation")
    if api("branches/main")["commit"]["sha"] != base:
        raise Wait("main advanced during validation")
    return latest


def reconcile(pr, base, apply):
    n = pr["number"]
    head = pr["head"]["sha"]
    branch = pr["head"]["ref"]
    labels = {label["name"] for label in pr["labels"]}
    if pr["draft"] or labels.intersection({"hold", "do not merge", "wontfix"}):
        raise Wait("on hold")
    require(1 <= pr["commits"] <= MAX_COMMITS, "unexpected commit count")
    commits = [api(f"commits/{head}")]
    while len(commits) < pr["commits"]:
        parents = commits[-1]["parents"]
        require(parents, "missing dependency commit")
        commits.append(api("commits/" + parents[0]["sha"]))
    commits.reverse()
    login = os.environ["APP_SLUG"] + "[bot]"
    parent = validate_commits(pr, commits, login)
    if pr["mergeable"] is False:
        raise Review("merge conflict")
    if parent != base:
        if REVIEW in labels:
            # A failed compatibility check needs a fix, not another sync on
            # every unrelated push. A green rerun can re-enter the queue.
            run_for("release", branch, head, "pull_request", CHECKS)
        # App comments cannot issue Dependabot commands. GitHub checks the
        # expected head atomically and the App's sync triggers fresh PR checks.
        if apply:
            latest = current(pr, base)
            if latest["mergeable"] is not True:
                raise Wait("waiting for mergeability")
            api(f"pulls/{n}/update-branch", app=True, method="PUT", body={"expected_head_sha": head})
        raise Wait("waiting for GitHub to synchronize with main")
    run_id = run_for("dependency-notices", branch, head, "pull_request", {"generate"})
    data = generated_notice(run_id)
    previous = api(f"contents/{NOTICE}?ref={base}")
    original = base64.b64decode(previous["content"])
    intro, terms = read_notice(data)
    before, approved = read_notice(original)
    require(intro == before and terms <= approved, "new package, license or attribution")
    committed = original
    if len(commits) > 1:
        committed = base64.b64decode(api(f"contents/{NOTICE}?ref={head}")["content"])
        if len(commits[-1]["parents"]) == 1:
            require(committed == data, "notice drift after regeneration")
    if committed != data:
        if apply:
            current(pr, base)
            write_notice(pr, data)
        raise Wait("refresh notices and rerun all checks")

    run_for("release", branch, head, "pull_request", CHECKS)
    reviews = api(f"pulls/{n}/reviews?per_page=100")
    require(len(reviews) < 100 and not any(r["state"] == "CHANGES_REQUESTED" for r in reviews),
            "review requested changes")
    latest = current(pr, base)
    if latest["mergeable"] is not True or latest["mergeable_state"] != "clean":
        raise Wait("merge blocked by GitHub")
    if apply:
        # Atomic head check + strict GitHub rules for the base. Do not leave
        # an auto-merge authorization on an unreviewed future revision.
        result = api(f"pulls/{n}/merge", method="PUT", app=True,
                     body={"sha": head, "merge_method": "merge"})
        if not result["merged"]:
            raise RuntimeError("Merge refused")
        if REVIEW in labels:
            api(f"issues/{n}/labels/dependencies%3A%20review", app=True, method="DELETE", body={})
    return "merge"


def eligible(pr, repo):
    return (pr["state"] == "open" and pr["user"]["login"] == BOT
            and pr["base"]["ref"] == "main" and pr["head"]["ref"].startswith("dependabot/")
            and (pr["head"]["repo"] or {}).get("full_name") == repo)


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    apply = os.environ.get("APPLY") == "true"
    if os.environ["GITHUB_REF"] != "refs/heads/main" or not api("", app=True)["allow_auto_merge"]:
        raise RuntimeError("Requires main and enabled repository auto-merge")
    base = api("branches/main")["commit"]["sha"]
    if base != os.environ["GITHUB_SHA"]:
        print("Superseded main revision")
        return
    prs = [p for p in api("pulls?state=open&base=main&per_page=100") if eligible(p, repo)]
    print(f"Apply: {apply}. Dependabot PRs: {len(prs)}")
    if not prs:
        return
    try:
        run_for("release", "main", base, "push", CHECKS)
    except Wait:
        print("Waiting for the main build")
        return
    prs.sort(key=lambda p: "security" not in p["head"]["ref"])
    for item in prs:
        number = item["number"]
        pr = api(f"pulls/{number}")
        # base.sha can still point at the original snapshot on a behind PR.
        # reconcile compares the signed parent to the live main branch instead.
        if not eligible(pr, repo):
            continue
        try:
            outcome = reconcile(pr, base, apply)
            print(f"#{number}: {outcome}")
            if apply:
                break  # The next main build will resume the queue.
        except Wait as reason:
            print(f"#{number}: {reason}")
        except Review as reason:
            print(f"#{number}: manual review: {reason}")
            if apply and REVIEW not in {label["name"] for label in pr["labels"]}:
                api(f"issues/{number}/labels", app=True, body={"labels": [REVIEW]})


if __name__ == "__main__":
    main()
