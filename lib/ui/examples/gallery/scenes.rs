//! Scenes that show every widget in the way applications use it.

use std::collections::BTreeSet;
use std::rc::Rc;

use synordel_ui::gfx::{Color, Image, Rect};
use synordel_ui::i18n::{Language, Locale};
use synordel_ui::theme::size;
use synordel_ui::*;

synordel_ui::i18n::catalogue!(pub Texts, "examples/gallery/i18n");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    Controls,
    Type,
    Space,
    Table,
    Note,
    Monitor,
    Field,
    Versions,
    Picture,
    Empty,
}

/// Pictures of the gallery: name, scene, and what happens before.
pub const SHOTS: [(&str, Scene, &str); 18] = [
    ("controls", Scene::Controls, ""),
    (
        "menu",
        Scene::Controls,
        "at 350 40\npress\nrelease\nkey Down\nkey Down\nkey Down\nkey Down\nkey Right\nwait 300",
    ),
    (
        "dialog",
        Scene::Controls,
        "key Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Enter\nwait 300\nkey Tab\nwait 700",
    ),
    (
        "toast",
        Scene::Controls,
        "at 90 40\npress\nrelease\nwait 300",
    ),
    (
        "focus",
        Scene::Controls,
        "key Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab\nkey Tab",
    ),
    (
        "form",
        Scene::Controls,
        "at 800 140\npress\nrelease\ntype Ada\nat 800 96\npress\nrelease\ntype Architektur\nkey Shift+Home",
    ),
    ("type", Scene::Type, ""),
    ("space", Scene::Space, "at 500 160\npress\nrelease"),
    (
        "space-menu",
        Scene::Space,
        "at 500 160\npress\nrelease\nkey Shift+Down\nkey Shift+Down\nkey Menu\nwait 300",
    ),
    ("table", Scene::Table, "at 200 112\npress\nrelease"),
    ("note", Scene::Note, "at 420 206\npress\nrelease"),
    ("find", Scene::Note, "key Ctrl+F\ntype recht"),
    ("monitor", Scene::Monitor, ""),
    ("reading", Scene::Monitor, "at 800 170"),
    ("field", Scene::Field, "at 420 60\npress\nrelease"),
    ("versions", Scene::Versions, "at 300 72\npress\nrelease"),
    ("picture", Scene::Picture, "at 300 300\nwheel 4"),
    ("empty", Scene::Empty, ""),
];

#[derive(Clone, Debug)]
pub enum Message {
    Nothing,
    Branch,
    Ask(bool),
    Undo,
    Theme(usize),
    Motion(bool),
    Scale(f32),
    Language(usize),
    Keep(usize),
    Snapshots(bool),
    Name(String),
    Secret(String),
    Search(String),
    Tab(usize),
    Select(Selection),
    Sort(usize, bool),
    Toggle(u64),
    Node(u64),
    Edited,
    Find(Option<String>),
    FindNext(Find),
    Tiles(Vec<u64>),
    Move(Vec<(u64, i32, i32)>),
    Version(u64),
}

#[derive(Clone)]
pub struct Item {
    pub name: &'static str,
    pub kind: usize,
    pub bytes: u64,
    /// Minutes before now.
    pub age: i64,
}

pub struct Gallery {
    pub scene: Scene,
    pub asking: bool,
    theme: usize,
    motion: bool,
    scale: f32,
    language: usize,
    keep: usize,
    snapshots: bool,
    pub name: String,
    secret: String,
    pub search: String,
    tab: usize,
    pub items: Rc<Vec<Item>>,
    pub selection: Selection,
    pub sort: (usize, bool),
    pub open: BTreeSet<u64>,
    node: Option<u64>,
    pub note: TextBuffer,
    find: Option<String>,
    found: Option<(usize, usize)>,
    pub tiles: Vec<(u64, i32, i32)>,
    pub chosen: Vec<u64>,
    version: Option<u64>,
    picture: Picture,
    pub undone: u32,
}

const NOTE: &str = include_str!("note.txt");

