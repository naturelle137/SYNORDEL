# Component runtime

What every component is built on. Example: `components/hello`.

| Crate | Content |
|---|---|
| `lib/rt/sys` | system calls, owned handles, memory, executor, tasks, threads, time; emulated kernel for host tests |
| `lib/idl` (+ `compiler`, `lib/idl-macros`) | contracts: compiler, wire format, client and server core |
| `lib/contracts` | all system contracts as Rust modules |
| `lib/rt` | entry point, heap, log, `Startup`, `Service`, program loader, bundle reader, `testing` |
| `lib/rt/selftest` | boot test in the place of `init` |

## A component

```toml
[package]
name = "synordel-example"            # also the name of the program
[package.metadata.synordel]
name = "example"                     # bundle entry component/example
[dependencies]
synordel-rt.workspace = true
synordel-contracts.workspace = true
```

`src/lib.rs` holds the logic (`#![no_std]`), so host tests can run it;
`src/main.rs` starts it:

```rust
#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) {
    synordel_example::run(startup).await;
}
```

- **Grants:** `startup.take::<Memory>("name")` for capabilities,
  `startup.service::<ObjectStore>("storage")` for services (connects again
  after a restart), `startup.take_client::<DataObject>("document")` for a
  ready connection. `log` and `host` are taken by the runtime. Numbers that
  belong to a grant are arguments: `startup.number("framebuffer.width")`, all
  of them in `contracts/startup.sidl`.
- **Drivers as providers** have one instance for each device:
  `startup.instances("disk")`, then `startup.connect_instance(…)`; `connect`
  takes the first one that is ready.
- **Providing:** `startup.serve_clients(|client| …)` declares the component
  ready and serves until it has to finish. Clients call `startup.ready()`.
- **Waiting:** only through `exec`, `sync`, `time` and the futures of handles
  (`interrupt.wait()`, `event.wait()`, `channel.receive()`). `*_sync` calls and
  `*_blocking` functions stop the whole thread.
- **Compute work:** `thread::compute("name", || …).await`; a thread that has to
  wait runs its own `exec::block_on`.
- **Failure:** a panic is logged and ends the component with code 101; `init`
  restarts it. Memory is committed when it is allocated, so exceeding the
  memory limit is such a panic, not a fault. Stacks (256 KiB) end in a guard.
- **Shared memory:** `Mapping` slices are for memory with one writer at a time.
  Copy with `read_bytes` and check the copy if the other side is not trusted.

`init` receives `init::Boot` instead of `Startup` and starts programs with
`loader::start`.
