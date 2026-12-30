# Update

Installs a new version from a file of the exchange folder and confirms a start
(`contracts/update.sidl`). Grants: the virtio disks (of which it uses the one
with a Synordel system; no grant leads to the data disk), the exchange folder,
the manifest (running version), `update/key` (trusted key), the number of the
started generation.

| Where | What |
|---|---|
| `lib/update/src/package.rs` | the format of a `.update` file and its signature |
| `lib/update/src/system.rs` | the order of writes, confirm and return |
| `lib/update/src/fat.rs` | the FAT32 of the system partition |

## Rules

- Only a newer version (`major.minor.patch`) that is signed with the trusted
  key and whole is installed. Refused: signature wrong or missing, older or
  equal, damaged.
- The loader, `/EFI/BOOT/BOOTX64.EFI`, is not replaced: it has no second copy.
  A version that needs a newer loader does not start and gives way.
- One version is kept besides the new one: the running one.
- The data disk is not part of an update. A version that changes the format of
  the store must keep the previous version able to read it, or an automatic
  return finds a store it cannot open.
- On a machine without a virtio system disk there is no update (NVMe system
  disks: with the installation on real hardware).

## Keys

Development images trust the public test key (`package::TEST_SEED`): it proves
nothing about the author. Release images (`cargo xtask image --release`) trust
no key and say that new versions come as a new package. `cargo xtask package`
makes packages; `scripts/release.sh KEY` as well.

## Tests

`cargo test -p synordel-update`: cuts at every write, failing writes, against a
file system made by `fatfs`. `tests/system/update.steps` and
`cargo xtask test update` in QEMU.
