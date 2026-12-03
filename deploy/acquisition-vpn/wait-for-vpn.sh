#!/bin/sh
# Run as a client initialization hook, or pass its original command as arguments.
set -eu
if command -v curl >/dev/null 2>&1; then
  healthy() { curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:9999/ >/dev/null 2>&1; }
elif command -v wget >/dev/null 2>&1; then
  healthy() { http_proxy= HTTP_PROXY= wget -T 2 -q -O /dev/null http://127.0.0.1:9999/; }
else
  echo "The acquisition VPN startup hook needs curl or wget." >&2
  exit 1
fi
echo "Waiting for the acquisition VPN."
until [ -f /sys/class/net/tun0/ifindex ] && healthy; do sleep 2; done
echo "Acquisition VPN ready."
if [ "$#" -gt 0 ]; then exec "$@"; fi
