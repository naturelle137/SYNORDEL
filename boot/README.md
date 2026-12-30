# Loader

UEFI application (`x86_64-unknown-uefi`) that brings one system generation
into memory, verifies it and enters Synordel Core. Hand-over contract:
`abi/src/boot.rs`. All decisions that do not need firmware (configuration,
ELF, memory map, page tables, splash drawing) are in the library part of the
crate and tested on the host: `cargo test -p synordel-boot --lib`.

## Files on the EFI system partition

```text
/EFI/BOOT/BOOTX64.EFI
/synordel/boot.conf
/synordel/gen-<n>/manifest.txt      sizes and BLAKE3 hashes
/synordel/gen-<n>/core.elf
/synordel/gen-<n>/system.bundle
```

`boot.conf`, always exactly 512 bytes (one sector, padded with newlines), so
that the loader and `components/update` rewrite it in place:

```text
default=2
fallback=1
tries=3
cmdline=lang=de video=1920x1080
```

- `tries` missing or `confirmed`: the default generation is known to work.
- `tries=n`: before each start the loader writes `n-1` back. At 0 it starts
  `fallback`. A generation confirms itself by setting `tries=confirmed`.
- If the default generation is missing or damaged, `fallback` starts at once.
- Without a fallback the default is always tried.

A new generation is written next to the running one, `boot.conf` last
(`lib/update/src/system.rs`). The loader itself is never replaced.

`manifest.txt`: first line `synordel-generation <n>`, then
`<name> <size> <blake3 hex>` for `core.elf` and `system.bundle`.

## State on entry to the kernel

- `rdi` = `BootInfo` in the physical map, entry = ELF entry point, called like
  an `extern "sysv64" fn(&'static BootInfo) -> !` (return address 0 on the
  stack, so back traces end there).
- Interrupts off, 128 KiB stack inside the physical map
  (`LOADER_RECLAIMABLE`), CR0.WP and EFER.NXE set, 4-level paging.
- GDT with selector 0x08 (64 bit code) and 0x10 (data) in `BOOT` memory; the
  IDT is empty: install one before anything can fault.
- **Physical map** (`PHYSICAL_MAP_BASE + physical`): all memory regions except
  `MMIO` and `RESERVED`, writable, NX, write-back, pages of 1 GiB, 2 MiB or
  4 KiB as they fit. Device registers and the framebuffer are *not* mapped
  (LAPIC, IOAPIC, HPET, ECAM): the kernel maps them with its own cache mode.
- **Kernel**: linked at or above `KERNEL_BASE`, `ET_EXEC`, page-aligned
  `PT_LOAD` segments, none writable and executable. 4 KiB pages with the
  rights of the segment, BSS zeroed. `kernel_base`/`kernel_size` are the
  physical range; it is contiguous and 2 MiB aligned:
  `physical = virtual - lowest segment address (rounded down to 2 MiB) + kernel_base`.
- The identity map contains only the page(s) of the jump code; drop it.
- Memory regions: sorted, disjoint, page aligned, neighbours of one kind
  merged. Memory of the boot services is `USABLE`. Page 0 is never `USABLE`.
  Memory below 1 MiB is not used by the loader (start code for processors).
- The kernel, `BootInfo`, regions, command line, bundle and page tables are
  `BOOT`.
- `command_line` = `cmdline` of `boot.conf`, at most 255 bytes.

## Serial port

The loader logs to COM1 (115200 8N1), every line starts with `loader: `.
The last one is `loader: entering core generation <n>`. A fatal problem is
`loader: error: <text>` plus an error screen.

## Conventions used by `cargo xtask test`

- Words of the command line and exit values: `core/README.md`.
- Result lines on serial (anywhere in a line, so log prefixes are fine):
  `test <name> ... ok`, `test <name> ... FAILED: <reason>`,
  `test <name> ... skipped: <reason>`.
- Measurements: `bench <name> <number> <unit>`.

## Splash

Ink `#101820`, mark in Blue `#397FCB` drawn from its geometry, wordmark in
Frost `#F4F7FA`, below it a 2 px progress line. Everything is centred
horizontally; with `H` = height of the screen:

| Element | Size | Position |
|---|---|---|
| mark | `m = H / 8` rounded down to a multiple of 4 | square, top at `H/2 - m` |
| wordmark | target width `2 m`, nearest available size, never scaled | top at `H/2 + m/4` |
| line | width `2 m`, height 2 | top at `H/2 + m` |

The line grows from left to right in Blue on `#2B3A49`. The loader fills the
first 30 %; whoever draws later (desktop) continues from there with the same
geometry (`splash::Layout`).

Wordmark file `brand/generated/splash.a8` (created by the graphics tool,
embedded by `boot/build.rs`, optional): one or more images back to back, each

```text
magic   [u8; 8]  "SYNALPH1"
width   u32 LE
height  u32 LE
alpha   width * height bytes, 8 bit coverage, rows top to bottom
```

Cropped to the ink of the letters. Useful widths: 160, 200, 270, 360, 520
(for 640 to 2160 lines).
