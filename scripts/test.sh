#!/usr/bin/env bash
# Tests of changelog.sh, conflicts.sh and the merge of parallel orders, each in
# a small repository of its own.
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@localhost
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@localhost
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset CHANGELOG_BASE GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
    echo "scripts/test.sh: $*" >&2
    cat "$work/out" >&2 || true
    exit 1
}

# Runs a command that has to end well, or with the message $1.
passes() { "$@" >"$work/out" 2>&1 || fail "failed: $*"; }
refuses() {
    local message=$1
    shift
    ! "$@" >"$work/out" 2>&1 || fail "did not fail: $*"
    grep -qF -- "$message" "$work/out" || fail "\"$message\" not said by: $*"
}

fresh() {
    rm -rf "$work/repo"
    mkdir -p "$work/repo/scripts" "$work/repo/changelog.d"
    cd "$work/repo"
    cp "$scripts/changelog.sh" "$scripts/conflicts.sh" scripts/
    printf '# Changelog\n\n## Unreleased\n\n- Old entry,\n  in two lines.\n\n## 0.1.0\n\n- First.\n' >CHANGELOG.md
    git init --quiet --initial-branch main
    git add . && git commit --quiet --message base
    git checkout --quiet -b work
    export CHANGELOG_BASE=main
}

fresh
passes scripts/changelog.sh check
printf -- '- New entry,\n  continued.\n' >changelog.d/7.md
passes scripts/changelog.sh check
sed -i 's/^- Old entry,/- Sneaked in.\n- Old entry,/' CHANGELOG.md
refuses "- Sneaked in." scripts/changelog.sh check
git commit --quiet --all --message sneaked
refuses "new lines under" scripts/changelog.sh check

# A second copy of a line that is there is new as well.
fresh
sed -i 's/^  in two lines\./&\n  in two lines./' CHANGELOG.md
refuses "new lines under" scripts/changelog.sh check

# Lines that came to the base branch meanwhile are fine, merged or not yet.
fresh
git checkout --quiet main
sed -i 's/^- Old entry,/- From main.\n- Old entry,/' CHANGELOG.md
git commit --quiet --all --message main
git checkout --quiet work
passes scripts/changelog.sh check
git merge --quiet --no-commit --no-ff main
passes scripts/changelog.sh check

refuses "cannot compare with nowhere" env CHANGELOG_BASE=nowhere scripts/changelog.sh check

fresh
echo "## 9.9.9" >changelog.d/7.md
refuses "not a list item" scripts/changelog.sh check
: >changelog.d/7.md
refuses "no list item" scripts/changelog.sh check
rm changelog.d/7.md
echo "- x" >changelog.d/notes.txt
refuses "named <issue>.md" scripts/changelog.sh check

# The release: a made-up version.
fresh
echo "About fragments." >changelog.d/README.md
printf -- '- Ten.\n\n### Deutsch\n\n- Zehn.\n' >changelog.d/10.md
printf -- '- Nine & \\n\n  continued.\n' >changelog.d/9.md
expected=$'- Old entry,\n  in two lines.\n- Nine & \\n\n  continued.\n- Ten.\n\n### Deutsch\n\n- Zehn.'
passes scripts/changelog.sh fold --dry-run 9.9.9
[[ $(cat "$work/out") == "$expected" ]] || fail "dry run"
[[ -z $(git status --porcelain --untracked-files=no) && -e changelog.d/9.md ]] || fail "dry run wrote"
passes scripts/changelog.sh fold 9.9.9
[[ $(scripts/changelog.sh notes 9.9.9) == $'\n'"$expected" ]] || fail "section"
[[ $(cat CHANGELOG.md) == $'# Changelog\n\n## Unreleased\n\n## 9.9.9\n\n'"$expected"$'\n\n## 0.1.0\n\n- First.' ]] || fail "changelog"
[[ $(ls changelog.d) == README.md ]] || fail "fragments are left"
passes scripts/changelog.sh check
refuses "nothing to release" scripts/changelog.sh fold 9.9.10
refuses "already" scripts/changelog.sh fold 9.9.9
refuses "not a version" scripts/changelog.sh fold next
refuses "no section 3.0.0" scripts/changelog.sh notes 3.0.0

fresh
passes scripts/conflicts.sh
for marker in '<<<<<<< HEAD' '||||||| base' '=======' '>>>>>>> other'; do
    printf 'a\n%s\nb\n' "$marker" >file
    git add file
    refuses "file:2:" scripts/conflicts.sh
done

# Two orders, each with a changelog entry, merge one after the other.
fresh
for order in 1 2; do
    git checkout --quiet -b "order-$order" main
    mkdir -p changelog.d
    echo "- Order $order." >"changelog.d/$order.md"
    git add changelog.d
    git commit --quiet --message "order $order"
done
git checkout --quiet main
git merge --quiet --no-ff --message one order-1
passes git merge-tree --write-tree main order-2
[[ $(git ls-tree --name-only "$(head -1 "$work/out")" changelog.d/) == $'changelog.d/1.md\nchangelog.d/2.md' ]] ||
    fail "merged tree"

echo "scripts: all tests passed"
