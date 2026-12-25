# Sound mixer

Component `audio`, `contracts/audio.sidl`: `Audio` to be heard, `AudioControl`
for the volume (shell and Configuration). Deadline class `audio`. The one
client of `AudioOutput` (`components/hda`).

- A program writes 48 kHz stereo, 16 bit, into the ring of its stream; the
  mixer adds streams and system sounds, each at the volume of its component,
  then the master volume. Listed are the desktop, which plays
  the system sounds, and every component that has connected or has a volume. A sum that is too loud is turned down, never cut.
- Up to 1.3 s are queued in the device ring, so a stalled machine does not
  leave holes. A new sound or volume replaces what is queued from two periods
  (20 ms) after the frame being played.
- The device runs only while there is something to play, and 200 ms of silence
  after it.
- Volume, mute and the volume of each component are the settings `sound.volume`,
  `sound.muted` and `sound.volume.<component>`, written 0.7 s after the last
  change. A previewed system sound plays at the volume of the shell.
- Without a device `State.device` is false; a driver that ends is found again.
- System sounds are computed (`src/sounds.rs`), there are no sound files.
