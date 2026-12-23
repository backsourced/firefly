#!/bin/sh
# usage: sh run.sh <firefly source dir>   (needs target/release/firefly built, and: pip install markdown ziglang; node)
S=$(realpath "$1"); cd "$(dirname "$0")" && python3 -I examples.py "$S/target/release/firefly" content examples.json && python3 -I play.py "$S/target/release/firefly" && python3 build.py "$S" "$S/target/release/firefly"
