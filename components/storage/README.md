# Storage service

Serves `contracts/storage.sidl` with the engine of `lib/store` on the first
disk that has a partition of type `SYNORDEL_STORE`.

## Which store

1. A store on any disk is used.
2. Otherwise an empty partition of our type is formatted. Empty means: the
   first MiB and the last 128 KiB are zero (or only a part of the first
   superblock or its copy is there: a formatting was interrupted).
3. Otherwise, also if one of the disks has a store that cannot be read, the
   objects live in memory (64 MiB). `ObjectStore.medium` says why; the user has
   to be told, because everything is lost when the machine goes off.

Nothing else is ever written: a damaged partition table, a foreign or newer
store stay as they are. The backup table is used if the first one is damaged.

## Failures

| What | Effect |
|---|---|
| Loss of power | Every change that was answered is there, all others completely or not at all |
| Driver ends | Requests wait for the next driver (up to 20 s) and go on; clients notice nothing but the pause |
| A superblock sector cannot be read | The store opens from the other place with nothing missing, or not at all (`Failed`); `medium` reports `BadSector`, `ReadOnly` if the sector takes no writes either |
| Disk reports an error | The request fails with `Device`, the store is mounted again. A change that failed this way may have taken effect: ask for `info` before trying again |
| Service ends | Clients connect again (`startup.service`), capabilities on objects and open transactions are gone |
| Disk full | `NoSpace`; moving to Recovery and erasing still work |
| A client does not read its events | It gets one event with an `id` of zeros later: everything may have changed |

Writes are answered to the engine as soon as they are in memory shared with the
driver; its flushes wait for them (`src/disk.rs`).

The driver gives a new instance no buffer before the writes of the one before
are finished, and mounting flushes, so an end at any moment costs nothing that
was answered.

`Transaction` and `undo` return tokens, the last 1000 of them can be used.
Other changes and transactions of origin `System` return none and are not
recorded, so drafts of an editor and the places of windows push out no token of
an action.

## What a client can take

The store pays for nothing a client may keep: content goes into memory the
client supplies (`content_into`; `content` is retired). Per component (limits
in `src/vault.rs`): 64 connections to transactions, 16 MiB of uncommitted
changes, 512 connections to objects, 4 states held for `query_at`. Four
transfers of content run at a time, one per connection to an object.

Garbage is collected in steps of a few milliseconds after two seconds without
requests, at the latest after a minute.

## First objects

`src/welcome.rs`, texts in `welcome/<language>/`, pictures drawn by `build.rs`.
The language is that of the boot (`lang=en`, otherwise German).

## Tests

`cargo test -p synordel-storage`: a disk in memory whose driver ends, fails and
loses power. `cargo xtask test storage`: losses of power in the machine.
`cargo xtask test system`: driver and service end under load, measurements.
A disk image can be examined with `storectl` (`lib/store/examples`), option
`--offset 1M`.
