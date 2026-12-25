# Contracts

Every interface between components is a contract in `contracts/*.sidl`. The
proc macro `synordel_idl::contract!("block.sidl")` turns one file into Rust
types, a client, a server trait and the dispatcher. Nobody writes message
bytes by hand. The crate `synordel-contracts` expands every file once, one
module per file; components use its types. A new file also needs a line there.

## Language

```text
/// Documentation is carried into the generated code.
contract synordel.example.Counter version 1 {
    struct Info { name: string, value: u64, tags: list<string>, note: option<string> }
    enum Mode { Idle, Running }                  // u32, first variant 0
    union Value { None, Text(string), Pair(Info) }
    error CounterError { Overflow, Busy }        // enum used after `!`

    method info() -> Info;
    method add(amount: u64) -> u64 ! CounterError;
    method share(buffer: memory) -> (id: u32, peer: client<Counter>);
    oneway hint(mode: Mode);                     // no reply
    event changed(value: u64);                   // server → client
}
```

- A file may hold several contracts and top-level `struct`/`enum`/`union`
  shared by them. `use "common.sidl";` imports another file's types.
- Scalars: `bool u8 u16 u32 u64 i32 i64 f32 f64 string bytes`, `list<T>`,
  `option<T>`, fixed arrays `[u8; 32]`.
- Capabilities: `memory channel event domain thread port interrupt io_ports
  authority lease handle`, and typed ends `client<C>` / `server<C>`. They
  move with the message; the wire carries only their order.
- Several results use a named tuple; the generated client returns a struct.
- Methods, events and variants are numbered in file order. Append only; any
  other change raises `version`.

## Wire format

Little endian, packed. Header 16 bytes: `txid u32` (0 = event/oneway),
`ordinal u32` (method: 1.., event: 0x8000_0000 + 1..), `contract u32` (FNV-1a
of name and version), `status u32` (request 0; reply 0 = ok, 1 = declared
error follows, 2 = unknown method, 3 = result does not fit into a message). Then the fields in order: `string`/
`bytes`/`list` = `u32` count + data, `option` = `u8` + value, `enum` = `u32`,
`union` = `u32` tag + value, `bool` = `u8`. Handles go to the handle array.

Decoding never panics and never trusts a length: bounds, UTF-8, enum range,
nesting (32), handle count and trailing bytes are checked; a bad request closes
the channel. There is exactly one encoding per value. A single value without a
header is a message on startup channels (`wire::encode_message`) and a file or
bundle entry (`wire::to_bytes`).

## Generated Rust

For `contract synordel.storage.ObjectStore` in `storage.sidl`:

- `storage::ObjectStore`: marker type with `Contract::{NAME, VERSION, ID}`;
  `storage::ObjectInfo`, …: types of the file; `storage::object_store`: module
  with everything below and the types of the contract.
- Plain types are `Clone`, `PartialEq` and, without floats, `Eq + Ord + Hash`;
  small ones `Copy`; `Default` where the first variant or all fields allow it.
  Enums have `ALL`. Types with capabilities only move.
- `Client`: `async fn add(&self, amount: u64) -> Result<u64, CallError<CounterError>>`
  and the blocking twin `add_sync` (uses `channel_call`, stops the thread).
  Strings, lists and larger structs are borrowed. Oneway messages are plain
  functions. `events().next().await` yields the enum `Event`. Clones share the
  connection; dropping a call's future abandons the call.
- `trait Server { async fn add(&self, cx: &Context, amount: u64) -> Result<u64, CounterError>; … }`
  (without a declared error the bare result) and `serve(end, server)`. Up to 64
  requests of a connection run concurrently; each runs until it first waits
  before the next one starts. Accepted requests are finished even if the client
  is gone; one that waits for something else also waits for `cx.closed()`.
- `EventSender` (`cx.events`, `connection.events()`) sends events without
  waiting; `Subscribers` keeps the senders of all clients.
- `client<C>`/`server<C>` are `ClientEnd<C>` (`.into_client()`) and
  `ServerEnd<C>`; `counter::pair()` makes both.

The kernel objects behind this are emulated on the host
(`lib/rt/sys/src/raw/host.rs`), so services, clients and executors run
unchanged in `cargo test`; `synordel_rt::testing` starts whole components.

## Links in text

A link from a text object to another object, in any `text/*` object and in
everything that reads or writes one (notes, export, import):

```text
[Name](synordel:000102030405060708090a0b0c0d0e0f)
```

- Ordinary Markdown: any reader shows the name.
- The id is 32 lower-case hex digits. `Name` is the last known name of the
  target, at most 200 characters, without line breaks; `\`, `[` and `]` are
  escaped with `\`.
- Reading: `lib/contracts/src/link.rs`; writing and helpers:
  `lib/objects-ui/src/links.rs`. Show and quote a
  text with `links::plain`, never the source.
- **The id in a text is no right.** It grants nothing and reveals nothing, not
  even whether the object exists. What grants is the relation `mentions` from
  the text to the target, and `synordel.desktop.Links` makes it only for an
  object the user chose in its popup.

`Links` (component `links`) serves an application about the one object it was
started with (`synordel.system.Components.document`), never about ids it names:

| | |
|---|---|
| choice | popup of the service (`synordel.desktop.Chooser`); the answer is the one chosen object |
| grant | relation `mentions`, origin `Application`; ends when the text no longer holds the id (`present`), comes back with undo or a restored version while `links` runs |
| by hand | a `mentions` relation of another origin is never changed or removed |
| read | name, kind and state of granted targets (`mentions`); what mentions the object, with the sentence (`mentioned_by`); show one of both (`open`) |

The application gets no capability on a target.
