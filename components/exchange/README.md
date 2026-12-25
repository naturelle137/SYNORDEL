# Exchange folder

Driver of `virtio-9p-pci`, component `exchange`: a folder of the host behind
`contracts/exchange.sidl`, for reading only. Grants: its device and the log.

| Module | Content |
|---|---|
| `device` | the queue of the device (`lib/virtio`), one request at a time |
| `p9` | 9P2000.L messages |
| `folder` | walking the folder; everything the host says is checked |
| `service` | the contract, listings in pages |

- Names with control or direction characters are listed with a problem and
  cannot be read. Names that begin with a dot are left out. Links and special
  files are never opened.
- At most 2000 files and 4 folders deep; `list` says when there are more.

Tests: `tests/folder.rs` against a 9P server that also answers wrongly;
`tests/system/import.steps` against QEMU.
