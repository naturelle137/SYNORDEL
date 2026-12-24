# Synordel Core

The microkernel: objects, capabilities, memory, scheduling, IPC, interrupts.
Everything else is a component. Binary interface: `abi/`.

| Path | Content |
|---|---|
| `src/main.rs`, `init.rs`, `elf.rs` | start, first component, its end |
| `src/arch/` | processor, traps, system call entry, APIC, ACPI, clocks, start of other processors |
| `src/mm/` | frames (buddy), heap (slabs), page tables, address spaces, memory objects, TLB |
| `src/object/` | objects, handles, leases, channels, ports, … |
| `src/sched/` | threads, run queues, budgets, waiting, timer queues |
| `src/syscall/` | one function per system call: checks, then the object's operation |
| `src/selftest/` | tests that run in the kernel |
| `tests/abi-test/` | ring 3 program that exercises every system call |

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

## Tests

```sh
cargo xtask test core    # command line `core-selftest`: allocators, mappings, IPC, scheduling
cargo xtask test abi     # abi-test in the place of init: every system call, faults, stress
```

`cargo xtask test abi` builds `synordel-abi-test` for the component target; it
also builds for `x86_64-unknown-none`. With `only=<name>` on the command line
it runs a single test, with `power-off` it switches the machine off through
ACPI at the end. After the tests it prints `bench <name> <number> ns` lines.

Measured in the reference machine (KVM, i9-10900K, busy host, best series):
null call 40 ns, message written and read 0.4 µs, `channel_call` round trip
1.9 µs on one processor and 3.5 µs between two, context switch 0.2 µs, first
touch of a page 0.9 µs, map and unmap 0.9 µs.

## Virtual machine

`-machine q35 -accel kvm -cpu host,migratable=no,+invtsc
-device isa-debug-exit,iobase=0xf4,iosize=0x04`

`+invtsc` passes the invariant TSC through. Without it Core runs in a virtual
machine with a warning; on real hardware it refuses to start.

## Command line

| Word | Effect |
|---|---|
| `core-selftest` | run the in-kernel tests, one serial line each, then exit |
| `core-crash=stack\|read\|write\|panic` | fail on purpose, to look at the report |
| contains `test` | when `init` ends or the kernel panics, leave QEMU |

Exit value written to port `0xf4`: `0x10` success (QEMU exit status 33),
`0x11` failure (status 35).

## Reading a panic

The report goes to the serial port and the screen. `calls:` lists words on the
stack that point behind call instructions (some may be stale):

```sh
llvm-addr2line -Cfipe target/x86_64-unknown-none/release/synordel-core 0xffffffff80012345
```

## Rights

Every call needs an existing handle of the right type and then these rights.
A revoked handle fails with `Revoked`; only closing it and `object_unwatch`
still work.

