#!/usr/bin/env bash
set -euo pipefail
[[ $# -gt 0 ]] || exit 2
for package in "$@"; do
  case "$package" in
    *.dmg)
      mount=$(mktemp -d)
      trap 'hdiutil detach "$mount" >/dev/null 2>&1 || true; rmdir "$mount"' EXIT
      hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$package" >/dev/null
      test -s "$mount/Lyra.app/Contents/Resources/ui/settings.html"
      test -s "$mount/Lyra.app/Contents/Resources/inject/bridge.js"
      hdiutil detach "$mount" >/dev/null
      rmdir "$mount"
      trap - EXIT
      ;;
    *.deb|*.tar.gz|*.zip)
      case "$package" in
        *.deb) list=$(dpkg-deb --fsys-tarfile "$package" | tar -tf -); prefix=./usr/lib/lyra/ ;;
        *.tar.gz) list=$(tar -tzf "$package"); prefix=usr/lib/lyra/ ;;
        *.zip) list=$(python3 -m zipfile -l "$package" | awk 'NR>1 {print $1}'); prefix= ;;
      esac
      grep -Fxq "${prefix}ui/settings.html" <<< "$list"
      grep -Fxq "${prefix}inject/bridge.js" <<< "$list"
      ;;
    *) echo "Unrecognized package: $package" >&2; exit 2 ;;
  esac
  printf 'Verified UI and injection assets: %s\n' "$package"
done
