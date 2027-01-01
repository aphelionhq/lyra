#!/bin/bash
# Run from a macOS desktop session. The fixture has no audio track and no network dependency.
set -euo pipefail
export PATH="$HOME/.blood/bin:$PATH"
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d "${JCODE_SCRATCH_DIR:-${TMPDIR:-/tmp}}/lyra-mac-smoke.XXXXXX")
pid=
trap 'if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; fi' EXIT
printf 'Smoke files: %s\n' "$work"
cd "$work"
mkdir native
cp "$root/native/"{host.h,host_mac.m,tray_icon.h} native/
cp "$root/src/host.blood" "$root/scripts/host_mac_smoke/main.blood" .
cat > package.blood <<'PACKAGE'
Package {
    name: "host_mac_smoke"
    version: "0.1.0"
    entry: "host_mac_smoke.main"
    ffi: Ffi {
        symbols: ["lyra_host_*"]
        macos: Link {
            c_sources: ["native/host_mac.m"]
            c_flags: ["-fobjc-arc", "-DLYRA_HOST_TEST"]
            frameworks: ["AppKit", "WebKit", "Carbon", "Security", "ServiceManagement", "UserNotifications"]
        }
    }
}
PACKAGE
blood check
blood lint
blood build --dev -o "$work/smoke"
ffmpeg -hide_banner -loglevel error -f lavfi -i color=size=32x32:duration=1 -an -c:v libx264 -pix_fmt yuv420p -movflags +faststart silent.mp4
"$work/smoke" "$work/settings" 2>smoke.log &
pid=$!
for ((i=0; i<200; i++)); do
    grep -qx READY smoke.log && break
    if ! kill -0 "$pid" 2>/dev/null; then cat smoke.log; exit 1; fi
    sleep .1
done
if ! grep -qx READY smoke.log; then cat smoke.log; exit 1; fi
printf 'Idle CPU, process lifetime CPU time before and after 3 seconds:\n'
ps -p "$pid" -o pid=,pcpu=,time=
sleep 3
ps -p "$pid" -o pid=,pcpu=,time=
"$work/smoke" "$work/settings" --forward lyra://play/test ytmd://play/test
rc=0
wait "$pid" || rc=$?
pid=
cat smoke.log
exit "$rc"
