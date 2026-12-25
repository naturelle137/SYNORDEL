# System

Application id `monitor`. Samples `Components` and the kernel statistics every
second and 20 ms after each event; the network every second, the store every
four seconds.

| File | Content |
|---|---|
| `src/source.rs` | the only part that knows the services (`Source`) |
| `src/model.rs` | rates and histories from two samples, incidents |
| `src/graph.rs` | who uses whom, from the grant on `system/manifest` |
| `src/view/` | components, access, performance, log, network |

- Ending a component is `Components.terminate`: like a crash. Applications are
  ended after a question. The sentence afterwards contains the measured time
  until the component was ready again.
- Restarts without the user are reported from the counter `restarts`.
- Network: `NetworkActivity` to look, `NetworkControl` to end a connection and
  to take access away or give it back. Launched with `page=network` it starts
  there; `NetworkControl.show` turns a running one (action `network.show`).
- Keys: Ctrl+1 … Ctrl+5 views, letters find a component, Ctrl+E ends,
  Ctrl+R restarts, Ctrl+F searches the log.
- `storage` is the whole `ObjectStore` contract although only `stats` and
  `medium` are used: there is no smaller contract.

Tests: `tests/view.rs` with a played system, pictures in `build/monitor`; in
the machine `tests/system/apps.steps`, `network-monitor.steps`.