/// Names stay as the author wrote them, in any language of the interface.
fn items() -> Vec<Item> {
    let item = |name, kind, bytes, age| Item {
        name,
        kind,
        bytes,
        age,
    };
    vec![
        item("Architektur", 0, 18_420, 4),
        item("Brandbook", 2, 48_200_000, 62),
        item("Capability-Modell", 0, 7_310, 190),
        item("Desktop bei Nacht", 1, 2_480_000, 1500),
        item("Einkauf", 0, 412, 2900),
        item("Farbtafeln", 1, 960_000, 5200),
        item("Gespräch mit Lena", 0, 3_902, 7300),
        item("Iconografie", 2, 1_240_000, 14_000),
        item("Messwerte NVMe", 0, 88_100, 31_000),
        item("Objektraum, Skizze", 1, 5_310_000, 46_000),
        item("Reiseplan", 0, 2_204, 61_000),
        item("Startbild", 1, 310_000, 90_000),
        item("Vision", 0, 11_020, 120_000),
        item("Zeitplan", 0, 1_730, 200_000),
    ]
}

/// Plain test picture: planes at 45°, drawn here to need no file.
fn picture() -> Picture {
    let mut image = Image::new(1600, 1000);
    let mut canvas = image.canvas();
    canvas.clear(Color::rgb(0x101820));
    for i in 0..14 {
        let x = i * 160 - 500;
        let tone = Color::rgb(0x397FCB).mix(Color::rgb(0x0B1118), (i * 18) as u8);
        let mut path = synordel_ui::gfx::Path::new();
        path.polygon(&[
            (x as f32, 1000.0),
            ((x + 1000) as f32, 0.0),
            ((x + 1100) as f32, 0.0),
            ((x + 100) as f32, 1000.0),
        ]);
        let same = synordel_ui::gfx::Transform::IDENTITY;
        canvas.fill_path(&path, &same, synordel_ui::gfx::FillRule::NonZero, tone);
    }
    canvas.stroke_rect(Rect::new(0, 0, 1600, 1000), 8, Color::rgb(0xF4F7FA));
    Rc::new(image)
}

impl Gallery {
    pub fn new(scene: Scene) -> Self {
        Self {
            scene,
            asking: false,
            theme: 1,
            motion: true,
            scale: 125.0,
            language: 0,
            keep: 1,
            snapshots: true,
            name: String::new(),
            secret: "geheim".into(),
            search: String::new(),
            tab: 1,
            items: Rc::new(items()),
            selection: Selection::single(2),
            sort: (0, true),
            open: BTreeSet::from([1, 2]),
            node: Some(12),
            note: TextBuffer::new(NOTE),
            find: None,
            found: None,
            tiles: vec![
                (1, 40, 48),
                (2, 328, 32),
                (3, 616, 96),
                (4, 328, 200),
                (5, 72, 280),
                (6, 616, 304),
            ],
            chosen: vec![2],
            version: Some(6),
            picture: picture(),
            undone: 0,
        }
    }

    fn find_step(&mut self, direction: Find) {
        let query = self.find.clone().unwrap_or_default();
        self.found = self.note.edit(|note| note.find(&query, direction));
    }
}

