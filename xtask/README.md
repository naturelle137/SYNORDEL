# xtask

Everything around building and running. `cargo xtask <command> --help` has
the details; outside of the distrobox put `scripts/dev` in front.

| Command | Purpose |
|---|---|
| `build` | loader, kernel, all components (release; `--debug`) |
| `lint` | clippy for the targets that are not the host |
| `image` | system disk `<target>/synordel/system.img`; `--previous OLD.img --generation 2` adds a fallback generation |
| `data FILE` | empty data disk, never overwrites |
| `run` | window with the current sources; disks kept in `build/vm/` (`SYNORDEL_VM_DIR`) |
| `test [SUITE [NAME…]]…` | boots in QEMU (loader, core, abi, storage, system; `test system notes` runs one script), summary in `<target>/synordel/test/summary.json` |
| `shot` | boots without a window, plays a script, saves PNG pictures and the serial log |
| `bench` | start times and measurements of the guest |

`<target>` is `CARGO_TARGET_DIR` or `target`. Two people or agents working in
parallel use different target directories; machines never share files.

```sh
cargo xtask shot -c 'wait-line "desktop ready"; key ctrl+space; type "Notiz"; settle; screenshot intent'
```

The window of `run` is SDL, GTK where QEMU has no SDL (`--display`). Only the
SDL window can be made smaller again: GTK with `zoom-to-fit=off` keeps the
size of the guest's picture as its minimum, and with scaling it would not take
the size asked for at the start. QEMU tells the guest about a new window size
after 1 s without a further one.

`--share DIR` (`run` and `shot`) lets the guest import the files of a folder;
it is left out if QEMU has no `virtio-9p-pci`. A script that begins with
`#! share` gets an empty one and fills it with `put` steps.

The machine has a `virtio-vga` (plain VGA if QEMU has none, or with
`#! plain-vga`). The step `resize WxH` changes the size of its window over the
VNC socket of the machine, as a viewer would, and fails if the desktop takes
more than 100 ms to have it, measured in the guest.

`--live` plays steps from standard input after the script: look at a picture,
decide, send the next line. Each line is answered with `ok` or `error: …`.

`tools/showcase.steps` takes the pictures that show what the system is like.

Pauses and time limits count the time the machine has had: waits of QEMU for a
processor of the host are taken off (`src/clock.rs`), so scripts pass on a busy
host, too, only later. The firmware can end in an endless loop there (reason:
`FIRMWARE_LIMIT` in `src/session.rs`). Every command notices this after a minute
and starts the machine again; time limits of tests begin with the first line of
the loader.

A late guest also sees the release of a key late and would repeat it. Scripted
machines therefore get `key-repeat-floor=10000`: `hold` repeats only when
longer than 10 s, `type` and `key` never.

KVM is used if `/dev/kvm` is accessible, else software emulation (`--accel`).
`OVMF_CODE` and `OVMF_VARS` override the search for the firmware.

## Components

A crate below `components/` belongs to the system if its `Cargo.toml` says

```toml
[package.metadata.synordel]
name = "nvme"        # bundle entry component/nvme
```

The program must have the name of the package. It is compiled for
`targets/x86_64-synordel.json`: static PIE, x86-64-v3 with AVX2, frame
pointers, no `#[thread_local]`, only `R_X86_64_RELATIVE` relocations, separate
page-aligned segments R, RX, RW. `cfg(target_os = "synordel")` tells it apart
from the host.

A crate for tests adds `test = true`: it is compiled only for test images.

## `system/system.toml`

With `system/components/*.toml` (one new component each, see the README there)
compiled into the bundle entry `system/manifest` (`contracts/manifest.sidl`).
The head of the file describes the format. Unknown fields, missing programs,
providers and entries are errors. `[files]` adds further bundle entries, path
from the root of the repository:

```toml
[files]
"font/inter-regular" = "brand/generated/fonts/inter-regular.ttf"
```

## System tests

`cargo xtask test system` first boots an image with the additional components
of `system/test.toml` and two more devices, with `test=system` on the command
line. `components/testsuite` tests the running system from inside (grants,
restarts, crashes, limits, drivers, speed) and switches the machine off. A
service or driver that needs its own test in the running system gets it there.

Then every file `tests/system/*.steps` is one boot of the complete system and a
script for `cargo xtask shot`; a step that fails is a failed test. Assert with
`wait-line` and `count`. Lines like `#! only init pci display`,
`#! with system/test-surfaces.toml` and `#! without demo-bad` at its beginning
change the components of the system.

Scripted machines have no network adapter. `#! network` plugs in one that leads
to a simulated network on the host (`tools/netpeer`: DHCP, a few names, an echo
on port 7, a time server); `#! network ahead=3600` sets that clock ahead. The
step `quiet 5s` fails if the machine sends a frame in that time. No test reaches
a real network. `run` uses QEMU's `user` network unless `--no-network`. Pictures land in `<target>/synordel/test/<name>/`. The scripts
run side by side, half as many machines as the host has processors and at most
three (`--jobs`); `speed` measures and gets the host for itself. Lines of the
guest like `test <name> ... ok` or `test <name> ... FAILED: <reason>` are
counted as single tests.

## Losses of power

`cargo xtask test storage` boots an image with the component of
`system/test-storage.toml`, which changes objects all the time and checks at
each start what is left. The machine is killed again and again with the same
data disk. As a killed QEMU loses no write that it has accepted, a second test
records all writes and flushes (`blklogwrites`), puts together the disk as it
could look at 80 moments, with only some of the sectors that were not flushed
yet, examines each with the engine and boots the last ones.
