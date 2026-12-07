#!/bin/sh
# Writes dummy accounts to the desktop widget's file, as if `credhop tray` had
# just checked them. Used only for demo/widget.png: first turn off "Run
# credhop tray" in the widget's preferences, so that no tray overwrites them.
# The widget dims them 3 minutes later.
#
# Usage: fake-widget.sh
set -eu

dir="${XDG_RUNTIME_DIR:?}/credhop"
mkdir -p "$dir"
cat >"$dir/widget.json.tmp" <<EOF
{"version":1,"written_at":$(date +%s),"items":[
{"kind":"heading","text":"Claude Code"},
{"kind":"account","text":"work · alice@example.com","live":true},
{"kind":"limit","window":"5h","left":77,"level":"high","resets_in":"2h13m"},
{"kind":"limit","window":"7d","left":59,"level":"high","resets_in":"3d4h"},
{"kind":"account","text":"personal · bob@example.com","live":false},
{"kind":"limit","window":"5h","left":100,"level":"high","resets_in":null},
{"kind":"limit","window":"7d","left":88,"level":"high","resets_in":"5d1h"},
{"kind":"separator"},
{"kind":"heading","text":"Codex"},
{"kind":"account","text":"personal · carol@example.com","live":true},
{"kind":"limit","window":"5h","left":24,"level":"medium","resets_in":"4h2m"},
{"kind":"limit","window":"7d","left":8,"level":"low","resets_in":"1d20h"},
{"kind":"separator"},
{"kind":"status","text":"Last checked 1m ago"}
]}
EOF
mv "$dir/widget.json.tmp" "$dir/widget.json"
