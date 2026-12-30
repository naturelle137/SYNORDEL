# Exchange folder

Driver of `virtio-9p-pci`, component `exchange`: a folder of the host behind
`contracts/exchange.sidl`: `Exchange` reads, `ExchangeWriter` writes; only
`actions` is granted the writer. Grants: its device and the log.

| Module | Content |
|---|---|
| `device` | the queue of the device (`lib/virtio`), one request at a time |
| `p9` | 9P2000.L messages |
| `folder` | walking the folder; everything the host says is checked |
| `write` | staging under hidden names, then giving the names |
| `service` | the two contracts, listings in pages |

- Names with control or direction characters are listed with a problem and
  cannot be read. Names that begin with a dot are left out. Links and special
  files are never opened.
- At most 2000 files and 4 folders deep; `list` says when there are more.
- Writing: `stage` puts a file beside its place as `.synordel-part-…` and makes
  folders on the way; `publish` checks all places first and then links, or
  renames where `replace` was staged (or the host has no links). `discard`, or
  the end of the writer's connection, removes what is staged; the next listing
  removes what a power cut left behind.

Tests: `tests/folder.rs` against a 9P server that also answers wrongly;
`tests/system/import.steps` and `export.steps` against QEMU.
