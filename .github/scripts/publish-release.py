"""Publish the four native packages for a pushed release tag."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path


def release_notes(version):
    changelog = Path("CHANGELOG.md").read_text(encoding="utf-8")
    section = re.search(
        rf"^### {re.escape(version)}[ \t]*\n(.*?)(?=^### |\Z)", changelog, re.MULTILINE | re.DOTALL
    )
    if not section or not section[1].strip():
        raise ValueError(f"Missing release notes for {version}")
    return section[1].strip()


def publish(version):
    tag = f"v{version}"
    if os.environ["GITHUB_REF"] != f"refs/tags/{tag}":
        raise ValueError(f"Expected tag {tag}")
    suffixes = ("win-x64.zip", "osx-arm64.zip", "linux-x64.tar.gz", "linux-arm64.tar.gz")
    assets = [Path("artifacts") / f"RitsukageCapture-{version}-{s}" for s in suffixes]
    for asset in assets:
        if not asset.is_file() or not asset.stat().st_size:
            raise FileNotFoundError(f"Missing or empty package: {asset}")

    options = [
        "--title", f"RitsukageCapture {version}",
        "--notes", release_notes(version),
        "--prerelease=" + str("-rc" in version).lower(),
    ]
    existing = subprocess.run(
        ["gh", "release", "view", tag, "--json", "isDraft,assets"], capture_output=True
    )
    if existing.returncode:
        subprocess.run(["gh", "release", "create", tag, "--verify-tag", *options, *assets], check=True)
        return

    # An interrupted gh release create can leave a partially uploaded draft.
    draft = json.loads(existing.stdout)
    if not draft["isDraft"] or {a["name"] for a in draft["assets"]} - {p.name for p in assets}:
        raise RuntimeError("Refusing to overwrite a published release or unrelated draft.")
    subprocess.run(["gh", "release", "upload", tag, "--clobber", *assets], check=True)
    subprocess.run(["gh", "release", "edit", tag, "--draft=false", *options], check=True)


if __name__ == "__main__":
    publish(sys.argv[1])
