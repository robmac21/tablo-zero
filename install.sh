#!/bin/sh
# Build the .deb on your computer and install it on the CardputerZero over SSH.
# Usage: CARDPUTER_USER=<name> sh install.sh <cardputer address>
# Turn SSH on first: Gh0st Settings > SSH. You'll be asked for the device
# password (once for ssh, once for sudo).
set -e
cd "$(dirname "$0")"
HOST="${1:?usage: CARDPUTER_USER=<name> sh install.sh <cardputer address>}"
USER_AT="${CARDPUTER_USER:-pi}@$HOST"

DEB=$(sh build-deb.sh | tail -n 1)
echo "Built $DEB"

scp "$DEB" "$USER_AT:/tmp/tablo-zero.deb"
ssh -t "$USER_AT" 'sudo apt-get install -y --reinstall /tmp/tablo-zero.deb &&
  rm -f /tmp/tablo-zero.deb &&
  sudo rm -f /usr/local/bin/tablo-zero &&
  echo "Installed. Look for Tablo Zero on the home screen."'
