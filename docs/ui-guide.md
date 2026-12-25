# Writing an application with `lib/ui`

An application is a model, a `view` that describes the interface for it, and
an `update` that changes it when a message arrives. The toolkit keeps scroll
positions, selections and focus, lays out, paints what changed and routes
input. Look and behaviour come from `docs/design.md`; nobody sets colours or
fonts by value.

```rust
use std::rc::Rc;
use synordel_ui::*;

// German and English texts, checked by the compiler, see below.
synordel_ui::i18n::catalogue!(pub Texts, "examples/gallery/i18n");

struct Collection {
    names: Rc<Vec<String>>,
    chosen: Selection,
    search: String,
    asking: bool,
}

#[derive(Clone)]
enum Message {
    Search(String),
    Choose(Selection),
    Ask(bool),
    Remove,
    Undo(Rc<Vec<String>>),
}

impl App for Collection {
    type Message = Message;

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let names = self.names.clone();
        let content = col![
            row![
                text_field(self.search.as_str())
                    .icon("search")
                    .placeholder(t.search())
                    .on_input(Message::Search)
                    .grow(1),
                button(t.remove())
                    .danger()
                    .enabled(!self.chosen.is_empty())
                    .on_press(Message::Ask(true)),
            ]
            .gap(8)
            .padding(12),
            divider(),
            list(names.len(), move |row| {
                row![icon("note"), text(names[row.index].as_str())].gap(8).padding_xy(12, 0)
            })
            .selection(&self.chosen)
            .on_select(Message::Choose)
            .grow(1),
        ];
        let question = self.asking.then(|| {
            dialog(t.dialog_title())
                .cancel(t.cancel(), Message::Ask(false))
                .confirm_danger(t.remove(), Message::Remove)
        });
        stack![content].push_some(question).into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        match message {
            Message::Search(text) => self.search = text,
            Message::Choose(selection) => self.chosen = selection,
            Message::Ask(asking) => self.asking = asking,
            Message::Undo(names) => self.names = names,
            Message::Remove => {
                self.asking = false;
                let before = self.names.clone();
                let kept = before.iter().enumerate().filter(|(i, _)| !self.chosen.contains(*i));
                self.names = Rc::new(kept.map(|(_, name)| name.clone()).collect());
                self.chosen = Selection::none();
                let t = Texts::new(cx.locale);
                let undo = Toast::new(t.removed()).action(t.undo(), Message::Undo(before));
                return Task::toast(undo);
            }
        }
        Task::none()
    }
}
```

## Rules

- `view` runs after every message: no work in it. Share data with `Rc`, leave
  long lists to `list`, `table`, `tree` and `timeline`, which build only
  visible rows.
- Lengths are logical pixels; use 4 · 8 · 12 · 16 · 24 · 32. `cx.width` tells
  how much room there is, for example to put two columns below each other.
- Colours are a `Tone`, text styles a `TextRole`, icons a name from
  `brand/icons`.
- A state needs an icon or a word besides its colour: `badge(…).tone(…)`.
- `.key(…)` for siblings that come and go, `.id(…)` for `Task::focus`.
- Settings of a widget come before the general ones of `ElementExt`
  (`width`, `grow`, `padding`, `tooltip`, `shortcut`, …), which turn it into an
  `Element`.

## Layout

`row!`, `col!` (columns), `stack!`, `wrap`, `grid`, `tile_grid`, `scroll`,
`split`. A row centres its children, a column stretches them. `.grow(n)`
shares the free space, `spacer()` is an empty child that grows. When there is
too little, the longest children give way first and texts end with "…";
`.shrink(false)` and `.min_width(…)` prevent that. `text(…)` is one line,
`.wrap()` makes it a paragraph.

## Widgets

| Purpose | Functions |
|---|---|
| Text | `text`, `rich_text` with `span`, `badge`, `icon` |
| Actions | `button`, `icon_button`, `menu_button`, `pressable`, `.context_menu(…)`, `.on_context_menu(…)` (another surface shows it), `.shortcut(…)` |
| Values | `toggle`, `checkbox`, `radio`, `segmented`, `select`, `slider`, `text_field` |
| Long texts | `editor` with a `TextBuffer` the application keeps |
| Collections | `list`, `table`, `tree`, `field` (free placement, relations; `on_resize`, `on_view`), `timeline` (versions) |
| Excerpt | `excerpt`: the beginning of a text, styled like the editor, cut between lines |
| Values over time | `area_chart`, `bar_chart`, `sparkline`, `progress`, `working` |
| Structure | `tabs`, `split`, `divider`, `empty_state` |
| Interruptions | `dialog`, `Task::toast` |
| Pictures and own drawings | `image`, `image_view`, `custom` |

A widget of your own implements `Widget`; `lib/ui/src/widgets/slider.rs` is a
short complete one.

## Effects

`update` returns a `Task`: `perform` awaits a future, `run` forwards the events
of a service, `after` waits. `.keyed("save")` replaces an earlier one with the
same name, which makes a debounced save one line:

```rust
# use synordel_ui::*;
# #[derive(Clone)] enum Message { Save }
let save: Task<Message> = Task::after(SAVE_DELAY, Message::Save).keyed("save");
```

Reversible actions report with a toast that offers "undo"; the next report of
something done replaces it.

## Texts

Each component has `i18n/de.toml` and `i18n/en.toml`:

```toml
title = "Notizen"
saved = "Version {version:number} · gespeichert"
objects = { zero = "Keine Objekte", one = "{count} Objekt", other = "{count} Objekte" }

[menu]
copy = "Kopieren"
```

`catalogue!(pub Texts, "i18n")` makes methods of them: `t.title()`,
`t.saved(7)`, `t.objects(count)`, `t.menu_copy()`. A message or argument
missing in one language does not compile. Kinds of arguments: none (anything
that displays), `:number`, `:size` (bytes), `:percent`. `cx.locale` formats the
rest: `number`, `decimal`, `size`, `memory`, `date`, `time`, `relative`,
`duration`.

## Keyboard

Tab and Shift+Tab visit everything that can be used, in reading order; arrow
keys move inside of lists, tabs and groups. The editor keeps Tab for the text,
Shift+Tab leaves it. Give frequent actions a `.shortcut(Shortcut::ctrl('n'), …)`
and show it in the menu; on a disabled button it does nothing.
A held key repeats only ways (arrows, pages, F3) and text, never an action.

## Running and testing

In the system: `synordel_appkit::run`, which brings the window, fonts, services
and shared parts such as object menus and prompts for actions
(`lib/appkit/README.md`). Applications that show objects also take
`lib/objects-ui`.

On the host the feature `std` has a stage that plays the user. It repaints
partially like the real system:

```rust
# use synordel_ui::{*, testing::{Setup, Stage}};
# struct Hello(u32);
# impl App for Hello {
#     type Message = ();
#     fn view(&self, _: &Cx) -> Element<()> { button("Add").on_press(()).into() }
#     fn update(&mut self, _: (), _: &Cx) -> Task<()> { self.0 += 1; Task::none() }
# }
let mut stage = Stage::new(Hello(0), Setup::default());
stage.click("Add");
stage.keys("Enter");
assert_eq!(stage.app().0, 2);
assert!(stage.repaint_error().0 <= 2);
```

`stage.image()` is the picture, `stage.outline()` a text of everything on it,
`stage.play(…)` runs a script. Look at all widgets with
`cargo run -p synordel-ui --example gallery` (pictures in `build/gallery`);
after a wanted change of the look run its golden test with `UPDATE_GOLDEN=1`.
