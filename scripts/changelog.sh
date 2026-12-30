#!/usr/bin/env bash
# CHANGELOG.md and its fragments in changelog.d/ (format: changelog.d/README.md).
# Usage:
#   scripts/changelog.sh check                     what the gate asks of both
#   scripts/changelog.sh fold [--dry-run] X.Y.Z    "Unreleased" and all fragments
#                                                  become the section X.Y.Z
#   scripts/changelog.sh notes X.Y.Z               prints that section
set -euo pipefail
export LC_ALL=C.UTF-8
cd "$(dirname "$0")/.."

die() {
    echo "changelog: $*" >&2
    exit 1
}

# The lines of one section of the changelog on stdin, without its heading.
section() {
    awk -v v="## $1" '$0 == v {on = 1; next} /^## / {on = 0} on'
}

# Every fragment, oldest issue first.
fragments() {
    find changelog.d -maxdepth 1 -name '*.md' ! -name README.md 2>/dev/null | sort -V
}

# Items before "### Deutsch" (part=en) or below it (part=de), without blank lines.
part() {
    awk -v want="$1" 'BEGIN {now = "en"} $0 == "### Deutsch" {now = "de"; next}
        now == want && NF'
}

check() {
    local file name bad
    for file in changelog.d/*; do
        name=${file#changelog.d/}
        [[ $name == README.md || ! -e $file ]] && continue
        [[ $name =~ ^[0-9]+\.md$ ]] || die "$file: a fragment is named <issue>.md"
        # Items and their indented continuations; no headings of its own.
        bad=$(awk '$0 == "### Deutsch" {item = 0; next} !NF {next}
            /^- / {item = 1; next} /^  / && item {next} {print; exit}' "$file")
        [[ -z $bad ]] || die "$file: not a list item: $bad"
        grep -q '^- ' "$file" || die "$file: no list item"
    done

    # "Unreleased" only shrinks: a line is allowed if the base branch has it.
    local base=${CHANGELOG_BASE:-origin/main} fork tip new
    fork=$(git merge-base HEAD "$base") ||
        die "cannot compare with $base; fetch it, with its history, or set CHANGELOG_BASE"
    # The tip too, for a merge of the base that is not committed yet.
    tip=$(git show "$base:CHANGELOG.md") || die "cannot read CHANGELOG.md of $base"
    fork=$(git show "$fork:CHANGELOG.md") || die "cannot read CHANGELOG.md of $fork"
    # A line may appear as often as in the richer of the two.
    new=$(awk '
        FNR == 1 {input++}
        !NF {next}
        input == 1 {a[$0]++; next}
        input == 2 {b[$0]++; next}
        ++seen[$0] > (a[$0] > b[$0] ? a[$0] : b[$0])' \
        <(section Unreleased <<<"$tip") <(section Unreleased <<<"$fork") \
        <(section Unreleased <CHANGELOG.md))
    if [[ -n $new ]]; then
        printf '%s\n' "$new" >&2
        die "new lines under \"Unreleased\" in CHANGELOG.md; write them into changelog.d/<issue>.md"
    fi
}

fold() {
    local dry=
    if [[ ${1:-} == --dry-run ]]; then
        dry=1
        shift
    fi
    local version=${1:-}
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "not a version: \"$version\""
    ! grep -qxF "## $version" CHANGELOG.md || die "CHANGELOG.md has a section $version already"
    grep -qxF "## Unreleased" CHANGELOG.md || die "CHANGELOG.md has no section Unreleased"

    local files=() file en de='' text
    mapfile -t files < <(fragments)
    en=$(section Unreleased <CHANGELOG.md | part en)
    de=$(section Unreleased <CHANGELOG.md | part de)
    for file in "${files[@]}"; do
        en+=${en:+$'\n'}$(part en <"$file")
        text=$(part de <"$file")
        [[ -z $text ]] || de+=${de:+$'\n'}$text
    done
    [[ -n ${en//[[:space:]]/} ]] || die "nothing to release: \"Unreleased\" and changelog.d are empty"
    text=$en${de:+$'\n\n### Deutsch\n\n'$de}

    if [[ -n $dry ]]; then
        printf '%s\n' "$text"
        return
    fi
    local new
    new=$(mktemp)
    TEXT=$text awk -v version="$version" '
        $0 == "## Unreleased" {
            printf "## Unreleased\n\n## %s\n\n%s\n", version, ENVIRON["TEXT"]
            skip = 1
            next
        }
        skip && /^## / {skip = 0; print ""}
        !skip' CHANGELOG.md >"$new"
    cat "$new" >CHANGELOG.md
    rm "$new"
    [[ ${#files[@]} -eq 0 ]] || rm "${files[@]}"
    echo "CHANGELOG.md: section $version written, ${#files[@]} fragments removed"
}

case ${1:-} in
    check) check ;;
    fold) fold "${@:2}" ;;
    notes)
        notes=$(section "${2:?usage: scripts/changelog.sh notes X.Y.Z}" <CHANGELOG.md)
        [[ -n ${notes//[[:space:]]/} ]] || die "CHANGELOG.md has no section $2"
        printf '%s\n' "$notes"
        ;;
    *) die "usage: scripts/changelog.sh check | fold [--dry-run] X.Y.Z | notes X.Y.Z" ;;
esac
