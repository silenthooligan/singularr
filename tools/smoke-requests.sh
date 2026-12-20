#!/usr/bin/env bash
# One disposable Native workspace, restricted viewer portal and placement worker.
set -euo pipefail
: "${SMOKE_IMAGE:?provide the image under test}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 -B "$ROOT/tools/test_native_delivery.py" "$SMOKE_IMAGE"