impl App for Gallery {
    type Message = Message;

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(Texts::new(cx.locale).name().into())
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        let t = Texts::new(cx.locale);
        match message {
            Message::Nothing | Message::Edited => {}
            Message::Branch => {
                self.asking = false;
                return Task::toast(Toast::new(t.copied()).action(t.undo(), Message::Undo));
            }
            Message::Ask(asking) => self.asking = asking,
            Message::Undo => self.undone += 1,
            Message::Theme(theme) => self.theme = theme,
            Message::Motion(motion) => self.motion = motion,
            Message::Scale(scale) => self.scale = scale,
            Message::Language(language) => self.language = language,
            Message::Keep(keep) => self.keep = keep,
            Message::Snapshots(on) => self.snapshots = on,
            Message::Name(name) => self.name = name,
            Message::Secret(secret) => self.secret = secret,
            Message::Search(search) => self.search = search,
            Message::Tab(tab) => self.tab = tab,
            Message::Select(selection) => self.selection = selection,
            Message::Sort(column, ascending) => {
                self.sort = (column, ascending);
                let mut items = self.items.to_vec();
                items.sort_by(|a, b| match column {
                    0 => a.name.cmp(b.name),
                    1 => a.kind.cmp(&b.kind).then(a.name.cmp(b.name)),
                    2 => a.bytes.cmp(&b.bytes),
                    _ => b.age.cmp(&a.age),
                });
                if !ascending {
                    items.reverse();
                }
                self.items = Rc::new(items);
            }
            Message::Toggle(id) => {
                if !self.open.remove(&id) {
                    self.open.insert(id);
                }
            }
            Message::Node(id) => self.node = Some(id),
            Message::Find(find) => {
                let opens = find.is_some() && self.find.is_none();
                self.find = find;
                self.found = None;
                if self.find.is_none() {
                    return Task::focus("note");
                }
                if opens {
                    return Task::focus("find");
                }
                self.find_step(Find::Here);
            }
            Message::FindNext(direction) => self.find_step(direction),
            Message::Tiles(ids) => self.chosen = ids,
            Message::Move(tiles) => {
                for (id, x, y) in tiles {
                    if let Some(tile) = self.tiles.iter_mut().find(|t| t.0 == id) {
                        *tile = (id, x, y);
                    }
                }
            }
            Message::Version(id) => self.version = Some(id),
        }
        Task::none()
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let content = match self.scene {
            Scene::Controls => self.controls(&t, cx.locale, cx.width >= 860),
            Scene::Type => typography(&t),
            Scene::Space => self.space(&t, cx),
            Scene::Table => self.table(&t, cx),
            Scene::Note => self.note(&t),
            Scene::Monitor => monitor(&t, cx.locale),
            Scene::Field => self.field(&t),
            Scene::Versions => self.versions(&t, cx.locale),
            Scene::Picture => image_view(&self.picture).label(t.picture()).into(),
            Scene::Empty => empty_state("context", t.empty_title())
                .hint(t.empty_hint())
                .action(
                    button(t.empty_action())
                        .icon("plus")
                        .on_press(Message::Nothing),
                )
                .into(),
        };
        let dialog = self.asking.then(|| {
            dialog(t.dialog_title())
                .icon("branch", Tone::AccentText)
                .text(t.dialog_text())
                .cancel(t.cancel(), Message::Ask(false))
                .confirm_danger(t.remove(), Message::Branch)
        });
        stack![content].push_some(dialog).into()
    }
}

/// Heading of a group and its rows.
fn group(title: &str, rows: impl IntoIterator<Item = Element<Message>>) -> Element<Message> {
    let rows = rows.into_iter().enumerate().flat_map(|(i, row)| {
        let line = (i > 0).then(divider);
        line.into_iter().chain([row])
    });
    col![text(title).role(TextRole::Strong), column(rows).card(),]
        .gap(8)
        .into()
}

/// Setting with a name, an explanation and its control.
fn setting(name: &str, hint: &str, control: impl Into<Element<Message>>) -> Element<Message> {
    let hint = (!hint.is_empty()).then(|| text(hint).secondary());
    row![col![text(name)].push_some(hint).grow(1), control.into(),]
        .gap(16)
        .padding_xy(12, 8)
        .min_height(48)
}

impl Gallery {
    fn percent(locale: Locale, value: f32) -> String {
        locale.percent(value as f64 / 100.0)
    }

