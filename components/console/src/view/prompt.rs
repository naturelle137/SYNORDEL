//! The line for the next command with its suggestions and help.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::*;

use super::{Console, INPUT, Message};
use crate::language::{PREVIEW, Span, TokenKind, tokens};
use crate::texts::Texts;

/// Colours of the parts of a line; `blame` is the part with the mistake.
pub(super) fn highlighted(line: &str, blame: Option<&Span>) -> Vec<TextSpan<Message>> {
    let mut spans = Vec::new();
    let mut at = 0;
    let mut starts = true;
    for token in tokens(line) {
        if at < token.span.start {
            spans.push(span(&line[at..token.span.start]).mono());
        }
        let is_command = starts && token.kind == TokenKind::Word;
        let is_front = PREVIEW.contains(&token.text.to_lowercase().as_str());
        starts = matches!(token.kind, TokenKind::Bar | TokenKind::Equals) || is_command && is_front;
        let is_blamed = blame.is_some_and(|blame| {
            token.span.start < blame.end.max(blame.start + 1) && blame.start < token.span.end
        });
        let tone = match token.kind {
            _ if is_blamed => Tone::Danger,
            TokenKind::Word if is_command => Tone::AccentText,
            TokenKind::Word => Tone::Text,
            TokenKind::Bar | TokenKind::Equals | TokenKind::Comma => Tone::TextDisabled,
            TokenKind::Label => Tone::TextSecondary,
            TokenKind::Text { .. } => Tone::Success,
            TokenKind::Variable => Tone::Warning,
        };
        spans.push(span(&line[token.span.clone()]).mono().tone(tone));
        at = token.span.end;
    }
    if at < line.len() {
        spans.push(span(&line[at..]).mono());
    }
    spans
}

impl Console {
    pub(super) fn shows_suggestions(&self) -> bool {
        !self.hidden && !self.completion.suggestions.is_empty()
    }

    pub(super) fn view_suggestions(&self, cx: &Cx) -> Option<Element<Message>> {
        if !self.shows_suggestions() {
            return None;
        }
        let wide = cx.width >= 700;
        let rows = self
            .completion
            .suggestions
            .iter()
            .enumerate()
            .map(|(index, suggestion)| {
                let picked = index == self.picked;
                let detail = text(suggestion.detail.as_str())
                    .tone(Tone::TextSecondary)
                    .element()
                    .grow(1);
                let line = row![
                    icon(&suggestion.icon).tone(if picked {
                        Tone::AccentText
                    } else {
                        Tone::TextSecondary
                    }),
                    text(suggestion.label.as_str())
                        .role(TextRole::Mono)
                        .width(if wide { 240 } else { 180 }),
                    detail,
                ]
                .push_some(picked.then(|| badge("Tab").plain()))
                .gap(12)
                .padding_xy(16, 0)
                .height(26);
                let line = if picked {
                    line.background(Tone::AccentPlane)
                } else {
                    line
                };
                pressable(
                    line,
                    suggestion.label.as_str(),
                    Message::Accept(Some(index)),
                )
                .key(index)
            });
        Some(
            column(rows)
                .padding_xy(0, 4)
                .background(Tone::Plane)
                .key("suggestions"),
        )
    }

    pub(super) fn view_input(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let field = text_field(self.input.as_str())
            .bare()
            .role(TextRole::Mono)
            .label(t.name())
            .placeholder(t.view_prompt())
            .on_input(Message::Input)
            .on_submit(Message::Submit)
            .id(INPUT)
            .grow(1);
        let action = match self.running {
            Some(_) => icon_button("stop", t.view_stop()).on_press(Message::Stop),
            None => icon_button("play", t.view_run())
                .enabled(!self.input.trim().is_empty())
                .on_press(Message::Submit),
        };
        row![icon("chevron-right").tone(Tone::AccentText), field, action]
            .gap(8)
            .padding_each(16, 4, 8, 0)
            .background(Tone::Raised)
            .key("prompt")
    }

    /// One line about the command that is being written.
    pub(super) fn view_hint(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let mut spans: Vec<TextSpan<Message>> = Vec::new();
        if let Some(hint) = &self.completion.hint {
            spans.push(span(hint.command.id.as_str()).mono().tone(Tone::AccentText));
            for (index, parameter) in hint.command.parameters.iter().enumerate() {
                let current = hint.parameter == Some(index);
                let tone = if current {
                    Tone::Text
                } else {
                    Tone::TextSecondary
                };
                let name = match parameter.required {
                    true => alloc::format!("  {}", parameter.name),
                    false => alloc::format!("  [{}]", parameter.name),
                };
                spans.push(span(name).mono().tone(tone));
                if current {
                    let label = alloc::format!(" {}", parameter.label);
                    spans.push(span(label).role(TextRole::Small).tone(Tone::Text));
                }
            }
            if hint.command.parameters.is_empty() {
                let label = alloc::format!("  {}", hint.command.description);
                spans.push(span(label).role(TextRole::Small).tone(Tone::TextSecondary));
            }
        } else {
            spans.push(
                span(t.view_keys())
                    .role(TextRole::Small)
                    .tone(Tone::TextSecondary),
            );
        }
        let limits = self.session.limits().map(|limits| {
            let effect = synordel_appkit::effect_name(limits.effect, cx.locale);
            badge(t.view_limited(effect))
                .icon("lock")
                .tone(Tone::Warning)
        });
        row![rich_text(spans).element().grow(1)]
            .push_some(limits)
            .gap(12)
            .padding_each(40, 0, 16, 8)
            .background(Tone::Raised)
            .key("hint")
    }

    /// What an empty console offers.
    pub(super) fn view_welcome(&self, cx: &Cx) -> Element<Message> {
        const EXAMPLES: [&str; 5] = [
            "objects kind:text/note | sort modified | take 5",
            "components | sort memory",
            "log level:warnings",
            "preview object.create_note title:Einkauf",
            "help",
        ];
        let t = Texts::new(cx.locale);
        let english = |line: &str| line.replace("Einkauf", "Shopping");
        let examples = EXAMPLES.iter().map(|line| {
            let line: String = match cx.locale.language {
                synordel_i18n::Language::English => english(line),
                synordel_i18n::Language::German => (*line).into(),
            };
            let content = row![rich_text(highlighted(&line, None)).element().grow(1)]
                .padding_xy(12, 6)
                .card();
            pressable(content, line.as_str(), Message::Edit(line.clone()))
        });
        col![
            text(t.view_welcome()).role(TextRole::Title).wrap(),
            text(t.view_welcome_hint()).tone(Tone::TextSecondary).wrap(),
            column(examples).gap(8).padding_each(0, 8, 0, 0),
        ]
        .gap(8)
        .padding(24)
        .max_width(640)
    }
}
