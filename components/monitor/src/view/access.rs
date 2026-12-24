//! One component between those that use it and what it may do.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::*;

use super::components::means_icon;
use super::{Message, Monitor};
use crate::graph::{Access, Means};
use crate::texts::Texts;

/// Width of the list of components.
const LIST: i32 = 208;
/// Widest tiles of components and of permissions, which are sentences; a
/// narrow window makes them smaller to keep room for the lines.
const TILE: i32 = 192;
const SENTENCE: i32 = 400;
const LINES: i32 = 56;
const TILE_HEIGHT: i32 = 48;
/// With a sentence of two lines.
const TALL: i32 = 64;
/// Width of a letter on average, and of what is beside a sentence.
const LETTER: i32 = 7;
const BESIDE: i32 = 48;
const TILE_GAP: i32 = 8;
const TOP: i32 = 16;
/// Room left and right of the columns.
const EDGE: i32 = 16;

/// Tiles of the field: the component itself, its users, what it may do.
const OWN: u64 = 0;
const USERS: u64 = 1000;
const ACCESSES: u64 = 2000;

impl Monitor {
    pub(super) fn view_access(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let rows = self.rows.clone();
        let selected = self
            .rows
            .iter()
            .position(|c| Some(&c.info.id) == self.chosen.as_ref());
        let selection = selected.map_or(Selection::none(), Selection::single);
        let (chosen, names) = (self.rows.clone(), self.rows.clone());
        let components = list(rows.len(), move |row| {
            let info = rows.get(row.index).map(|c| &c.info);
            let (name, label) = info.map_or(("", ""), |i| (i.icon.as_str(), i.label.as_str()));
            row![icon(name).two_tone(), text(label).element().grow(1)]
                .gap(8)
                .padding_xy(12, 0)
        })
        .label(t.access_list())
        .selection(&selection)
        .on_select(move |selection| {
            let row = selection.caret().and_then(|index| chosen.get(index));
            Message::Choose(row.map(|component| component.info.id.clone()))
        })
        .names(move |index| names.get(index).map_or_default(|c| c.info.label.clone()));
        row![
            components.width(LIST).fill_height().background(Tone::Plane),
            vertical_divider(),
            self.view_surroundings(cx).grow(1),
        ]
        .align_items(Align::Stretch)
        .into()
    }