    fn controls(&self, t: &Texts, locale: Locale, wide: bool) -> Element<Message> {
        let more = {
            let t = *t;
            move || {
                Menu::new()
                    .item(t.open(), Message::Nothing)
                    .icon("view")
                    .shortcut(Shortcut::key(Key::Enter))
                    .item(t.rename(), Message::Nothing)
                    .icon("edit")
                    .shortcut(Shortcut::key(Key::F(2)))
                    .item(t.relate(), Message::Nothing)
                    .icon("relation")
                    .submenu(
                        t.move_to(),
                        Menu::new()
                            .item("Synordel", Message::Nothing)
                            .checked(true)
                            .item(t.context_private(), Message::Nothing)
                            .item(t.context_work(), Message::Nothing),
                    )
                    .icon("context")
                    .separator()
                    .heading(t.view_as())
                    .item(t.view_field(), Message::Nothing)
                    .checked(true)
                    .item(t.view_list(), Message::Nothing)
                    .item(t.view_time(), Message::Nothing)
                    .enabled(false)
                    .separator()
                    .item(t.remove(), Message::Ask(true))
                    .icon("recovery")
                    .shortcut(Shortcut::key(Key::Delete))
                    .danger()
            }
        };
        let buttons = wrap([
            button(t.save())
                .primary()
                .icon("commit")
                .on_press(Message::Branch)
                .into(),
            button(t.branch())
                .icon("branch")
                .on_press(Message::Branch)
                .into(),
            menu_button(t.more(), more).into(),
            button(t.cancel()).quiet().on_press(Message::Nothing).into(),
            button(t.remove())
                .danger()
                .on_press(Message::Ask(true))
                .into(),
            button(t.disabled()).into(),
            icon_button("pin", t.settings())
                .on_press(Message::Nothing)
                .into(),
            icon_button("list-view", t.view_list())
                .selected(true)
                .on_press(Message::Nothing)
                .into(),
        ]);
        let states = wrap([
            badge(t.running()).tone(Tone::Success).into(),
            badge(t.paused()).tone(Tone::Warning).into(),
            badge(t.failed()).tone(Tone::Danger).into(),
            badge("Version 7").icon("version").into(),
            badge(t.control()).plain().into(),
            badge("12").plain().into(),
        ]);
        let left = col![
            buttons,
            group(
                t.appearance(),
                [
                    setting(
                        t.theme(),
                        t.theme_hint(),
                        segmented([t.light(), t.dark(), t.automatic()], self.theme)
                            .icons(["theme-light", "theme-dark", "clock"])
                            .on_select(Message::Theme),
                    ),
                    setting(
                        t.motion(),
                        t.motion_hint(),
                        toggle("", self.motion).on_change(Message::Motion),
                    ),
                    setting(
                        t.scale(),
                        "",
                        row![
                            slider(self.scale, 100.0, 300.0)
                                .step(25.0)
                                .marks()
                                .label(t.scale())
                                .on_change(Message::Scale),
                            text(Self::percent(locale, self.scale))
                                .tabular()
                                .right()
                                .width(44),
                        ]
                        .gap(8),
                    ),
                    setting(
                        t.language(),
                        "",
                        select([t.german(), t.english()], self.language)
                            .on_select(Message::Language)
                            .width(160),
                    ),
                ],
            ),
            states,
        ]
        .gap(20);
        let right = col![
            tabs(
                [
                    t.tab_overview(),
                    t.tab_versions(),
                    t.tab_relations(),
                    t.tab_rights()
                ],
                self.tab,
            )
            .on_select(Message::Tab),
            col![
                text_field(self.search.as_str())
                    .icon("search")
                    .placeholder(t.search())
                    .clearable(t.search_clear())
                    .on_input(Message::Search),
                grid(
                    [Track::Auto, Track::Share(1)],
                    [
                        text(t.owner()).tone(Tone::TextSecondary).into(),
                        col![
                            text_field(self.name.as_str())
                                .placeholder(t.owner_hint())
                                .problem(self.name == "Ada")
                                .on_input(Message::Name),
                        ]
                        .push_some((self.name == "Ada").then(|| {
                            row![
                                icon("warning").size(12).tone(Tone::Danger),
                                text(t.invalid()).role(TextRole::Small).tone(Tone::Danger),
                            ]
                            .gap(6)
                        }))
                        .gap(4)
                        .into(),
                        text(t.secret()).tone(Tone::TextSecondary).into(),
                        text_field(self.secret.as_str())
                            .label(t.secret())
                            .secret()
                            .on_input(Message::Secret)
                            .into(),
                    ],
                )
                .gaps(16, 8)
                .align_items(Align::Baseline),
            ]
            .gap(12),
            col![
                text(t.keep()).role(TextRole::Strong),
                radio([t.keep_all(), t.keep_month(), t.keep_named()], self.keep)
                    .on_select(Message::Keep),
            ]
            .gap(4),
            col![
                checkbox(t.snapshots(), self.snapshots).on_change(Message::Snapshots),
                checkbox(t.remote(), false)
                    .mixed(true)
                    .on_change(|_| Message::Nothing),
                checkbox(t.metered(), true),
            ]
            .gap(8),
            col![
                row![
                    text(t.indexing()).element().grow(1),
                    text(Self::percent(locale, 64.0)).secondary().tabular()
                ],
                progress(0.64).label(t.indexing()),
                text(t.waiting()).padding_each(0, 8, 0, 0),
                working().label(t.waiting()),
            ]
            .gap(6),
        ]
        .gap(20);
        scroll(
            // Beside each other if there is room, else one column.
            if wide {
                row![left.grow(1), right.width(380)]
                    .gap(32)
                    .align_items(Align::Start)
            } else {
                col![left, right].gap(24)
            }
            .padding(24),
        )
        .into()
    }

