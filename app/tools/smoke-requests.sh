#!/usr/bin/env bash
# Separate disposable workspaces, restricted viewer portals and placement workers.
set -euo pipefail
: "${SMOKE_IMAGE:?provide the image under test}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SINGULARR_TEST_MOVIE_4K=0 python3 -B "$ROOT/tools/test_native_delivery.py" "$SMOKE_IMAGE"
SINGULARR_TEST_MOVIE_4K=1 python3 -B "$ROOT/tools/test_native_delivery.py" "$SMOKE_IMAGE"
