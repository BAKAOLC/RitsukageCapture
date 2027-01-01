"""Collect notices for the selected RitsukageCapture distribution."""

import argparse
import json
import subprocess
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def cargo(*args):
    return subprocess.check_output(
        ["cargo", *args, "--locked", "--color", "never"], cwd=ROOT, encoding="utf-8"
    )


def dependencies(target):
    # Use the executable's actual feature graph, excluding build tools and macros.
    tree = cargo(
        "tree", "--target", target, "-p", "ritsukage-capture",
        "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}|{f}",
    )
    features = defaultdict(set)
    for line in tree.splitlines():
        package, enabled = line.split("|", 1)
        name, version, *_ = package.split()
        features[name, version.removeprefix("v")].update(enabled.removesuffix(" (*)").split(","))

    metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    for key in sorted(features):
        package = packages[key]
        if package["source"] is not None:
            yield package, features[key]


def read(path):
    return path.read_text(encoding="utf-8-sig").strip()


def notices(target):
    packages = list(dependencies(target))
    registry = {p["name"]: Path(p["manifest_path"]).parent for p, _ in packages}
    groups = defaultdict(list)
    apache = read(registry["ab_glyph"] / "LICENSE")
    for package, enabled in packages:
        name, version = package["name"], package["version"]
        title = f"{name} {version}"
        license_id = package["license"] or ""
        folder = Path(package["manifest_path"]).parent
        files = {f.name.upper(): f for f in folder.iterdir() if f.is_file()}
        if "Apache-2.0" in license_id:
            groups[apache].append(title)
        elif package["license_file"]:
            groups[read(folder / package["license_file"])].append(title)
        elif name == "clipboard-win":
            # Both crates use the standard Boost Software License 1.0.
            groups[read(registry["error-code"] / "LICENSE")].append(title)
        else:
            if license_id == "MPL-2.0":
                title += f"  https://crates.io/crates/{name}/{version}"
            choices = ("LICENSE-MIT", "LICENSE", "LICENSE.TXT", "LICENSE.MD", "UNLICENSE", "COPYING")
            license_path = next((files[f] for f in choices if f in files), None)
            if license_path:
                groups[read(license_path)].append(title)
            elif license_id == "MIT" and package["repository"] in (
                "https://github.com/madsmtm/objc2", "http://github.com/SSheldon/rust-dispatch",
            ):
                # The Apple bindings omit their shared MIT text from the crates.io archives.
                mit = read(registry["aho-corasick"] / "LICENSE-MIT")
                terms = mit[mit.index("Permission is hereby granted"):]
                groups[f"MIT License\n\nCopyright (c) Steven Sheldon\n\n{terms}"].append(title)
            else:
                raise ValueError(f"Missing license for {title} ({license_id})")

        for key, path in sorted(files.items()):
            if key.startswith(("COPYRIGHT", "NOTICE", "LICENSE-THIRD-PARTY")) or key in (
                "LICENSE-LIBM-MIT", "LICENSE-WHATWG", "LICENSE-UNICODE", "LICENSE-OTHER-BITS",
            ):
                groups[read(path)].append(title)

        if name == "epaint_default_fonts":
            fonts = folder / "fonts"
            groups[read(fonts / "UFL.txt")].append("Ubuntu Light")
            groups[read(fonts / "Hack-Regular.txt")].append("Hack Regular")
            icons = read(fonts / "emoji-icon-font-mit-license.txt")
            groups[icons].append("egui-icons.ttf (emoji-icon-font subset)")
            if "monochrome_emoji_fonts" in enabled:
                groups[icons].append("emoji-icon-font.ttf")
                groups[read(fonts / "OFL.txt")].append("Noto Emoji Regular")
        elif name == "opusic-sys" and "bundled" in enabled:
            groups[read(folder / "opus" / "COPYING")].append("Opus (WebM audio)")
        elif name == "ring":
            groups[read(folder / "LICENSE-BoringSSL")].append(f"{title} (BoringSSL)")
            groups[read(folder / "third_party/fiat/LICENSE")].append(f"{title} (fiat-crypto)")

    sections = [f"RitsukageCapture · {target}"]
    for body, titles in sorted(groups.items(), key=lambda item: -len(item[1])):
        sections.extend((", ".join(titles), body))
    return "\n\n".join(sections) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    text = notices(args.target)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(text.encode("utf-8"))