    fn space(&self, t: &Texts, cx: &Cx) -> Element<Message> {
        let locale = cx.locale;
        let nodes = [
            TreeNode::new(1, "Synordel")
                .icon("context")
                .detail("14")
                .children([
                    TreeNode::new(11, "Brandbook")
                        .icon("collection")
                        .detail("6")
                        .children([TreeNode::new(111, "Iconografie").icon("collection")]),
                    TreeNode::new(12, "Architektur").icon("note"),
                    TreeNode::new(13, "Vision").icon("note"),
                ]),
            TreeNode::new(2, t.context_private())
                .icon("context")
                .detail("3")
                .children([
                    TreeNode::new(21, "Einkauf").icon("note"),
                    TreeNode::new(22, "Reiseplan").icon("note"),
                ]),
            TreeNode::new(3, t.context_work())
                .icon("context")
                .detail("27")
                .children([TreeNode::new(31, "Zeitplan").icon("note")]),
        ];
        let side = col![
            tree(nodes, &self.open)
                .selected(self.node)
                .on_select(Message::Node)
                .on_toggle(Message::Toggle)
                .grow(1),
        ]
        .padding_xy(0, 8)
        .background(Tone::Plane);
        let (items, now) = (self.items.clone(), cx.now);
        let names = self.items.clone();
        let rows = list(items.len(), move |row| {
            let item = &items[row.index];
            row![
                icon(ICONS[item.kind]).size(20).two_tone(),
                col![
                    text(item.name).role(TextRole::Label),
                    text(locale.relative(now - item.age * 60_000_000_000, now)).secondary(),
                ]
                .grow(1),
                text(locale.size(item.bytes)).secondary().tabular(),
            ]
            .gap(12)
            .padding_xy(16, 0)
        })
        .row_height(48)
        .selection(&self.selection)
        .multiple()
        .label("List")
        .names(move |i| names[i].name.into())
        .on_select(Message::Select)
        .on_activate(|_| Message::Nothing);
        let menu = {
            let t = *t;
            move || {
                Menu::new()
                    .item(t.open(), Message::Nothing)
                    .icon("view")
                    .item(t.rename(), Message::Nothing)
                    .icon("edit")
                    .separator()
                    .item(t.remove(), Message::Ask(true))
                    .icon("recovery")
                    .danger()
            }
        };
        let bar = row![
            row![
                text(t.objects(self.items.len() as i64)).role(TextRole::Label),
                text(t.selected(self.selection.len() as i64)).secondary(),
            ]
            .gap(8)
            .align_items(Align::Baseline),
            spacer(),
            icon_button("field-view", t.view_field())
                .compact()
                .on_press(Message::Nothing),
            icon_button("list-view", t.view_list())
                .compact()
                .selected(true)
                .on_press(Message::Nothing),
            icon_button("timeline", t.view_time())
                .compact()
                .on_press(Message::Nothing),
        ]
        .gap(8)
        .padding_xy(16, 0)
        .height(size::BAR);
        split(side, col![bar, divider(), rows.context_menu(menu).grow(1)])
            .initial(240)
            .into()
    }

