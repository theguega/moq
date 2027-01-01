#!/usr/bin/env python3
"""Keep blood/moq/package.blood in step with what it repeats, and rewrite it for a release.

`check` fails when the manifest's version or system libraries drift from their sources, or an
install of the compiler does from the one workspace.blood names.

`release NATIVE OUTPUT` prints the manifest a release archive carries, which fetches moq-ffi in
place of the library a checkout stages in `lib/`. NATIVE holds the moq-ffi published for each
target, as sh/cpp/ffi.py fetches it, and OUTPUT gets an archive of its static library alone.
The published archives also hold a shared library, which a linker prefers, so a program linked
against one would not start.
"""

import gzip
import hashlib
import io
import json
import pathlib
import re
import sys
import tarfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
PACKAGE = ROOT / "blood/moq"
# The target and static library of each moq-ffi the C++ package pins, by Blood's name for it.
TARGETS = {
    "linux-x64": ("x86_64-unknown-linux-gnu", "libmoq_ffi.a"),
    "linux-arm64": ("aarch64-unknown-linux-gnu", "libmoq_ffi.a"),
    "macos-arm64": ("aarch64-apple-darwin", "libmoq_ffi.a"),
    "windows-x64": ("x86_64-pc-windows-msvc", "moq_ffi.lib"),
}
# What installs the compiler workspace.blood names, and how each spells its version.
PINS = {"nix/blood.nix": 'version = "{}";', ".github/actions/blood/action.yml": "VERSION: {}\n"}
PLATFORMS = {"linux": "linux", "macos": "apple", "windows": "windows"}
# What redistributing the library requires. Older moq-ffi archives lack some of them.
NOTICES = ("LICENSE-APACHE", "LICENSE-MIT", "LICENSE-OPUS", "LICENSE-IJG", "LICENSE-OPENH264")
STAGED = ', lib_dirs: ["lib"]'
SYMBOLS = re.compile(r"^        symbols: \[.*?^        \]$", re.M | re.S)
URL = "https://github.com/moq-dev/moq/releases/download/blood-v{version}/{name}"


def native_libs(platform):
    """The libraries and frameworks rs/libmoq/native-libs lists for a platform."""
    lines = (ROOT / f"rs/libmoq/native-libs/{PLATFORMS[platform]}.txt").read_text().splitlines()
    names = [line.strip() for line in lines if line.strip() and not line.startswith("#")]
    frameworks = [name.removeprefix("framework:") for name in names if name.startswith("framework:")]
    return [name for name in names if not name.startswith("framework:")], frameworks


def listed(manifest, platform, field):
    """What one of the manifest's link sections lists under `field`."""
    link = re.search(rf"^        {platform}: Link \{{(.*?)^        \}}$", manifest, re.M | re.S)
    if link is None:
        raise ValueError(f"package.blood has no {platform} link section")
    found = re.search(rf"\b{field}: \[(.*?)\]", link[1], re.S)
    return re.findall(r'"([^"]+)"', found[1]) if found else []


def check(manifest):
    version = (PACKAGE / "VERSION").read_text().strip()
    errors = []
    toolchain = re.search(r'toolchain: "([^"]+)"', (ROOT / "workspace.blood").read_text())[1]
    for path, pin in PINS.items():
        if pin.format(toolchain) not in (ROOT / path).read_text():
            errors.append(f"{path} does not install workspace.blood's Blood {toolchain}")
    if f'version: "{version}"' not in manifest:
        errors.append(f"package.blood's version is not VERSION's {version}")
    if f'"moq-blood/{version}"' not in (PACKAGE / "config.blood").read_text():
        errors.append(f"config.blood's IMPLEMENTATION does not name VERSION's {version}")
    for platform in PLATFORMS:
        if (listed(manifest, platform, "libs"), listed(manifest, platform, "frameworks")) != native_libs(platform):
            errors.append(f"package.blood's {platform} libraries differ from rs/libmoq/native-libs")
    return errors


def archive(source, static, output):
    """Pack a fetched moq-ffi without its shared library, the same bytes on every host."""
    files = {name: ROOT / name for name in NOTICES}
    for path in sorted(source.rglob("*")):
        if path.is_file() and (path.parent.name != "lib" or path.name == static):
            files[path.relative_to(source).as_posix()] = path
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as tar:
        for name, path in sorted(files.items()):
            entry = tarfile.TarInfo(name)
            entry.size = path.stat().st_size
            entry.mode = 0o644
            with path.open("rb") as file:
                tar.addfile(entry, file)
    output.write_bytes(gzip.compress(data.getvalue(), mtime=0))
    return hashlib.sha256(output.read_bytes()).hexdigest()


def release(manifest, native, output):
    version = (PACKAGE / "VERSION").read_text().strip()
    lines = ["        archives: ["]
    for target, (triple, static) in TARGETS.items():
        ffi = json.loads((native / triple / "manifest.json").read_text())["version"]
        name = f"moq-blood-ffi-{ffi}-{triple}.tar.gz"
        lines += [
            "            Archive {",
            f'                target: "{target}"',
            f'                url: "{URL.format(version=version, name=name)}"',
            f'                sha256: "{archive(native / triple, static, output / name)}"',
            "            },",
        ]
    lines.append("        ]")
    if manifest.count(STAGED) != 1 or len(SYMBOLS.findall(manifest)) != 1:
        raise ValueError(f"package.blood needs one `symbols` list and one `{STAGED}`")
    return SYMBOLS.sub(lambda symbols: "\n".join([symbols[0], *lines]), manifest.replace(STAGED, ""))


def main():
    manifest = (PACKAGE / "package.blood").read_text()
    if sys.argv[1:] == ["check"]:
        errors = check(manifest)
        for error in errors:
            print(error, file=sys.stderr)
        sys.exit(bool(errors))
    if len(sys.argv) == 4 and sys.argv[1] == "release":
        print(release(manifest, pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])), end="")
        return
    sys.exit("usage: manifest.py check | release NATIVE OUTPUT")


if __name__ == "__main__":
    main()
