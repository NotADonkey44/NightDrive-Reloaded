#!/usr/bin/env python3
"""Finish four staged FULL packages in a new directory, then hash the final bytes."""

import argparse
import copy
import hashlib
import re
import stat
import zipfile
from pathlib import Path


# Earlier launchers protect top-level settings, but not linux/launch.ini.
# A manual unzip replaces every matching path.
EXAMPLES = {
    "Larp/options.ini": "Larp/options.example.ini",
    "Larp/linux/launch.ini": "Larp/linux/launch.example.ini",
}
PLAYER_PATHS = {
    "options.ini", "controls.ini", "bindings.ini", "user.env", "user.ps1",
    "game-dir.txt", "cache", "data", "logs", "mods", "mfg", "bin/mods",
    "linux/launch.ini", "linux/linux.env", "options.old.ini",
}
UPDATING = """UPDATING
--------
In the launcher, open Versions and press Switch to for the new version.
To update by hand, close the game and launcher. Extract the matching FULL
zip into the folder containing Larp. Merge the folders and replace program
files. Check that you have one Larp folder, not Larp/Larp.

Your saves, settings, mods and cache stay in place. The first start makes
options.ini from options.example.ini only if options.ini is missing.
Edit your own files. Updates replace examples, scripts, DLLs and shaders.
"""


def instructions(data: bytes, linux: bool) -> bytes:
    """Replace just the update section in the bundled release template."""
    text = data.decode().replace("\r\n", "\n")
    extra = (
        "Keep linux/launch.ini if you have one. For new settings, copy\n"
        "linux/launch.example.ini to linux/launch.ini and edit the copy.\n"
        if linux else
        "For a separate install, extract into an empty folder and run\n"
        "update-from-old-folder.cmd there before starting for the first time.\n"
    )
    text, count = re.subn(r"(?ms)^UPDATING\b.*?(?=^[^\n]+\n-{3,}$)", UPDATING + extra + "\n", text)
    if count != 1 or re.search(r"\bUPDATE\b", text):
        raise ValueError("check the bundled README update instructions")
    return (text.replace("\n", "\r\n") if b"\r\n" in data else text).encode()


def migration(data: bytes) -> bytes:
    """The Windows helper learns build-specific keys from the packaged defaults."""
    for old, new in [
        (b"$mine = Join-Path $here 'options.ini'", b"$mine = Join-Path $here 'options.example.ini'"),
        (b"if (Test-Path -LiteralPath $o) {",
         b"if ((Test-Path -LiteralPath $o) -and !(Test-Path -LiteralPath (Join-Path $here 'options.ini'))) {"),
        (b"Copy-Item -LiteralPath $o -Destination (Join-Path $here 'options.ini') -Force",
         b"[IO.File]::Copy($o, (Join-Path $here 'options.ini'), $false)"),
    ]:
        # A later release may start with a previously finished FULL.
        if data.count(new) == 1 and old not in data:
            continue
        if data.count(old) != 1:
            raise ValueError(f"check the migration helper near {old!r}")
        data = data.replace(old, new)
    return data.replace(b"package's own options.ini", b"package's options.example.ini")


def package(source: zipfile.ZipFile, target: zipfile.ZipFile, linux: bool) -> None:
    """Retain the launcher layout, timestamps and executable bits of a staged FULL."""
    required = {"Larp/bin/larp.exe", "Larp/BUILD.txt", "Larp/README.txt", "Larp/options.example.ini"}
    if linux:
        required.update({"Larp/linux/run.sh", "Larp/larpcity-launcher", "Larp/linux/launch.example.ini"})
    else:
        required.update({"Larp/larpcity-launcher.exe", "Larp/bin/update-from-old-folder.ps1"})
    seen = set()
    for item in source.infolist():
        name = EXAMPLES.get(item.filename, item.filename)
        parts = name.rstrip("/").split("/")
        if (parts[0] != "Larp" or "\\" in name or ":" in name or stat.S_ISLNK(item.external_attr >> 16)
                or any(not p or p.endswith((" ", ".")) for p in parts)):
            raise ValueError(f"unexpected package path: {name}")
        relative = "/".join(parts[1:]).casefold()
        if relative in seen or any(relative == p or relative.startswith(p + "/") for p in PLAYER_PATHS):
            raise ValueError(f"duplicate or player path: {name}")
        seen.add(relative)
        if linux and (name.endswith(".sh") or name == "Larp/larpcity-launcher"):
            if item.create_system != 3 or item.external_attr >> 16 != 0o100755:
                raise ValueError(f"expected Unix executable: {name}")
        data = source.read(item)
        if name in ("Larp/README.txt", "Larp/README-LINUX.txt"):
            data = instructions(data, linux)
        elif name == "Larp/bin/update-from-old-folder.ps1":
            data = migration(data)
        out = copy.copy(item)
        out.filename = name
        target.writestr(out, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        required.discard(name)
    if required:
        raise ValueError(f"missing FULL members: {sorted(required)}")


def finish(staged: Path, output: Path) -> None:
    """Only a complete set of four gets a checksum list. Never modify the inputs."""
    files = sorted(staged.rglob("*-FULL.zip"))
    suffixes = ["-windows-FULL.zip", "-windows-amd-FULL.zip", "-windows-arc-FULL.zip", "-linux-FULL.zip"]
    if len(files) != len(suffixes) or not all(any(p.name.endswith(s) for p in files) for s in suffixes):
        raise ValueError("expected one FULL each for Windows NVIDIA, AMD, Arc and Linux")
    output.mkdir()
    sums = []
    for path in files:
        dest = output / path.name
        with zipfile.ZipFile(path) as source, zipfile.ZipFile(dest, "x") as target:
            package(source, target, path.name.endswith("-linux-FULL.zip"))
        with dest.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        sums.append(f"{digest}  {dest.name}\n")
    (output / "SHA256SUMS.txt").write_text("".join(sums), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("staged", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    finish(args.staged, args.output)
