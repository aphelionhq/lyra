"""Start the packaged Lyra once and wait until its companion API answers. Usage: smoke.py DIST_DIR"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
import zipfile

dist = Path(sys.argv[1]).resolve()
root = Path(tempfile.mkdtemp())
home = root / "home"
if sys.platform == "darwin":
    mount = root / "mount"
    subprocess.run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", mount, next(dist.glob("*.dmg"))], check=True)
    program, data = mount / "Lyra.app/Contents/MacOS/lyra", home / "Library/Application Support"
elif sys.platform == "win32":
    zipfile.ZipFile(next(dist.glob("*.zip"))).extractall(root / "app")
    program, data = next((root / "app").rglob("lyra.exe")), home
else:
    tarfile.open(next(dist.glob("*.tar.gz"))).extractall(root / "app", filter="data")
    program, data = next((root / "app").rglob("usr/bin/lyra")), home
folder = data / "dev.aphelion.lyra"
folder.mkdir(parents=True)
(folder / "config.json").write_text(json.dumps({"integrations": {"companionServerEnabled": True}}))

env = {**os.environ, "HOME": str(home), "XDG_CONFIG_HOME": str(data), "APPDATA": str(data)}
lyra = subprocess.Popen([program], env=env)
deadline = time.monotonic() + 60
while True:
    if lyra.poll() is not None:
        sys.exit(f"Lyra stopped with {lyra.returncode}")
    try:
        with urllib.request.urlopen("http://127.0.0.1:9863/metadata", timeout=2) as reply:
            print(reply.read().decode())
            break
    except OSError:
        if time.monotonic() > deadline:
            sys.exit("The companion API did not answer in 60 seconds")
        time.sleep(0.5)
time.sleep(10)
if lyra.poll() is not None:
    sys.exit(f"Lyra stopped with {lyra.returncode} after it had started")
lyra.terminate()
lyra.wait(20)
if sys.platform == "darwin":
    subprocess.run(["hdiutil", "detach", "-force", mount], check=True)
print("Lyra starts and keeps running")
