"""Build native Linux CycloneDX inventories from the same inputs as the release."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tomllib
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
TARGETS = {"amd64": "x86_64-unknown-linux-gnu", "arm64": "aarch64-unknown-linux-gnu"}


def component(kind, name, version, *, arch=None):
    if not name or not version:
        raise ValueError("Empty SBOM package name or version")
    path = quote(name, safe="/")
    if kind == "deb":
        path = "debian/" + path
    purl = f"pkg:{kind}/{path}@{quote(version, safe='.+-')}"
    if arch:
        purl += "?arch=" + quote(arch)
    return {"type": "library", "name": name, "version": version, "purl": purl}


def components(tree, lock, npm, debian):
    # The lock also contains unused optional dependencies. Filter it by the native build.
    registry = {(p["name"], p["version"]): p for p in lock if "source" in p}
    local = {(p["name"], p["version"]) for p in lock if "source" not in p}
    rust = []
    for name, version in sorted({tuple(line.split()[:2]) for line in tree.splitlines()}):
        key = name, version.removeprefix("v")
        if key in local:
            continue
        item = component("cargo", *key)
        item["hashes"] = [{"alg": "SHA-256", "content": registry[key]["checksum"]}]
        rust.append(item)
    web = [component("npm", p["name"], p["version"]) for p in npm]
    system = []
    for line in debian.splitlines():
        name, version, arch = line.split("\t")
        system.append(component("deb", name, version, arch=arch))
    if not rust or not web or not system:
        raise ValueError("Missing Cargo, web or Debian packages")
    return rust + web, system


def document(name, version, sha, arch, packages, checksum):
    return {
        "bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
        "metadata": {"component": {
            "type": "application" if name == "mtable" else "container",
            "name": name, "version": version,
            "properties": [
                {"name": "mtable:revision", "value": sha},
                {"name": "mtable:platform", "value": f"linux/{arch}"},
                {"name": "mtable:executable:sha256", "value": checksum},
            ],
        }},
        "components": sorted(packages, key=lambda p: p["purl"]),
    }


def main(arch, sha):
    target = TARGETS[arch]
    out = ROOT / "target/packages"
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    npm = json.loads((ROOT / "target/web-packages.json").read_text())
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "--offline", "--target", target, "-p", "mt-server",
        "--features", "embed-web", "-e", "normal,build", "--prefix", "none",
    ], cwd=ROOT, text=True)
    debian = subprocess.check_output([
        "docker", "run", "--rm", "--network=none", "--entrypoint", "dpkg-query",
        f"mtable:{arch}", "-W", "-f=" + r"${Package}\t${Version}\t${Architecture}\n",
    ], text=True)
    app, system = components(tree, lock, npm, debian)
    with (ROOT / "target/staging/mtable").open("rb") as binary:
        checksum = hashlib.file_digest(binary, "sha256").hexdigest()
    for kind, name, entries in [("linux", "mtable", app), ("image", "mtable-image", app + system)]:
        data = document(name, version, sha, arch, entries, checksum)
        path = out / f"mtable-{kind}-{arch}.cdx.json"
        path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        print(f"{path.name}: {len(entries)} components")


if __name__ == "__main__":
    main(*sys.argv[1:])
