#!/usr/bin/env python3
"""Install the exact Blood release into a fresh directory, after verifying its digest."""
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.request import urlretrieve

VERSION = "0.0.30"
ASSETS = {
    ("Darwin", "arm64"): ("macos-arm64.tar.gz", "302e8fa1c7cdf15822870f8c4577eb7fd1f4796f06beedba6f545f2ac55007ed"),
    ("Linux", "x86_64"): ("linux-x86_64.tar.gz", "634709a5df3dcea0b6922ad6d48c426cfe92987f1457c4a13e678ab4915cf1ab"),
    ("Linux", "aarch64"): ("linux-arm64.tar.gz", "db755c912a1de54152ba1cb7bebcc0cf7266356416df4f29e650df3bae96a387"),
    ("Windows", "AMD64"): ("windows-x86_64.zip", "cd2afe5aeeb4a63d72cf7800b27bb349a99b069ddbae7592852778dbf9fddbec"),
}

system = platform.system()
suffix, digest = ASSETS[system, platform.machine()]
archive = f"blood-{VERSION}-{suffix}"
root = Path(sys.argv[1]).resolve()
root.mkdir(parents=True, exist_ok=False)
with TemporaryDirectory() as temp:
    path = Path(temp) / archive
    urlretrieve(f"https://github.com/anomalyco/blood/releases/download/v{VERSION}/{archive}", path)
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
            sys.exit("Blood archive checksum mismatch")
    shutil.unpack_archive(path, root)
exe = root / ("blood.exe" if system == "Windows" else "blood")
if not exe.is_file():
    exe = root / "bin" / exe.name
version = subprocess.check_output([exe, "--version"], text=True).split()
if version[:2] != ["blood", VERSION]:
    sys.exit(f"Expected Blood {VERSION}; got {' '.join(version)}")
print(f"Blood {VERSION}: {exe}")
if "GITHUB_PATH" in os.environ:
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as stream:
        print(exe.parent, file=stream)
