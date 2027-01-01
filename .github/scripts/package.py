"""Package a native release build and check the CLI version before uploading it."""

import json
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

APP = "RitsukageCapture"
HOSTS = {
    "win-x64": "x86_64-pc-windows-msvc",
    "osx-arm64": "aarch64-apple-darwin",
    "linux-x64": "x86_64-unknown-linux-gnu",
    "linux-arm64": "aarch64-unknown-linux-gnu",
}


def run(*args):
    subprocess.run(args, check=True)


def make_icon(work, resources):
    data = Path("crates/app/Icon.ico").read_bytes()
    count = struct.unpack_from("<H", data, 4)[0]
    for i in range(count):
        width, height, size, offset = struct.unpack_from("<BB6xII", data, 6 + i * 16)
        if width == height == 0 and data[offset:offset + 8] == b"\x89PNG\r\n\x1a\n":
            source = work / "Icon.png"
            source.write_bytes(data[offset:offset + size])
            break
    else:
        raise ValueError("Icon.ico has no 256px PNG")
    icons = work / "Icon.iconset"
    icons.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ""), (2, "@2x")):
            filename = icons / f"icon_{points}x{points}{suffix}.png"
            pixels = str(points * scale)
            run("sips", "-z", pixels, pixels, source, "--out", filename)
    run("iconutil", "-c", "icns", icons, "-o", resources / "Icon.icns")


def mac_bundle(work, binary):
    contents = work / f"{APP}.app" / "Contents"
    resources = contents / "Resources"
    resources.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    shutil.copy2(binary, contents / "MacOS")
    # Use the exact plist embedded in the executable by crates/app/build.rs.
    plist, = binary.parent.glob("build/ritsukage-capture*/**/out/Info.plist")
    shutil.copy2(plist, contents)
    info = plistlib.loads(plist.read_bytes())
    zh = resources / "zh-Hans.lproj"
    zh.mkdir()
    descriptions = {k: v for k, v in info.items() if k.endswith("UsageDescription")}
    (zh / "InfoPlist.strings").write_bytes(plistlib.dumps(descriptions))
    shutil.copytree("crates/app/en.lproj", resources / "en.lproj")
    make_icon(work, resources)
    return resources


def package(rid, version, work):
    host = HOSTS[rid]
    if f"host: {host}" not in subprocess.check_output(["rustc", "-vV"], text=True).splitlines():
        raise RuntimeError(f"Expected a native {host} runner")
    binary = Path("target/release") / (APP + (".exe" if rid == "win-x64" else ""))
    result = json.loads(subprocess.check_output([binary, "--version"], timeout=30))
    if not result["Success"] or result["Message"] != f"{APP} {version}":
        raise RuntimeError(f"Unexpected application version: {result}")

    if rid == "osx-arm64":
        resources = mac_bundle(work, binary)
    else:
        resources = work
        shutil.copy2(binary, work)
    shutil.copy2("LICENSE", resources)
    run(sys.executable, Path(__file__).with_name("third-party-notices.py"), host,
        resources / "THIRD-PARTY-NOTICES.txt")

    output = Path("artifacts") / f"{APP}-{version}-{rid}"
    output.parent.mkdir(exist_ok=True)
    if rid == "osx-arm64":
        bundle = work / f"{APP}.app"
        run("codesign", "--force", "--sign", "-", bundle)
        run("codesign", "--verify", "--strict", bundle)
        run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", bundle, f"{output}.zip")
    else:
        shutil.make_archive(str(output), "zip" if rid == "win-x64" else "gztar", work)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as staging:
        package(sys.argv[1], sys.argv[2], Path(staging).resolve())