    fn table(&self, t: &Texts, cx: &Cx) -> Element<Message> {
        let (items, locale, now) = (self.items.clone(), cx.locale, cx.now);
        let t = *t;
        let names = self.items.clone();
        table(
            [
                Column::new(t.column_name()).sortable(),
                Column::new(t.column_type()).width(140).sortable(),
                Column::new(t.column_size()).width(110).right().sortable(),
                Column::new(t.column_changed()).width(190).sortable(),
            ],
            items.len(),
            move |row, column| -> Element<Message> {
                let item = &items[row.index];
                match column {
                    0 => row![icon(ICONS[item.kind]), text(item.name),].gap(8).into(),
                    1 => text([t.kind_note(), t.kind_image(), t.kind_collection()][item.kind])
                        .tone(Tone::TextSecondary)
                        .into(),
                    2 => text(locale.size(item.bytes)).tabular().into(),
                    _ => text(locale.relative(now - item.age * 60_000_000_000, now))
                        .tone(Tone::TextSecondary)
                        .into(),
                }
            },
        )
        .sorted(self.sort.0, self.sort.1)
        .on_sort(Message::Sort)
        .selection(&self.selection)
        .multiple()
        .names(move |i| names[i].name.into())
        .on_select(Message::Select)
        .into()
    }

    fn note(&self, t: &Texts) -> Element<Message> {
        let (words, _) = self.note.read().count();
        let find = self.find.as_ref().map(|query| {
            let count = self
                .found
                .map(|(i, n)| t.matches(i as i64 + 1, n as i64))
                .unwrap_or_default();
            row![
                text_field(query.as_str())
                    .icon("search")
                    .placeholder(t.find())
                    .on_input(|text| Message::Find(Some(text)))
                    .on_submit(Message::FindNext(Find::Next))
                    .id("find")
                    .width(280),
                text(count).secondary().tabular().min_width(64),
                spacer(),
                icon_button("chevron-up", t.find_previous())
                    .on_press(Message::FindNext(Find::Previous)),
                icon_button("chevron-down", t.find_next()).on_press(Message::FindNext(Find::Next)),
                icon_button("close", t.cancel()).on_press(Message::Find(None)),
            ]
            .gap(8)
            .padding_xy(12, 6)
            .background(Tone::Plane)
            .shortcut(Shortcut::key(Key::Escape), Message::Find(None))
        });
        column([])
            .push_some(find)
            .push(
                editor(&self.note)
                    .on_change(Message::Edited)
                    .label(t.note_title())
                    .search(self.find.as_deref().unwrap_or(""))
                    .styled(style_note)
                    .id("note")
                    .grow(1),
            )
            .push(divider())
            .push(
                row![
                    text(t.words(words as i64)).secondary(),
                    spacer(),
                    text(t.version(7)).secondary(),
                ]
                .padding_xy(12, 0)
                .height(28)
                .background(Tone::Plane),
            )
            .element()
            .shortcut(Shortcut::ctrl('f'), Message::Find(Some(String::new())))
    }

    fn field(&self, t: &Texts) -> Element<Message> {
        let names = [
            "Synordel",
            "Architektur",
            "Vision",
            "Brandbook",
            "Capability-Modell",
            "Startbild",
        ];
        let icons = ["context", "note", "note", "collection", "note", "image"];
        let details = [
            t.objects(14),
            t.version(7),
            t.version(3),
            t.objects(6),
            t.version(12),
            t.version(1),
        ];
        let tiles = self.tiles.iter().map(|&(id, x, y)| {
            let i = id as usize - 1;
            Tile::new(id, (x, y), icons[i], names[i], details[i].as_str())
        });
        field(tiles)
            .edges([
                Edge::new(2, 1).label(t.relation_part()),
                Edge::new(2, 3).label(t.relation_cites()),
                Edge::new(4, 1),
                Edge::new(5, 4),
                Edge::new(4, 6),
            ])
            .selected(&self.chosen)
            .on_select(Message::Tiles)
            .on_move(Message::Move)
            .on_activate(|_| Message::Nothing)
            .into()
    }

