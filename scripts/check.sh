#!/usr/bin/env bash
# The gate: everything that must be green before a change is merged. CI runs
# the same steps. Usage: scripts/check.sh [lint|test|image|boot]…
# (default: all; `lint test` needs no virtual machine)
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z ${SYNORDEL_CHECK:-} ]]; then
    export SYNORDEL_CHECK=1
    exec scripts/dev env SYNORDEL_CHECK=1 scripts/check.sh "$@"
fi

steps=("$@")
[[ ${#steps[@]} -gt 0 ]] || steps=(lint test image boot)

run() {
    echo "==> $*"
    "$@"
}

for step in "${steps[@]}"; do
    case $step in
        lint)
            run scripts/conflicts.sh
            run scripts/changelog.sh check
            # A stale lock file would change under the hands of others.
            run cargo metadata --quiet --locked --format-version 1 >/dev/null
            run cargo fmt --all --check
            run cargo clippy --quiet --all-targets -- --deny warnings
            # Loader, kernel and components for their own targets
            run cargo xtask lint
            ;;
        test)
            run scripts/test.sh
            run cargo test --quiet
            run cargo test --quiet --package synordel-boot --lib
            ;;
        image) run cargo xtask image ;;
        boot) run cargo xtask test ;;
        *)
            echo "usage: scripts/check.sh [lint|test|image|boot]…" >&2
            exit 2
            ;;
    esac
done
echo "==> all checks passed: ${steps[*]}"
