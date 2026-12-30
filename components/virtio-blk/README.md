# Virtio disk

Driver of `virtio-blk-pci`, component `virtio-blk`: one disk behind
`contracts/block.sidl`. Grants: its device and the log. In the reference
machine this is the system disk, and only `update` connects to it.

One request at a time on one queue (`lib/virtio`): updates are its only load.
A request without an answer within 30 s ends the driver, and the component
manager starts a new one. Buffers and contract: `lib/block`.

Tests: `tests/system/update.steps` against QEMU.
