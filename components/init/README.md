# Component manager

The first component. It reads the manifest (`system/system.toml`, compiled
into the bundle) and is the only one that creates domains and hands out
capabilities. Contracts: `startup.sidl` (its line to each component),
`components.sidl` (for the desktop), `manifest.sidl`.

## Behaviour

- **Start:** all `autostart` components at once. Others start when a client
  connects or the user launches them. Nobody waits for an order in the
  manifest: `Host.connect` waits until the provider is `ready`. Components that
  need each other get their connections before they are ready.
- **Grants:** exactly those of the manifest. A request for anything else is
  `NotGranted` and a line in the log. Authorities are restricted to the listed
  bits.
- **Instances:** a service has one, an application one for each launch, a
  driver one for each matching PCI function. The number of an instance stays
  the same when it restarts.
- **Failure** of a component with `restart = "always"`: started again, the
  first time at once, then after 50 ms, 100 ms, … up to 5 s. After 30 s the
  count begins anew. After seven repetitions it is `Failed`; connecting to it
  is `Unavailable` until `Components.restart`. An end on request does not count.
- **Drivers** end with the bus service: their capability came from it. They run
  on until the new bus service has stopped all devices, so that no device
  writes to memory that is used by others already.
- **Documents:** the object chosen at launch is opened in the object store to
  read it, and to change it only if the grant has the right `write`.
  `Host.connect("document")` opens it again.
- **Shutdown:** `terminate` to all, those without dependants first; two seconds
  for each, then by force; then power off.
- **Log:** `synordel: ready <component>`, `synordel: all components started
  after … ms`, `synordel: power off` are read by tests.

## Command line

| Word | Effect |
|---|---|
| `lang=en` | texts of `Components` in English for clients that have not chosen |
| `test=system` | run the component `testsuite`, end with its result (test images) |
| `key-repeat-floor=MS` | a held key repeats only after this long, whatever the settings say; every component gets `keys.repeat_floor`. For machines that scripts type into |

## Tests

`cargo test -p synordel-init` runs the manager with components that are tasks
of the test (`tests/common`). The real one is tested by
`cargo xtask test system`.
