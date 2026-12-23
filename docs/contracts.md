# Contracts

Every interface between components is a contract in `contracts/*.sidl`. The
proc macro `synordel_idl::contract!("block.sidl")` turns one file into Rust
types, a client, a server trait and the dispatcher. Nobody writes message
bytes by hand.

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
error follows, 2.. = transport error). Then the fields in order: `string`/
`bytes`/`list` = `u32` count + data, `option` = `u8` + value, `enum` = `u32`,
`union` = `u32` tag + value, `bool` = `u8`. Handles go to the handle array.

Decoding never panics and never trusts a length: bounds, UTF-8, enum range,
handle count and trailing bytes are checked; a bad request closes the channel.

## Generated Rust (module named after the contract in snake case)

- `Client`: `async fn add(&self, amount: u64) -> Result<u64, CallError<CounterError>>`
  and the blocking twin `add_sync` (uses `channel_call`); `events()` stream.
- `trait Server { async fn add(&self, cx: &Context, amount: u64) -> Result<u64, CounterError>; … }`
  plus `serve(channel, server)`; `EventSender` for events.
- Host side (`std` tests): the same code over an in-memory transport.
