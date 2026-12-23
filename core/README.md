# Synordel Core

The microkernel: objects, capabilities, memory, scheduling, IPC, interrupts.
Everything else is a component. Binary interface: `abi/`.

## Build

```sh
cargo build -p synordel-core --release --target x86_64-unknown-none
# → $CARGO_TARGET_DIR/x86_64-unknown-none/release/synordel-core   (ELF64, ET_EXEC)
```

No `RUSTFLAGS`, no `build-std`: `build.rs` passes the linker script. The image
is linked at `KERNEL_BASE` with three `PT_LOAD` segments (R-X, R--, RW-, page
aligned; `p_memsz > p_filesz` in the last one). `p_paddr` is meaningless, the
loader chooses the physical place. Entry: `e_entry`, `extern "C" fn(rdi =
*const BootInfo)` according to `abi/src/boot.rs`.

Test component (static PIE, acts as `component/init`):

```sh
cargo build -p synordel-abi-test --release --target x86_64-unknown-none
```

## Virtual machine

```text
-machine q35 -accel kvm -cpu host,migratable=off -smp 4 -m 2G
-serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

`migratable=off` passes the invariant TSC through. Without it Core runs in a
virtual machine with a warning; on real hardware it refuses to start.

## Command line

| Word | Effect |
|---|---|
| `core-selftest` | run the in-kernel tests, one serial line each, then exit |
| `test` | when `init` ends, leave QEMU through `isa-debug-exit` |

Exit value written to port `0xf4`: `0x10` success (QEMU exit status 33),
`0x11` failure (status 35). A kernel panic with one of the words present also
leaves with `0x11`.
