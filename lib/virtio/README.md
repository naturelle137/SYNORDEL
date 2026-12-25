# virtio

Virtio 1.x over PCI for drivers: `open` takes a `PciFunction`, finds the
capabilities, negotiates features and sets up split queues.

- A driver waits for the interrupt of the `Device`, never polls.
- Everything read from the device is checked; a broken device is an `Error`,
  no panic. `Transport::reset` before memory of a queue is given back.
- Only modern devices (`VERSION_1`).
- Changes of the device configuration raise a vector only for a driver that
  asks (`announce_config`).
