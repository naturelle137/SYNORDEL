# display-virtio

Driver of `virtio-vga` (virtio-gpu, 1af4:1050): `contracts/display.sidl` in the
size the host asks for, 640x480 to 3840x2160.

| Module | Content |
|---|---|
| `protocol` | commands of the device |
| `screen` | resources, scan-out and pointer over any `Gpu` |
| `device` | control and cursor queue, interrupt, configuration events |
| `service` | the contract |

- One DMA region holds the pixels of whichever resource is shown; a new size
  gets a new resource, which replaces the old one in one batch of commands.
- `display: mode WxH` is logged for every size; `scripts/synordel-vm` starts
  the next machine with the last one.
- `tests/screen.rs` runs it over a virtio-gpu in memory.
