#!/usr/bin/env bash
# Packs a release into build/release: a folder that starts Synordel on any
# Linux PC with KVM, QEMU and OVMF. Usage: scripts/release.sh
# The tag must match the version of the workspace.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null; then exec scripts/dev scripts/release.sh; fi

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
if [[ ${GITHUB_REF_TYPE:-} == tag && $GITHUB_REF_NAME != "v$version" ]]; then
    echo "tag $GITHUB_REF_NAME does not match version $version" >&2
    exit 1
fi
notes=$(awk -v v="## $version" '$0 == v {on = 1; next} /^## / {on = 0} on' CHANGELOG.md)
if [[ -z ${notes//[[:space:]]/} ]]; then
    echo "CHANGELOG.md has no section $version" >&2
    exit 1
fi

target=${CARGO_TARGET_DIR:-target}
name=synordel-$version
out=build/release
mkdir -p "$out/$name"

cargo xtask image
# The program that starts the machine, without needs of its own.
rustup target add x86_64-unknown-linux-musl
cargo build --quiet --locked --release --package xtask --target x86_64-unknown-linux-musl
cp "$target/synordel/system.img" LICENSE CHANGELOG.md "$out/$name/"
install -m 755 "$target/x86_64-unknown-linux-musl/release/xtask" "$out/$name/machine"
python3 scripts/third-party.py >"$out/$name/THIRD-PARTY.txt"

cat >"$out/$name/start.sh" <<'EOF'
#!/bin/sh
# Starts Synordel in a window. Your objects are kept in the folder "data".
# Start with "--ephemeral" to try it without keeping anything.
here=$(cd "$(dirname "$0")" && pwd)
if ! command -v qemu-system-x86_64 >/dev/null; then
    echo "QEMU is missing. Fedora: sudo dnf install qemu-system-x86 edk2-ovmf"
    echo "Debian, Ubuntu: sudo apt install qemu-system-x86 qemu-system-gui ovmf"
    exit 1
fi
SYNORDEL_VM_DIR="$here/data" exec "$here/machine" run --image "$here/system.img" "$@"
EOF
chmod 755 "$out/$name/start.sh"
cat >"$out/$name/README.txt" <<EOF
Synordel $version

Deutsch: Entpacken, dann ./start.sh ausführen. Du brauchst einen Linux-PC mit
KVM, QEMU und OVMF. Deine Objekte bleiben im Ordner "data". Zum Aktualisieren
den Ordner "data" in die neue Version verschieben.

English: Unpack, then run ./start.sh. You need a Linux PC with KVM, QEMU and
OVMF. Your objects are kept in the folder "data". To update, move the folder
"data" to the new version.

Strg+Leertaste / Ctrl+Space: say what you want.
https://github.com/naturelle137/SYNORDEL
Synordel: EUPL-1.2 (LICENSE). Software and fonts of others: THIRD-PARTY.txt
EOF

tar --create --gzip --owner=0 --group=0 --file "$out/$name-linux-x86_64.tar.gz" \
    --directory "$out" "$name"
(cd "$out" && sha256sum "$name-linux-x86_64.tar.gz" >SHA256SUMS)
printf '%s\n' "$notes" >"$out/notes.md"
ls -l "$out"
