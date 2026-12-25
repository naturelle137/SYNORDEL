# Intel e1000e network driver

One 82574/82583 adapter (`8086:10d3`, `10f6`, `150c`; QEMU's `e1000e`),
offered as `synordel.device.Nic`. Its only client is `network`. Newer Intel
parts (I217, I219) are not claimed; on other hardware the driver stays idle and
answers `Unsupported`.

- Off until `set_enabled(true)`, and off again when the client goes: then the
  device neither sends nor receives.
- Legacy descriptors, 64 per ring, one MSI-X vector. A full send ring drops the
  frame.
- `tests/driver.rs` plays the adapter on the host, with implausible values.
