#!/usr/bin/env bash
# Fails if a tracked file holds a conflict marker.
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
git grep -nIE '^(<<<<<<<|\|\|\|\|\|\|\||>>>>>>>)( |$)|^=======$' || status=$?
case $status in
    0)
        echo "conflict markers in the files above" >&2
        exit 1
        ;;
    1) ;; # none found
    *) exit "$status" ;;
esac
