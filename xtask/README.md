# xtask

Everything around building and running. `cargo xtask <command> --help` has
the details; outside of the distrobox put `scripts/dev` in front.

| Command | Purpose |
|---|---|
| `build` | loader, kernel, all components (release; `--debug`) |
| `lint` | clippy for the targets that are not the host |
| `image` | system disk `<target>/synordel/system.img`; `--previous OLD.img --generation 2` adds a fallback generation |
| `data FILE` | empty data disk, never overwrites |
| `run` | window with the current sources, data disk kept in `build/vm/` |
| `test [loader\|core\|abi\|system]` | boots in QEMU, summary in `<target>/synordel/test/summary.json` |
| `shot` | boots without a window, plays a script, saves PNG pictures and the serial log |
| `bench` | start times and measurements of the guest |

`<target>` is `CARGO_TARGET_DIR` or `target`. Two people or agents working in
parallel use different target directories; machines never share files.

```sh
cargo xtask shot -c 'wait-line "desktop ready"; key ctrl+space; type "Notiz"; settle; screenshot intent'
```

On an overloaded host OVMF can end in an endless loop before the loader
starts (reason: `FIRMWARE_LIMIT` in `src/session.rs`). Every command notices
this after a minute and starts the machine again; time limits of tests begin
with the first line of the loader.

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

## `system/system.toml`

Compiled into the bundle entry `system/manifest` (`contracts/manifest.sidl`).
Unknown fields, missing programs, providers and entries are errors.

```toml
version = "0.1.0"

[files]                                   # more bundle entries, path from the root
"font/inter-regular" = "brand/generated/fonts/inter-regular.ttf"

[[component]]
id = "note"
# program = "component/note"              # default component/<id>
label = { de = "Notiz", en = "Note" }
icon = "object"                           # default ""
application = true                        # default false
multiple = true                           # default false
opens = ["note"]                          # default []
provides = []                             # contracts, default []
class = "normal"                          # deadline interactive normal background
memory = "64 MiB"                         # KiB MiB GiB
restart = "never"                         # or always
autostart = false
# pci = { class = 1, subclass = 8, interface = 2 }      # drivers

[[component.grant]]
name = "storage"
kind = "service"                          # needs provider and contract
provider = "storage"
contract = "synordel.storage.ObjectStore"
description = { de = "Objekte lesen und ändern", en = "Read and change objects" }

[[component.grant]]
name = "log"
kind = "authority"                        # needs rights
rights = ["log"]                          # domains mmio io-ports interrupts dma scheduling
                                          # system-info power log log-read clock
```

Other kinds: `framebuffer`, `bundle` (needs `provider` = bundle entry),
`device` (only with `pci`), `document`, `boot-info`.

## System tests

Every file `tests/system/*.steps` is one boot of the complete system and a
script for `cargo xtask shot`; a step that fails is a failed test. Assert with
`wait-line`. Pictures land in `<target>/synordel/test/<name>/`. Lines of the
guest like `test <name> ... ok` or `test <name> ... FAILED: <reason>` are
counted as single tests.