    fn versions(&self, t: &Texts, locale: Locale) -> Element<Message> {
        let entries = [
            TimelineEntry::new(7, t.version_join(), "09:02")
                .parent(6)
                .parent(5)
                .badge(t.version_current(), Tone::Accent)
                .current(),
            TimelineEntry::new(6, t.version_edit(), "08:41").parent(4),
            TimelineEntry::new(5, t.version_edit(), "08:17")
                .parent(3)
                .lane(1)
                .badge(t.version_branch(), Tone::AccentText),
            TimelineEntry::new(4, t.version_snapshot(), "07:30")
                .parent(2)
                .icon("snapshot"),
            TimelineEntry::new(3, t.version_branch(), "07:12")
                .parent(2)
                .lane(1),
            TimelineEntry::new(2, t.version_edit(), "06:55").parent(1),
            TimelineEntry::new(1, t.version_start(), "06:50"),
        ];
        let info = |name: &str, value: &str| {
            [
                text(name).tone(Tone::TextSecondary).into(),
                text(value).selectable().into(),
            ]
        };
        let rows = [
            info(t.info_author(), "Ada Berger"),
            info(t.info_context(), "Synordel"),
            info(t.info_size(), &locale.size(18_420)),
        ];
        split(
            timeline(entries)
                .selected(self.version)
                .on_select(Message::Version),
            scroll(
                col![
                    text(t.info()).role(TextRole::Heading),
                    grid([Track::Auto, Track::Share(1)], rows.into_iter().flatten()).gaps(16, 8),
                    divider(),
                    text("b1946ac92492d2347c6235b4d2611184")
                        .role(TextRole::Mono)
                        .selectable(),
                ]
                .gap(12)
                .padding(16),
            ),
        )
        .initial_end(320)
        .into()
    }
}

const ICONS: [&str; 3] = ["note", "image", "collection"];

/// Headings, lists and code of a note, as the notes application marks them.
fn style_note(line: &str) -> Vec<Mark> {
    let whole = |role, tone| {
        vec![Mark {
            range: 0..line.len(),
            role: Some(role),
            tone,
            sign: None,
        }]
    };
    if line.starts_with("# ") {
        return whole(TextRole::Title, None);
    }
    if line.starts_with("## ") {
        return whole(TextRole::Heading, None);
    }
    if line.starts_with("> ") {
        return whole(TextRole::Reading, Some(Tone::TextSecondary));
    }
    let mut marks = Vec::new();
    let mut start = None;
    for (at, _) in line.match_indices('`') {
        match start.take() {
            None => start = Some(at),
            Some(from) => marks.push(Mark {
                range: from..at + 1,
                role: Some(TextRole::Mono),
                tone: Some(Tone::AccentText),
                sign: None,
            }),
        }
    }
    marks
}

fn typography(t: &Texts) -> Element<Message> {
    let sample = |name: &str, content: Element<Message>| {
        [text(name).secondary().padding_each(0, 3, 0, 0), content]
    };
    let rows = [
        sample(
            "Title 20/26",
            text(t.type_title()).role(TextRole::Title).into(),
        ),
        sample(
            "Heading 15/22",
            text(t.type_heading()).role(TextRole::Heading).into(),
        ),
        sample(
            "Reading 15/22",
            text(t.type_reading())
                .role(TextRole::Reading)
                .wrap()
                .selectable()
                .into(),
        ),
        sample("Body 13/18", text(t.type_body()).wrap().selectable().into()),
        sample(
            "Strong 13/18",
            text(t.settings()).role(TextRole::Strong).into(),
        ),
        sample("Label 13/18", text(t.save()).role(TextRole::Label).into()),
        sample("Small 12/16", text(t.type_secondary()).secondary().into()),
        sample(
            "Mono 13/20",
            text("synordel.desktop.Surface  0123456789")
                .role(TextRole::Mono)
                .into(),
        ),
        sample("Label, cut", text(t.type_cut()).width(260)),
        sample(
            "Rich text",
            rich_text([
                span(t.link_before()),
                span(t.link_context()).strong(),
                span(t.link_middle()),
                span(t.link_object()).on_press(Message::Nothing),
                span(t.link_after()),
                span("9f86d081").mono().tone(Tone::TextSecondary),
            ])
            .into(),
        ),
    ];
    let icons =
        synordel_ui::gfx::Icon::all().map(|i| icon(i.name()).size(24).two_tone().tooltip(i.name()));
    scroll(
        col![
            grid(
                [Track::Fixed(110), Track::Share(1)],
                rows.into_iter().flatten()
            )
            .gaps(16, 14)
            .max_width(760),
            divider(),
            wrap(icons).gap(16),
        ]
        .gap(24)
        .padding(24),
    )
    .into()
}

