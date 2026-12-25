# Intel HD Audio driver

Component `hda` for PCI class 4/3/0, one output stream at 48 kHz stereo, 16
bit. Provides `AudioOutput` (`contracts/audio.sidl`) to one owner; a new `open`
revokes the ring of the one before. The first codec with a path from a
converter to a speaker, line or headphone pin is set up; amplifiers stay at
0 dB.

The ring of 128 periods of 480 frames is the memory of the stream. What has been
played is zeroed, so an owner that falls behind is silent instead of repeating.
The stream stops when the connection of the owner ends.
