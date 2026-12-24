# Object store: on-disk format

Format version **1**. Code: `lib/store`. All integers are little endian
unless noted; `uint` is LEB128, `bytes`/`str` a `uint` length plus data.

## Principles

- Blocks of 4 KiB. A transaction writes only to blocks that no committed
  generation refers to, then writes one superblock. That write is the commit.
- Every block is reached through a reference that carries its checksum, so
  torn, lost, misplaced or outdated blocks are noticed when they are read.
- Mounting reads the superblocks, flushes and writes them again. Nothing is
  scanned or replayed; there is no "clean" flag and no unmount.

## Layout

| Blocks | Content |
|---|---|
| 0, 16 | superblock slots A and B |
| 8, 24 | copies of A and B; the rest up to 31 is reserved |
| 32 … | space map, all levels, two places per map page |
| behind it | tree pages and chunks, mixed |

The capacity is fixed when formatting: 1 MiB at least, below 2^48 blocks.

## Commit

1. Tree pages to free blocks, changed map pages to their unused place.
   Chunks were written earlier, also to free blocks.
2. Flush.
3. Superblock of generation *n* to slot *n* mod 2 and to its copy.
4. Flush. Now the commit is reported.

Blocks freed by generation *n* are reused by *n* + 1 at the earliest, so the
older superblock stays valid until the newer one is durable. After a crash the
valid superblock with the highest generation counts. If the newest superblock
was torn, that is the generation before; whatever the unfinished commit wrote
lies in blocks that generation calls free.

A commit cancelled or failed between 3 and 4 has an unknown outcome. The
engine then refuses writes (`Device`) until the store is mounted again. The
device must have finished all earlier writes by then.

## Mounting

The valid superblock with the highest generation of the four places counts.

A slot that cannot be read is passed over only if its copy holds that
generation or the one before: a commit is reported after both are durable, so
nothing newer can have been there. Otherwise mounting fails (`Device`) and
writes nothing.

Before anything else is written:

1. Places that cannot be read are zeroed and flushed, so that what they hold
   cannot come back after its blocks are reused.
2. The superblock in use goes to its copy, flush, then to its slot, flush. A
   flush alone is not trusted: a host may have dropped the dirty pages of an
   earlier failed one and still answer reads from its cache.
3. The copy of the other slot is written if it is missing.

If that fails the store is mounted read-only (`Condition::ReadOnly`).

## Superblock

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | magic `SYNSTORE` |
| 8 | 4 | format version |
| 12 | 4 | incompatible features; unknown bits = do not mount |
| 16 | 4 | compatible features; unknown bits may be ignored. 1: written with its copy |
| 20 | 4 | number of map entries |
| 24 | 16 | UUID |
| 40 | 64 | label, UTF-8, padded with zeros |
| 104 | 8 × 10 | capacity in blocks, generation, time of the commit (ns since 1970, signed), objects, versions, chunks, deduplicated bytes, newest snapshot (0 = none), last upload number, undo records |
| 184 | 24 | root of the tree: page reference, address 0 = empty |
| 256 | 24 × n | top level of the space map, n ≤ 128 |
| 4064 | 32 | BLAKE3 of bytes 0–4063 |

Magic, version and checksum keep their places in every version.

A **page reference** is `address u64` and the first 16 bytes of the BLAKE3
hash of the block.

## Space map

Level 0 has one bit per block (1 = used), one page per group of 32768 blocks
(128 MiB). Pages of the levels above hold 170 entries for pages of the level
below. Levels are added until the top one has at most 128 entries; those are
in the superblock. Page *i* of a level lies at `start + 2 i + side`; levels
follow each other from block 32 on.

Entry, 24 bytes: `checksum [16]`, `free blocks u32`, `side u8`, 3 × 0. Side 2
means "never written": the page is computed (all free except the areas before
the data and behind the capacity). That makes formatting independent of size.

An extent never crosses a group.

## Tree

One B+ tree holds all records, ordered by key bytes. Page:

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `SYNT` |
| 4 | 1 | level, 0 = leaf |
| 5 | 1 | length of the common key prefix |
| 6 | 2 | number of cells |
| 8 | 8 | generation that wrote the page |
| 16 | 8 | reserved |
| 24 | | prefix, then `u16` offsets of the cells |
| … end | | cells: key length `u8`, value length `u16`, key without prefix, value |

Values of inner pages are page references. The key of the first cell of an
inner page is not stored; it means "below everything". Keys have at most 255
bytes, values 1024. Longer records are cut into pieces of 1000 bytes under
keys ending in a big-endian `u16`; the first piece shorter than that is the
last one ("long record").

### Records

`oid` = 16, `vid` = 32, `hash` = 32 bytes. Integers in keys are big endian.

