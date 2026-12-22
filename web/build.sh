#!/usr/bin/env bash
# The try-it-live page (GitHub Pages): the demo, the panel's own program runtime, the forecast example as JavaScript,
# and the snapshots. Out: web/_site (or $1).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/_site}
rm -rf "$out"
mkdir -p "$out/programs" "$out/screenshots"
cp "$here/index.html" "$here/demo.css" "$here/demo.js" "$out/"
cp "$here/../widget/src/prog_runtime.js" "$out/"
cp "$here/../docs/screenshots/"* "$out/screenshots/"
tmp=$(mktemp -d)
cp "$here/../widget/examples/forecast.lcars.ts" "$tmp/forecast.ts"
npx -y -p typescript@5 tsc --target es2022 --module preserve --noCheck --outDir "$tmp" "$tmp/forecast.ts"
cp "$tmp/forecast.js" "$out/programs/forecast.js"
rm -rf "$tmp"
echo "built $out"
