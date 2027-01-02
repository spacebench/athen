#!/usr/bin/env bash
# Makes the web page in web/, from the same code as the window. The next `cargo build` puts it into
# the program. It needs:
#   rustup target add wasm32-unknown-unknown
#   cargo install wasm-bindgen-cli --version 0.2.132 --locked
set -euo pipefail
cd "$(dirname "$0")"
rune=$(cargo metadata --format-version 1 | python3 -c '
import json, os, sys
print(next(os.path.dirname(p["manifest_path"]) for p in json.load(sys.stdin)["packages"] if p["name"] == "rune"))')
rm -rf web
bash "$rune/../../scripts/web-build.sh" athen-gui --out target/web "$@"
mkdir web
(cd target/web && find . -type f \( -name '*.html' -o -name '*.js' -o -name '*.wasm' -o -name '*.ttf' \) -exec cp --parents {} ../../web/ \;)
sed -i 's|<title>Rune</title>|<title>Athen</title>|' web/index.html
# The rules of the page (core/src/server.rs) refuse a script inside it: it goes in its own file.
python3 - <<'PY'
import re
page = open("web/index.html").read()
script = re.search(r'<script type="module">(.*?)</script>', page, re.S)
open("web/start.js", "w").write(script[1])
open("web/index.html", "w").write(page.replace(script[0], '<script type="module" src="./start.js"></script>'))
PY
find web -type f -exec gzip -9 {} +
du -sh web
