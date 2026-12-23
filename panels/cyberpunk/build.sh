#!/usr/bin/env bash
# The cyberpunk panel: src/*.ts compiled (tsc) to js/, and the page with it into $1 (default _site)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/_site}
cd "$here"
npm ci --silent --no-audit --no-fund
npx tsc -p .
mkdir -p "$out/js"
cp cyberpunk.html "$out/"
cp js/*.js "$out/js/"
echo "built $out/cyberpunk.html"
