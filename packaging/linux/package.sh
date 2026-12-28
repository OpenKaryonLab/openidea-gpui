#!/bin/bash
# Keep the original entry point for local packaging.
set -euo pipefail
exec bash "$(dirname "$0")/../karyoforge/package-linux.sh"
