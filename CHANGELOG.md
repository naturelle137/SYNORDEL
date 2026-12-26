# Changelog

One section for each release, newest first; `.github/workflows/release.yml`
publishes it as release notes. Only what a user notices. For an update package
(`scripts/release.sh KEY`) a section also needs its German notes below
`### Deutsch`.

## Unreleased

- Synordel updates itself: put a package (a file ending in `.update`) into the
  exchange folder, then “About this system” shows what is new, installs it and
  restarts. A power cut at any moment leaves the old or the new version, and a
  version that does not reach the desktop three times gives way to the old one.
  Releases do not install packages yet; new versions come as a new package.
- The desktop follows the size of its window: resize or maximise the window of
  the virtual machine, or go full screen, and Synordel fills it, sharp at every
  size. Windows stay within reach when it gets smaller and go back to their
  places when it gets larger again. The next start has the size of the last one.
  The new size arrives about a second after you let go. `synordel-vm` now opens
  an SDL window, because the previous GTK window could not be made smaller.
- Type `@` in a note and choose an object: the note is linked with it. The link
  opens it (click or Alt+Enter) and follows when it is renamed, and every note
  lists under "Mentioned in" what refers to it. A note learns only about the
  objects you choose.
- Synordel is online. The bar shows the connection, with the machine's address
  and where the time comes from, and Configuration has a page "Netzwerk" with
  address, gateway, name server and a switch. Switched off, nothing leaves the
  machine. Needs a network card of the kind Intel 82574/82583 ("e1000e").
- The clock is set from the network, at the start and then hourly, by the time
  server `ptbtime1.ptb.de`. Without a network everything works as before.
- A program may only reach the addresses it has a permission for, each one
  named by server and port.
- The system monitor has a page "Netzwerk": for each program the hosts it may
  reach and has reached, how much was sent and received, and what was refused.
  You can end a connection there or take a program's network access away, also
  after a restart. Ask "wer war im Netz" to open it; the console knows `netz`
  and `verbindungen`.
- Goals understand conditions, in German and English: “all notes older than a
  week”, “everything except the pictures”, “the three largest objects”, “notes
  without a tag”, “pictures in Holiday that are not in Archive”.
- Such descriptions join with “and”: “move the three largest objects and the
  notes without a tag to Archive” is one move of both.
- A goal can change more than eight objects. The plan says how many and which
  condition, lists them on request, and one undo takes everything back.
- If part of a condition is not understood, nothing happens and Synordel says
  which part.
- Undo no longer stops halfway after a goal that created several objects.
- Make a tile on the desktop larger (drag its edge, Ctrl+Shift+arrows, or
  "Size" in its menu) and see what is in it: the text of a note, the picture,
  the first objects of a collection, or "3 of 9 done" with the open tasks.
  What you type in a note is on its tile right away.
- Pictures, texts and files from your PC become objects: put them into the
  folder `Synordel-Austausch`, which `synordel-vm` creates, and import them in
  the object space or by saying "importiere alle Bilder". What is there already
  is not made twice, and one undo takes an import back.
- Synordel can be heard: volume and mute in the bar, on the volume keys and in
  Configuration, also for each program. System sounds for a notice, a refusal
  and a finished task are off until you switch them on; you can listen to them
  first. Needs sound hardware of the kind "Intel HD Audio".
- A program that misbehaves can no longer bring the system to a standstill: one
  that computes without end leaves the services a share of the processor,
  background work stays in the background, and nothing lets it take much more
  memory than its limit.
- A damaged sector under one of the two entry points of the object store no
  longer hides your objects; Synordel tells you that the disk is failing.
- One program can no longer use up the object store, so that the others stop
  working.
- Lists stay complete while objects change.
- Closing a note while a change from elsewhere is added to it now closes it
  at once.
- A note no longer asks you to choose between a change and your own older
  text.
- While you decide between two versions of a note, what you type is saved
  again after a failed attempt, without another key press.

## 0.1.0

The first version you can look at and use: Synordel starts in a virtual
machine, up to a complete desktop.

**What you can do**

- **Work with objects** instead of files and folders. Contexts are your work
  areas; the desktop shows their objects and how they are related.
- **Write notes** that save themselves. Every version stays: look at an old
  one, bring it back, or continue it on a branch.
- **Say what you want** with Ctrl+Space, in German or English: "erstelle eine
  Notiz Bahnfahrt und lege sie in die Sammlung Urlaub". You see the plan first
  and can take back what is reversible. Erasing for good always asks.
- **Find things** by name, content, kind and relation in the object space.
- **Look inside**: the system monitor shows every component and what it may
  access. End a driver, and it comes back while you go on working.
- Use the console with typed objects and actions, look at PNG pictures, choose
  light or dark, German or English, 100 to 300 % size.

**Under the surface**

- Own microkernel in Rust: capabilities instead of an administrator account,
  revocable permissions, every driver and service isolated.
- Own object store: versions, transactions, checksums; survives a power cut at
  any moment.
- Goals are understood by fixed rules on your machine. There is no AI model in
  this version, and nothing is sent anywhere.

**What is missing**

- No network, no sound, no exchange of data with the host PC, no web browser.
- No login: whoever opens the window sees everything.
- Not tested on a real PC, only in QEMU. Do not trust it with data you cannot
  afford to lose.
