#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: check-version.sh <tag>" >&2
  exit 2
fi

tag=$1
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

read_version() {
  awk -v section="$2" '
    BEGIN { in_section = (section == "") }
    /^\[/ { in_section = ($0 == "[" section "]"); next }
    in_section && /^version[ \t]*=/ {
      gsub(/^[^"]*"|"[^"]*$/, "")
      print
      exit
    }
  ' "$root/$1"
}

expected=${tag#v}
if [ "$expected" = "$tag" ]; then
  echo "tag '$tag' does not start with 'v'" >&2
  exit 1
fi

status=0
check() {
  local file=$1 section=$2 actual
  actual=$(read_version "$file" "$section")
  if [ "$actual" != "$expected" ]; then
    echo "$file: version is '${actual:-<missing>}', tag '$tag' expects '$expected'" >&2
    status=1
  fi
}

check Cargo.toml workspace.package
check extension/Cargo.toml package
check extension/extension.toml ""

exit "$status"