    fn view_surroundings(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let Some(id) = &self.chosen else {
            return empty_state("relation", t.detail_choose())
                .hint(t.detail_choose_hint())
                .into();
        };
        let around = self.around(id);
        // Three columns with equal room for the lines between them.
        let room = cx.width - LIST - 1;
        let tiles_room = room - 2 * LINES - 2 * EDGE;
        let width = (tiles_room / 4).clamp(120, TILE);
        let wide = (tiles_room - 2 * width).clamp(120, SENTENCE);
        let gap = ((room - 2 * width - wide - 2 * EDGE) / 2).clamp(LINES, 112);
        let left = ((room - 2 * width - wide - 2 * gap) / 2).max(EDGE);
        let x = |column: i32| left + column * (width + gap);
        let tile = |id, place, name: &str, label: &str| {
            tile(id, place, (width, TILE_HEIGHT), name, label, "")
        };
        let heights: Vec<i32> = around
            .accesses
            .iter()
            .map(|access| {
                let length = access.sentence.chars().count() as i32 * LETTER;
                if length > wide - BESIDE {
                    TALL
                } else {
                    TILE_HEIGHT
                }
            })
            .collect();
        let users_height = {
            let count = around.users.len().max(1) as i32;
            count * TILE_HEIGHT + (count - 1) * TILE_GAP
        };
        let uses_height = heights.iter().sum::<i32>() + (heights.len() as i32 - 1) * TILE_GAP;
        let tallest = users_height.max(uses_height).max(TILE_HEIGHT);
        let y = |height: i32| TOP + (tallest - height) / 2;
        let mut tiles = Vec::new();
        let mut edges = Vec::new();
        let own_label = self.model.label(id);
        let own_icon = self
            .model
            .component(id)
            .map_or("component", |c| c.info.icon.as_str());
        tiles.push(tile(OWN, (x(1), y(TILE_HEIGHT)), own_icon, own_label));
        for (index, user) in around.users.iter().enumerate() {
            let name = self
                .model
                .component(user)
                .map_or("component", |c| c.info.icon.as_str());
            let place = (
                x(0),
                y(users_height) + index as i32 * (TILE_HEIGHT + TILE_GAP),
            );
            let number = USERS + index as u64;
            tiles.push(tile(number, place, name, self.model.label(user)));
            edges.push(Edge::new(number, OWN));
        }
        let mut below = y(uses_height);
        for (index, (access, height)) in around.accesses.iter().zip(&heights).enumerate() {
            let place = (x(2), below);
            below += height + TILE_GAP;
            let number = ACCESSES + index as u64;
            let detail = self.describe(access, &t);
            tiles.push(self::tile(
                number,
                place,
                (wide, *height),
                means_icon(access.means),
                &access.sentence,
                &detail,
            ));
            let tone = match access.provider {
                Some(_) => Tone::Accent,
                None => Tone::LineStrong,
            };
            edges.push(Edge::new(OWN, number).tone(tone));
        }
        let users: Vec<String> = around.users.clone();
        let providers: Vec<Option<String>> =
            around.accesses.iter().map(|a| a.provider.clone()).collect();
        let own = id.clone();
        let plane = field(tiles)
            .edges(edges)
            .selected(&[OWN])
            .label(t.tab_access())
            .on_select(move |ids| {
                // Going to a neighbour puts it into the middle.
                let next = ids.first().and_then(|id| match *id {
                    id if id >= ACCESSES => providers.get((id - ACCESSES) as usize)?.clone(),
                    id if id >= USERS => users.get((id - USERS) as usize).cloned(),
                    _ => None,
                });
                Message::Choose(Some(next.unwrap_or_else(|| own.clone())))
            });
        let column = |title: &str, width: i32| {
            text(title)
                .role(TextRole::SmallLabel)
                .tone(Tone::TextSecondary)
                .width(width)
        };
        let users = match around.users.is_empty() {
            true if self.declared.is_empty() => "",
            true => t.access_no_users(),
            false => t.access_users(),
        };
        let headings = row![
            column(users, width),
            column("", width),
            column(t.access_uses(), wide),
        ]
        .gap(gap)
        .padding_each(left, 12, 0, 0);
        col![
            headings,
            // A new component starts at the top again.
            plane.key(id.as_str()).grow(1),
            text(t.access_hint())
                .role(TextRole::Small)
                .secondary()
                .wrap()
                .padding_xy(16, 10),
        ]
        .into()
    }

    /// The way an access takes, below its sentence.
    fn describe(&self, access: &Access, t: &Texts) -> String {
        match (&access.provider, access.means) {
            (Some(provider), _) => t.access_through(self.model.label(provider)),
            (_, Means::Authority) => t.access_kernel().into(),
            (_, Means::Device) => t.access_device().into(),
            (_, Means::Document) => t.access_document().into(),
            (_, Means::Data | Means::Service) => t.access_data().into(),
            (_, Means::Unknown) => String::new(),
        }
    }
}

fn tile(
    id: u64,
    place: (i32, i32),
    size: (i32, i32),
    name: &str,
    label: &str,
    detail: &str,
) -> Tile<Message> {
    let detail = (!detail.is_empty()).then(|| text(detail).role(TextRole::Small).secondary());
    let lines = col![text(label).role(TextRole::Label).max_lines(2)].push_some(detail);
    let content = row![icon(name).two_tone(), lines.element().grow(1)]
        .gap(8)
        .padding_xy(10, 0);
    let explained = content.tooltip(label);
    Tile::custom(id, place, size, label, explained)
}
