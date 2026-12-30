# Architecture

Binding technical decisions. Source of the vision: `docs/concept/`
(target state, this file wins). Interfaces: `abi/` (kernel) and `contracts/` (services).

> Everything is an explicitly authorized, typed, owned and isolated resource.

## Principles and where they live

| Principle | Mechanism |
|---|---|
| Typed objects, capabilities, no ambient authority | kernel handle = object + type + rights; `Authority` objects instead of a root account; no global namespace, a component owns only its startup grants |
| Ownership, revocation | handles move through channels; `Lease` revokes a whole derivation tree including mappings |
| Isolation by default | every driver, service, application is its own domain with a memory limit |
| Memory safety by construction | Rust everywhere; `unsafe` only in `core/src/arch`, `core/src/mm`, `lib/rt`, drivers' register access, each block with a `SAFETY` comment; W^X, NX, SMEP, SMAP, guard pages, ASLR |
| Contract-based IPC | `contracts/*.sidl`, code generated at compile time |
| Asynchronous, queue based | channels and ports; one executor per component; block and display protocols are submission/completion |
| Zero copy | bulk data in `Memory` objects; programs, fonts mapped from the bundle |
| Latency first | scheduling classes with budgets, priority inheritance over `channel_call` |
| Data objects, versioned, transactional | `lib/store` + `storage` service; no paths, no folders as foundation |
| User intent is authority | choosing an object grants exactly that object (`document` grant) |
| Everything actionable is an API | `Actions`: desktop, console and agents call the same typed actions |
| Network by name | a grant of kind `network` names hosts and ports; `network` resolves them itself, there are no sockets |
| Network in sight | `network` counts and logs per component (bounded), ends connections and takes access away (`NetworkControl`, setting `network.blocked`) |
| Intelligence is not authority | interpreter proposes a plan, `actions` checks the mandate deterministically |
| Immutable, declarative system | one bundle per generation, `system/system.toml` is the desired state |
| Crash containment | `init` supervises; a driver or service restarts, clients reconnect |

## Layers

```text
applications   object-space · note · console · monitor · settings · …
desktop        shell (bars, intent overlay) · compositor (windows, input, cursor)
system         actions · intent · links · settings · storage · network · time ·
               audio (mixer) · playback · update
drivers        pci · nvme · virtio-blk · xhci (keyboard, pointer) · hda (sound) · display ·
               e1000e · exchange (virtio-9p) · display-virtio (virtio-gpu)
init           component manager: manifest → domains, grants, supervision
Synordel Core  objects · capabilities · memory · scheduling · IPC · interrupts
loader         UEFI: verifies the bundle, picks the generation, enters Core
```

Kernel mode contains only Synordel Core. The system works completely without
any model; intelligence is an additional layer.

## Hardware baseline

x86-64-v3 with NX, SMEP, SMAP, x2APIC or xAPIC, UEFI, ACPI, PCI Express, TSC
with invariant rate. NVMe for storage, xHCI for input, optionally an Intel
e1000e network adapter. No BIOS, no 32 bit.
Reference machine: QEMU q35 + OVMF + KVM (`scripts/vm`); data disk NVMe,
system disk virtio, which the firmware reads and `update` writes.

Devices of the virtual machine are virtio 1.x over PCI: `lib/virtio` has the
capabilities, the feature negotiation and the split queues every such driver
uses. A manifest binds them by vendor and device (`PciMatch`), because their
classes are those of real hardware.

## Display

`contracts/display.sidl` has two providers. `display-virtio` drives
`virtio-vga` (virtio-gpu 2D resources, hardware pointer) and follows the size
the host asks for. `display-gop` owns the framebuffer of the firmware, which
the same device carries, in one fixed mode. The compositor holds both and takes
the driver whenever it is there; without the device, or while its driver is
gone, it shows the desktop on the framebuffer. The bus service resets a virtio
function when its driver ends, so the framebuffer is on screen again. It does
not use a function reset for these: that would also reset the VGA part.

## Exchange with the host

`exchange` drives `virtio-9p-pci` (9P2000.L) and offers
`contracts/exchange.sidl`: list, read and write files of one folder of the host.
No path leaves the folder and symbolic links are not followed. It holds no grant
for the store. Files become objects and objects files only through the actions
`exchange.import` and `exchange.export`, so desktop, console and goals share one
way; only the action service holds the writing contract. Files get their names
after all of them are written; an existing one is replaced only with the user's
consent. A machine without the device has no `exchange`; the
object space and the action say so.

## Updates

A signed package from the exchange folder becomes a second generation on the
system disk; the loader counts the starts and goes back to the previous one
(`boot/README.md`, `components/update/README.md`). `update` holds the virtio
disks and no other; the shell confirms a start after its first frame.

## Toolchain

- Pinned nightly in `rust-toolchain.toml` (needed for `build-std`).
- Loader `x86_64-unknown-uefi`; kernel `x86_64-unknown-none` (soft float,
  code model kernel); components `targets/x86_64-synordel.json` (x86-64-v3
  incl. AVX2, static PIE, `build-std=core,alloc`). The kernel saves the full
  extended state of threads with XSAVE.
- `lib/*` crates are `no_std` + `alloc` and run their tests on the host.
- Third-party crates: only `no_std`, licence compatible with EUPL-1.2
  (MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0, Unlicense, CC0), listed in
  `docs/dependencies.md` with the reason. None inside `core/` except
  small, widely used ones.
- `cargo xtask <build|image|data|run|test|shot|lint|bench>`; everything a contributor or CI
  needs goes through it. `scripts/check.sh` is the gate.

## Disk layout

System disk (replaced by a new image, or written beside the running
generation by `update`): GPT, EFI system partition with
`/EFI/BOOT/BOOTX64.EFI` and `/synordel/gen-<n>/{core.elf,system.bundle}`.
`run` (and so `synordel-vm` and a release's `start.sh`) keeps the VM's system
disk, with what `update` installed, until the image it was made from changes;
then the image replaces it, also a newer installed version.
Data disk: GPT partition of type `SYNORDEL_STORE`
(`7d1f7a5e-5e0c-4d6b-9c57-53594e4f5244`), object store only. Losing the
system disk never loses user data.

## Languages

Code, comments, docs, commits: English. User interface: German and English
from the first day, every string through the catalogue; German is the
default of the reference VM. Brand names stay English.
