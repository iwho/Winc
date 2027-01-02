#!/usr/bin/env bash
# Bump Krabo VERSION and README download links in one step.
# Pushing the resulting commit to `main` automatically triggers
# `.github/workflows/ade-release.yml` to build all 3 platforms and
# create a draft GitHub Release (`ade-v<VERSION>`).
#
# Usage:
#   bash scripts/bump-krabo-release.sh <version>
# Example:
#   bash scripts/bump-krabo-release.sh 0.6.3

set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "Usage: bash scripts/bump-krabo-release.sh <x.y.z>" >&2
  exit 2
fi

NEW_VER="${1#v}"
NEW_VER="${NEW_VER#ade-}"
if [[ ! "$NEW_VER" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "Invalid semantic version: '$1' (expected x.y.z)" >&2
  exit 2
fi

REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT"

OLD_VER="$(tr -d '[:space:]' < VERSION)"
if [[ "$OLD_VER" == "$NEW_VER" ]]; then
  echo "VERSION is already $NEW_VER" >&2
  exit 1
fi

printf '%s\n' "$NEW_VER" > VERSION

python3 - "$OLD_VER" "$NEW_VER" <<'PY'
import sys, pathlib

old_ver, new_ver = sys.argv[1], sys.argv[2]
for rel in ("README.md", "README.zh-CN.md"):
    p = pathlib.Path(rel)
    if not p.exists():
        continue
    text = p.read_text(encoding="utf-8")
    updated = text.replace(f"ade-v{old_ver}", f"ade-v{new_ver}")
    updated = updated.replace(f"ade--v{old_ver}", f"ade--v{new_ver}")
    updated = updated.replace(f"Krabo-v{old_ver}", f"Krabo-v{new_ver}")
    updated = updated.replace(f"krabo {old_ver}", f"krabo {new_ver}")
    updated = updated.replace(f"winc {old_ver}", f"winc {new_ver}")
    p.write_text(updated, encoding="utf-8")
PY

echo "Bumped Krabo version: $OLD_VER -> $NEW_VER"
git diff --stat VERSION README.md README.zh-CN.md
