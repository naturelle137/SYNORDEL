# Application kit

Between an interface written with `lib/ui` and the system: window, fonts,
clipboard, services, and the parts all applications share. How to write the
interface itself: `docs/ui-guide.md`.

## An application

```rust,ignore
// src/main.rs
#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_appkit::Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "note".into();
        kit.options.size = (900, 620);
        synordel_note::Notes::new(kit)
    })
    .await
}
```

`run` opens the window, runs the `App` and returns when it closes. The request
of the component manager to finish arrives as `App::close_requested`, like the
button of the window: save there. Nothing has to be done for a restart of the
compositor; the window comes back with its content, the one in front again there.

In `system/system.toml` every application has these grants besides its own:

```toml
[[component.grant]]
name = "compositor"
kind = "service"
provider = "compositor"
contract = "synordel.desktop.Compositor"
description = { de = "Fenster anzeigen", en = "Show windows" }

[[component.grant]]                  # and the others of `appkit::FONTS`
name = "font/inter-regular"
kind = "bundle"
provider = "font/inter-regular"
description = { de = "Schriften lesen", en = "Read fonts" }
```

Memory: 4 bytes for each pixel of the window, about 6 MiB for the interface.
`64 MiB` is enough for a window on a 4K display.

## Services

`kit.link::<ObjectStore>("storage")` is a connection that is opened again after
the service has restarted. Keep it in the application.

- `link.follow(|client, sender| async { … })` is a task for `App::start`: it
  runs with every new connection, loads the state and then follows the events.
  Subscribe before loading, so that no change is lost.
- `link.call(|client| async { … })` for a single request; repeats it once after
  a restart, so not for changes that would then happen twice. For those take
  `link.client().await`.
- While a service is away the view says so in one line. Two lines of code:

```rust,ignore
fn start(&mut self, _: &Cx) -> Task<Message> {
    self.connections.watch(Message::Connections)          // nothing to do in `update`
}
fn view(&self, cx: &Cx) -> Element<Message> {
    col![content.grow(1)].push_some(self.connections.notice(cx.locale)).into()
}
```

`kit.document()` is the object the user has opened the application with.
`kit.window()` changes subtitle and object of the window while it runs.

## Shared parts

| Purpose | Functions |
|---|---|
| Objects | `glyph`, `kind_name`, `relation_name`, `branch_name`, `object_name`, `object_row` |
| Actions | `follow_actions`, `object_menu`, `ActionPrompt` (asks for missing parameters), `invoke`, `preview`, `undo`, `outcome_toast` (with "Undo"), `effect_badge` |
| Errors | `error.explain(cx.locale)`: a sentence for the user |
| Values | `values::{show, parse, parse_time, object_id, kind_matches}` |
| Version | `about` |

## Parts of the desktop

The shell makes one `Kit::new(startup)` and runs several views on layers:
`join(run_layer(&kit, &bar, Bar::new()), run_layer(&kit, &intent, …))`. A
`LayerHandle` shows, hides and resizes its layer and restores that after a
restart of the compositor. `bar.after(&other)` keeps the order of the edges,
`layer.shown()` waits for the first picture, `run_popup` opens a small view
beside a layer.

## Tests

`testing::Desktop` (feature `testing`, dev-dependency) is an emulated
compositor: it runs the whole component with the emulated kernel, plays input
and gives pictures. Tests of the interface alone are faster with
`synordel_ui::testing::Stage`.