| Call | Right |
|---|---|
| `handle_duplicate`, `handle_lease`, `authority_restrict`, `memory_slice` | DUPLICATE |
| handles in a message, startup channel | TRANSFER |
| `handle_inspect`, use of an authority | none (the authority's bits count) |
| `object_info` of a domain or memory | INSPECT |
| `object_wait`, `object_watch` (object) | WAIT |
| `object_watch`, `object_unwatch` (port), `port_queue` | WRITE |
| `port_wait` | READ |
| `object_signal` | SIGNAL |
| `lease_revoke`, `domain_start`, `domain_kill`, `thread_create`, `thread_start`, `thread_set_profile` | MANAGE |
| `memory_map`, `_unmap`, `_protect` (domain) | MAP |
| `memory_map` (memory) | MAP and READ, WRITE, EXECUTE as mapped; later `memory_protect` cannot exceed them |
| `memory_read`, `channel_read`, `io_port_read` | READ |
| `memory_write`, `channel_write`, `io_port_write`, `timer_set`, `timer_cancel`, `interrupt_ack` | WRITE |
| `channel_call` | READ and WRITE |

New objects come with all rights, except: device and DMA memory and the
framebuffer without EXECUTE, the bundle of `init` without WRITE.

## Behaviour beyond the interface comments

- **Time:** a wait whose deadline passes returns `TimedOut`, also with
  deadline 0. `channel_read` never waits and returns `Empty`.
- **Threads** start like called functions: `rsp = stack_top - 8`, so an
  `extern "C" fn` is a valid entry point. `stack_top` must be a multiple of 16.
  All other registers are zero. When the last thread ends the domain exits with 0.
- **Domains:** `TERMINATED` is signalled after handles, mappings and threads
  are gone. The exit code of a faulted domain is the exception number.
- **Memory** sizes are rounded up to pages. It stays charged to the domain that
  created it, whoever holds it. Page tables, kernel stacks, mappings, the frame
  list of each 2 MiB of lazy memory, lease nodes, queued messages with their
  handles, and the watches and packets of a port count too. Small objects do
  not: the number of handles bounds them, and emptied queues and observer lists
  give their room back. First touch beyond
  the budget is a fault ("out of memory").
- **Mappings:** automatic placement leaves an unmapped page on both sides.
  `FIXED` over an existing mapping: `Exists`. `memory_protect` needs a range
  without holes, `memory_unmap` does not (`NotFound` if it was empty). WRITE or
  EXECUTE without READ is `Invalid`; flags 0 hide the range. A range that
  begins or ends within a mapping divides it, which can fail with `NoMemory`
  before anything has changed. A domain has at most 65536 mappings (`Full`).
- **Leases:** everything obtained through a leased handle (copies, slices,
  created objects) ends with the lease. When `lease_revoke` returns, nobody can
  use the memory any more: mappings are gone, also one that was just being
  made (one shootdown per address space), and a `memory_read` or `memory_write`
  in progress has ended with `Revoked`. Waits and calls in progress return
  `Revoked`; a watch delivers a packet with `signals::REVOKED`. No
  `channel_write`, `port_queue`, `object_signal`, `timer_set`, `timer_cancel`,
  `interrupt_ack` or port access takes effect after the return. Calls that
  manage a domain or thread check once, at their start.
- **Watches** live by object and key: a second one is `Exists` until the packet
  of the first was delivered. Ports cannot be watched (`Unsupported`). At most
  1024 watches and waits per object (`Full`), but each domain has 16 whatever
  others have taken.
- **Channels:** a message that would make a channel end hold itself, directly
  or over other queued ends, is refused with `Invalid`. The check gives up with
  `Full` after about 1300 queued messages and channel ends. An unread message
  whose destination buffer faults stays queued, unless this end has moved into
  a channel of that message meanwhile. `ReadInfo` may be 0.
- **`channel_call`:** one call per transaction and channel at a time
  (`Exists`). An answer that does not fit stays queued (`TooSmall`); one that
  comes too late arrives as an ordinary message. The thread that reads the
  request (or is known to serve the channel) inherits the caller's profile
  until the answer is written.
- **`futex_wait`** returns `BadState` if the word differs. Words in shared
  memory work between domains.
- **Interrupts** that arrive before the acknowledgement signal again after it,
  so a driver may be woken once more after it has served everything.
- **Timers:** the period is at least 50 µs, and all periodic timers of a domain
  together may expire 50 000 times a second (`Full`). SIGNALED stays set until
  the next `timer_set` or until `object_signal` clears it, which a periodic
  timer needs to show its next expiry.
- **Ceiling:** a domain created with `domain_flags::BACKGROUND` stays in
  `Background`: its threads start there and get no higher without `SCHEDULING`.
  Domains it creates inherit the ceiling. The program loader sets it for
  components of that class.
- **`Class::Deadline`:** 0.5 ms ≤ period ≤ 1 s. With its budget used up the
  thread competes as `Normal` with its priority until the next period. All
  budgets together may reserve 80 % of the processors (`Full`).
- **`log_write`** returns once the line is in memory. A thread of the kernel
  sends it to the serial port, which takes about a millisecond per line; the
  kernel's own lines are sent at once.
- **`log_read`:** the offset counts bytes since boot; `NotFound` with the oldest
  available offset as value if that part was overwritten (256 KiB are kept).
- **Extended state** is x87, SSE and AVX. AVX-512 is not enabled.

## Scheduling

Ranks: deadline threads (earliest period end first), then the classes with 16
priorities each. The higher rank runs, but a `Normal` or `Interactive` thread
kept waiting for 20 ms gets 2 ms of its processor, one such grant per processor
in 20 ms, shared by all who starve. `Background` has no such share, and threads
with a budget have their budget. Ranks above `Normal` with the default priority 8 need
the authority `SCHEDULING`. Round robin within a rank, 4 ms, only programmed
when somebody waits: no periodic tick. A woken thread stays on the processor of its
waker for up to 50 µs, because callers usually sleep right after waking the
server; then an idle processor takes it. Idle processors steal, and poll for
up to 50 µs before `hlt` while pauses are short. On KVM the time the host has
taken away does not count for slices, budgets and statistics.

## Locks

A `SpinLock` keeps interrupts off while held, so holding one means: not
interrupted, not preempted, not migrated. Never held across a user copy, a
sleep or a TLB shootdown. A `Mutex` sleeps; its holder may be preempted.
Interrupts are on in all other kernel code, which can be preempted anywhere.

Order, outermost first:

1. `Mutex`: regions of an address space
2. life of a domain → handle table
3. lease node → frame table of a memory object, channel topology and pair,
   port, timer object, run queue (operations held under their lease)
4. channel topology (only when channel ends are queued) → channel pair → answer
   of a call
5. lending of a call → inheritance of a thread
6. timer object, interrupt object → timer queue, vectors, I/O APIC
7. port → observers of an object (never two objects at once)
8. run queue; a second one only with `try_lock`
9. heap class → frames; log

Signals are changed under the lock of their object and announced after it is
released, so firing a watch never nests object locks.

## Known limits

- The kernel stays mapped while ring 3 runs. Processors that need separate
  page tables against Meltdown get a line in the log, not a protection.
- No IOMMU: a driver with the authority for DMA can reach all memory.
- No address space identifiers (PCID); a switch between domains flushes the
  TLB. 2 MiB pages only for contiguous and physical memory.
- A `Mutex` (page tables of one domain) lends the waiters' profiles to its
  holder, so `lease_revoke` does not wait behind middle ranks. A profile a
  waiter inherits while it already waits is not passed on.
- At most 64 processors, no NUMA placement, no hot plug, no suspend.