/// Values that look measured: a sum of slow and fast waves.
fn wave(count: usize, base: f32, seed: f32) -> Vec<f32> {
    (0..count)
        .map(|i| {
            let x = i as f32 + seed;
            let slow = (x / 17.0).sin() * 0.22;
            let fast = (x / 2.3).sin() * (x / 5.1).cos() * 0.13;
            (base + slow + fast).clamp(0.02, 1.0) * 100.0
        })
        .collect()
}

fn monitor(t: &Texts, locale: Locale) -> Element<Message> {
    let card = |title: &str, value: String, chart: Element<Message>| {
        col![
            row![
                text(title).tone(Tone::TextSecondary).element().grow(1),
                text(value).role(TextRole::Title).tabular(),
            ]
            .align_items(Align::Baseline),
            chart,
        ]
        .gap(8)
        .padding(16)
        .card()
    };
    let (cpu, used, cache) = (
        wave(90, 0.4, 0.0),
        wave(90, 0.55, 40.0),
        wave(90, 0.28, 11.0),
    );
    let texts = *t;
    let ago = move |i: usize| texts.seconds_ago(89 - i as i64);
    let percent = move |v: f32| locale.percent(v as f64 / 100.0);
    let last = percent(cpu[89]);
    let mebibytes = move |v: f32| locale.memory((v * 1048576.0) as u64);
    let names = ["compositor", "storage", "shell", "note", "intent", "pci"];
    let sizes = [182.0, 96.0, 74.0, 41.0, 33.0, 6.0];
    let rows = names
        .iter()
        .zip(sizes)
        .enumerate()
        .map(|(i, (name, size))| {
            row![
                icon("component"),
                text(*name).element().grow(1),
                sparkline(wave(40, 0.35, 13.0 * i as f32)).max(100.0),
                text(mebibytes(size)).tabular().right().width(80),
            ]
            .gap(12)
            .padding_xy(12, 0)
            .height(size::ROW)
        });
    let rows = rows
        .enumerate()
        .flat_map(|(i, row)| (i > 0).then(divider).into_iter().chain([row]));
    scroll(
        col![
            tile_grid(
                360,
                [
                    card(
                        t.cpu(),
                        last,
                        area_chart(cpu)
                            .max(100.0)
                            .name(t.cpu())
                            .format(percent)
                            .describe(ago)
                            .height(150),
                    ),
                    card(
                        t.memory(),
                        locale.memory(3_400 << 20),
                        area_chart(used)
                            .max(100.0)
                            .name(t.memory_used())
                            .compare(t.memory_cache(), cache)
                            .format(percent)
                            .describe(ago)
                            .height(150),
                    ),
                ],
            )
            .gap(16),
            card(
                t.per_component(),
                mebibytes(sizes.iter().sum()),
                bar_chart(sizes).labels(names).format(mebibytes).height(170),
            ),
            column(rows).card(),
        ]
        .gap(16)
        .padding(24),
    )
    .into()
}

/// Language of a run from its name.
pub fn language(code: &str) -> Language {
    Locale::from_tag(code).language
}
