#!/usr/bin/env bash
# Pack the standard library's native libraries on their own.
#
# Usage:
#
#     scripts/package-std-natives.sh <target> <stage-dir> <archive>
#
# <target> is linux-*, macos-* or windows-*, which names the library suffix.
# <stage-dir> is the directory scripts/stage-std.sh laid `libs` out in, so the
# libraries packed here are the files the toolchain archive carries.
#
# <archive> is a .tar.gz holding each library at the path it has in the
# toolchain archive, libs/std_src/<name>/<file>, with the license files in the
# same directory beside it, and LICENSE, NOTICE and THIRD-PARTY-LICENSE at the
# top. No sources, no modules, no executables: it is for a host that embeds
# candela and ships std's native libraries without the toolchain.

set -euo pipefail

usage="usage: package-std-natives.sh <target> <stage-dir> <archive>"
target="${1:?$usage}"
stage="${2:?$usage}"
archive="${3:?$usage}"
root="$(cd "$(dirname "$0")/.." && pwd)"

case "$target" in
  linux-*) ext=so ;;
  macos-*) ext=dylib ;;
  windows-*) ext=dll ;;
  *)
    echo "package-std-natives.sh: unknown target $target" >&2
    exit 1
    ;;
esac

if [ ! -d "$stage/libs/std_src" ]; then
  echo "package-std-natives.sh: no $stage/libs/std_src; run scripts/stage-std.sh first" >&2
  exit 1
fi

pack="$(mktemp -d)"
list="$(mktemp)"
trap 'rm -rf "$pack" "$list"' EXIT

found=0
for dir in "$stage"/libs/std_src/*/; do
  dir="${dir%/}"
  name="$(basename "$dir")"
  libraries=("$dir"/*."$ext")
  [ -e "${libraries[0]}" ] || continue
  mkdir -p "$pack/libs/std_src/$name"
  for file in "${libraries[@]}" "$dir"/LICENSE* "$dir"/COPYING*; do
    [ -f "$file" ] || continue
    cp "$file" "$pack/libs/std_src/$name/"
  done
  found=$((found + 1))
done
if [ "$found" -eq 0 ]; then
  echo "package-std-natives.sh: no .$ext library under $stage/libs/std_src" >&2
  exit 1
fi

cp "$root/LICENSE" "$root/NOTICE" "$root/THIRD-PARTY-LICENSE" "$pack/"

mkdir -p "$(dirname "$archive")"
archive="$(cd "$(dirname "$archive")" && pwd)/$(basename "$archive")"
(cd "$pack" && find . -type f | sed 's|^\./||' | LC_ALL=C sort) > "$list"
tar -czf "$archive" -C "$pack" -T "$list"
tar -tzf "$archive"