| Table | Key after the table byte | Value |
|---|---|---|
| 01 object | oid, piece | recovery `u8`, modified `i64`, created `i64`, last changed in generation `uint`, size `uint`, head vid, versions `uint`, branch `str`, kind `str`, name `str`, properties |
| 02 version | oid, vid, piece | parents (count, vids), generation `uint`, time `i64`, origin `u8`, author, message, branch `str`, content |
| 03 branch | oid, name | vid |
| 04 relation | source, kind length `u8`, kind, target | origin `u8`, confidence `u8`, time `i64` |
| 05 reverse | target, kind length, kind, source | – |
| 06 chunk | hash | references, length, content bytes below (`uint` each), level `u8`, damaged `u8`, generation `uint`, extents (count; start, blocks) |
| 07 kind | kind, 0, oid | – |
| 08 recent | inverted modification time `u64`, oid | – |
| 09 term | term | – |
| 0a posting | 0 = in the name or 1 = only elsewhere, term, 0, oid | `u8`: 1 name, 2 property, 4 content |
| 0b terms of | oid, piece | count; term `str`, places `u8` |
| 0c snapshot | generation `u64` | deleted `u8`, time `i64`, root reference, name `str` |
| 0d dead | snapshot `u64`, generation `u64`, number `u32` | extents: start, blocks, birth (`uint` each) |
| 0e undo | token `u64`, piece | undo entries |
| 0f upload | number `u64`, part `u32`, piece | hashes |
| 10 erased | oid | – |
| 11 orphan | hash | – |

Properties: count, then name `str` and value. Value: tag `u8` in the order of
`common.sidl`, then the data. Origin: order of `common.sidl`.

A **vid** is BLAKE3(oid, version record), so it covers content, circumstances
and, through the parents, the whole history.

## Content

- Up to 2048 bytes: tag 0 and the bytes, inside the version record.
- Otherwise tag 1, root hash, level `u8`, size `uint`. Level 0: a single chunk.
  Level *n*: a node listing chunks of level *n* − 1.

Data is cut by content (FastCDC; 16 KiB minimum, 64 KiB average, 256 KiB
maximum) and named by BLAKE3(data). A node is `level u8`, count, and per child
hash and content bytes; it ends after a child whose hash starts with seven
zero bits (16 to 512 children) and is named by BLAKE3 keyed with
`synordel store: list of chunks 1`. So equal content has equal roots, and
versions that differ in one place share everything else.

Chunks start at block boundaries and are padded with zeros. If there is no
contiguous space they consist of several extents. References are counted from
versions, nodes and uploads; a chunk with none is freed.

## Snapshots

A snapshot is the root of an older generation. A block that is no longer
needed becomes free if it is younger than the newest snapshot, otherwise a
`dead` record of that snapshot remembers it. When a snapshot is deleted, its
dead blocks younger than the snapshot before are freed, the others handed to
that one. Erased objects remain in snapshots taken before.

## Garbage collection

Waiting work is itself recorded: `erased`, `orphan`, deleted `snapshot`,
`upload` of a writer that no longer exists. `gc_step` does a bounded amount in
one normal transaction. `compact_step` rewrites chunks with several extents
where a contiguous run is available, unless a snapshot holds them anyway.

A share of the capacity (1/32, 48 to 16384 blocks) is reserved for operations
that free space: moving to Recovery, removing relations, erasing, deleting
snapshots, collecting. While snapshots exist these can use up the reserve,
because the snapshots keep the old metadata; deleting a snapshot helps.

## Memory

| Use | Bound (default) |
|---|---|
| tree pages | `Options::cached_pages` × 4 KiB (16 MiB) |
| content chunks | `Options::cached_content` (8 MiB) |
| pages changed by a transaction | `Options::max_transaction_pages` × 4 KiB (64 MiB), then `TooLarge` |
| space map | 256 pages (1 MiB), a few bytes per group of 128 MiB |
| upload | 512 KiB buffer, about 2048 chunk descriptions (300 KiB) |
| blocks freed but visible to an open view | 16 bytes per extent |

Results of a query are as large as asked for; use `limit`. A text search keeps
24 bytes per matching object. `check` needs memory in proportion to the store
and is meant for tools.

## Versions and migration

- Additions that older code may ignore set a *compatible* feature bit, others
  an *incompatible* one. Changes to existing records raise the format version.
- Code that knows version *n* opens *n* and everything older, never newer
  stores (`Unsupported`); it never "repairs" by formatting.
- A migration runs at mount as ordinary transactions: new records first, the
  version in the superblock with the last one. A crash in between leaves a
  store of the old version. A snapshot is taken before, so that the state
  before the migration can be read until it is deleted.
- Every version bump comes with an image of the older version as test data and
  a test that migrates it.
- The gear table of the chunker and the folding of the search index are not
  needed to read a store. Changing them costs deduplication or requires the
  index to be rebuilt.

## Tools

`cargo run -p synordel-store --example storectl -- <image> [--offset N] …`
creates, fills, inspects and checks images; see its header.
