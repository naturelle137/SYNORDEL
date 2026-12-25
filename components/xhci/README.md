# USB input

Driver for one xHCI controller and the keyboards, mice and tablets at its root
ports. Client of `synordel.input.Sink`. No hubs, no other device classes. Of a
consumer control collection only mute and the volume keys are read.

- `hid`, `usb`: descriptors and reports, pure functions, tested on the host with
  descriptors of real devices and random damage. A device is known only by its
  report descriptor; without a usable one the boot protocol is the way out.
- `controller`, `device`: always start with a reset of the controller, so the
  state left by the firmware or a crashed driver does not matter.
- One task per root port: wait for a device, run it, release its keys, clean
  up. Memory of an unplugged device is used for the next one.
- The keyboard of QEMU is asked every 100 ms whether a key is still held: on a
  busy host the release comes late, and the key would be repeated.
- The driver knows no layout: it sends usages. Lights come back as the event
  `lights`.
- `tests/controller.rs` plays a controller and devices with every fault and checks
  what a real one would trip over; `tests/system/devices.steps`: plug, unplug, crash of
  the driver, crash of the compositor.
