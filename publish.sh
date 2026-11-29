#!/bin/sh
# Publish Tablo Zero to the CardputerZero AppStore with M5Stack's czdev tool.
# Run from this folder after:
#   1. python3 packaging/set_author.py <github-username> "<Your Name>"
#   2. putting 1-6 screenshots (320x170 PNG) in screenshots/ (see README)
#   3. pushing this folder to github.com/<you>/tablo-zero (public)
# Usage: sh publish.sh
set -e
cd "$(dirname "$0")"
APP_DIR=$(pwd)

if grep -q TODO app-builder.json Cargo.toml LICENSE; then
  echo "Run: python3 packaging/set_author.py <github-username> \"<Your Name>\" first." >&2
  exit 1
fi
for s in $(python3 -c "import json;print(' '.join(json.load(open('app-builder.json'))['store']['screenshots']))"); do
  [ -f "$s" ] || { echo "Missing screenshot: $s (see README > Publishing)" >&2; exit 1; }
done

# Mac: czdev needs dpkg-deb; use the bundled stand-in if it isn't installed.
if ! command -v dpkg-deb >/dev/null 2>&1; then
  chmod +x packaging/shim/dpkg-deb
  PATH="$APP_DIR/packaging/shim:$PATH"; export PATH
fi

# M5Stack's publishing tool (pure Python).
TOOLS="$HOME/.czdev/CardputerZero-AppBuilder"
if [ ! -d "$TOOLS" ]; then
  git clone --depth 1 https://github.com/m5stack/CardputerZero-AppBuilder.git "$TOOLS"
fi
CZDEV="$TOOLS/czdev"

DEB=$(sh build-deb.sh | tail -n 1)
echo "Built $DEB"

[ -f "$HOME/.czdev/credentials" ] || "$CZDEV" login
"$CZDEV" publish --deb "$DEB"
