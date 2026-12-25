//! The codec behind the controller: a graph of widgets. Every output pin with
//! something behind it gets a way from a converter, and all converters play
//! the same stream, so it does not matter which jack is used.
//!
//! The answers come from the device, so no count and no number is trusted.

use alloc::vec::Vec;

/// Sends commands to one codec.
pub trait Commands {
    /// `verb` is the 20 bit part of a command; `None` if no answer comes.
    fn command(&mut self, node: u8, verb: u32) -> impl Future<Output = Option<u32>>;
}

const GET_PARAMETER: u32 = 0xf00 << 8;
const GET_CONNECTION: u32 = 0xf02 << 8;
const GET_CONFIGURATION: u32 = 0xf1c << 8;
const SET_SELECT: u32 = 0x701 << 8;
const SET_POWER: u32 = 0x705 << 8;
const SET_STREAM: u32 = 0x706 << 8;
const SET_PIN: u32 = 0x707 << 8;
const SET_EAPD: u32 = 0x70c << 8;
const SET_FORMAT: u32 = 0x2 << 16;
const SET_AMP: u32 = 0x3 << 16;

mod parameter {
    pub const NODES: u32 = 0x04;
    pub const GROUP_TYPE: u32 = 0x05;
    pub const WIDGET: u32 = 0x09;
    pub const PIN: u32 = 0x0c;
    pub const LIST_LENGTH: u32 = 0x0e;
    pub const OUTPUT_AMP: u32 = 0x12;
    pub const INPUT_AMP: u32 = 0x0d;
}

mod kind {
    pub const CONVERTER: u32 = 0;
    pub const MIXER: u32 = 2;
    pub const SELECTOR: u32 = 3;
    pub const PIN: u32 = 4;
}

/// Longest way from a pin to a converter.
const DEPTH: usize = 6;

struct Widget {
    node: u8,
    capabilities: u32,
    connections: Vec<u8>,
}

impl Widget {
    fn kind(&self) -> u32 {
        self.capabilities >> 20 & 0xf
    }
}

/// The range of numbers that follow in the graph.
async fn nodes(codec: &mut impl Commands, node: u8) -> Option<core::ops::Range<u16>> {
    let answer = codec
        .command(node, GET_PARAMETER | parameter::NODES)
        .await?;
    let first = (answer >> 16 & 0xff) as u16;
    let count = (answer & 0xff) as u16;
    Some(first..(first + count).min(128))
}

async fn connections(codec: &mut impl Commands, node: u8) -> Option<Vec<u8>> {
    let length = codec
        .command(node, GET_PARAMETER | parameter::LIST_LENGTH)
        .await?;
    // The long form with 16 bit numbers does not occur in small graphs.
    if length & 0x80 != 0 {
        return Some(Vec::new());
    }
    let mut list: Vec<u8> = Vec::new();
    let count = (length & 0x7f).min(32);
    for index in (0..count).step_by(4) {
        let answer = codec.command(node, GET_CONNECTION | index).await?;
        for entry in answer
            .to_le_bytes()
            .into_iter()
            .take((count - index) as usize)
        {
            // Bit 7: everything from the one before up to this one.
            match list.last() {
                Some(&before) if entry & 0x80 != 0 => {
                    list.extend(before.saturating_add(1)..=(entry & 0x7f));
                }
                _ => list.push(entry & 0x7f),
            }
            list.truncate(32);
        }
    }
    Some(list)
}

/// Nodes from `pin` to a converter, the pin first.
fn way(widgets: &[Widget], pin: u8) -> Option<Vec<u8>> {
    let find = |node: u8| widgets.iter().find(|widget| widget.node == node);
    fn walk<'a>(find: &impl Fn(u8) -> Option<&'a Widget>, node: u8, path: &mut Vec<u8>) -> bool {
        path.push(node);
        let Some(widget) = find(node) else {
            path.pop();
            return false;
        };
        if widget.kind() == kind::CONVERTER {
            return true;
        }
        let through = matches!(widget.kind(), kind::MIXER | kind::SELECTOR | kind::PIN);
        if through && path.len() < DEPTH {
            // A pin is only the start of a way.
            let inner = |next: &u8| {
                !path.contains(next) && find(*next).is_some_and(|w| w.kind() != kind::PIN)
            };
            let next: Vec<u8> = widget.connections.iter().copied().filter(inner).collect();
            if next.into_iter().any(|next| walk(find, next, path)) {
                return true;
            }
        }
        path.pop();
        false
    }
    let mut path = Vec::new();
    walk(&find, pin, &mut path).then_some(path)
}

/// 0 dB of an amplifier, as its capabilities name it.
async fn unity(codec: &mut impl Commands, group: u8, node: u8, amp: u32) -> u32 {
    let own = codec.command(node, GET_PARAMETER | amp).await.unwrap_or(0);
    let capabilities = match own {
        // Without own ones those of the group apply.
        0 => codec.command(group, GET_PARAMETER | amp).await.unwrap_or(0),
        own => own,
    };
    capabilities & 0x7f
}

/// Sets up everything with something to hear behind it to play stream
/// `stream` in `format`. Returns the number of outputs; `None` if the codec
/// does not answer.
pub async fn set_up(codec: &mut impl Commands, stream: u8, format: u16) -> Option<usize> {
    let mut outputs = 0;
    for group in nodes(codec, 0).await? {
        let group = group as u8;
        let type_ = codec
            .command(group, GET_PARAMETER | parameter::GROUP_TYPE)
            .await?;
        // Audio, not a modem.
        if type_ & 0x7f != 1 {
            continue;
        }
        codec.command(group, SET_POWER).await?;
        let mut widgets = Vec::new();
        for node in nodes(codec, group).await? {
            let node = node as u8;
            let capabilities = codec
                .command(node, GET_PARAMETER | parameter::WIDGET)
                .await?;
            let connections = connections(codec, node).await?;
            widgets.push(Widget {
                node,
                capabilities,
                connections,
            });
        }
        let pins: Vec<u8> = widgets
            .iter()
            .filter(|widget| widget.kind() == kind::PIN)
            .map(|widget| widget.node)
            .collect();
        for pin in pins {
            let capabilities = codec.command(pin, GET_PARAMETER | parameter::PIN).await?;
            let configuration = codec.command(pin, GET_CONFIGURATION).await?;
            let is_output = capabilities & 1 << 4 != 0;
            // Line out, speaker or headphones, and something is connected.
            let is_heard = configuration >> 30 != 1 && configuration >> 20 & 0xf <= 2;
            if !is_output || !is_heard {
                continue;
            }
            let Some(path) = way(&widgets, pin) else {
                continue;
            };
            for (at, &node) in path.iter().enumerate() {
                let widget = widgets.iter().find(|widget| widget.node == node)?;
                codec.command(node, SET_POWER).await?;
                // Choose the next one of the way, and open its input.
                if let Some(&next) = path.get(at + 1) {
                    let index = widget.connections.iter().position(|&c| c == next)? as u32;
                    if widget.kind() != kind::MIXER && widget.connections.len() > 1 {
                        codec.command(node, SET_SELECT | index).await?;
                    }
                    if widget.capabilities & 1 << 1 != 0 {
                        let gain = unity(codec, group, node, parameter::INPUT_AMP).await;
                        let verb = SET_AMP | 0x7000 | (index & 0xf) << 8 | gain;
                        codec.command(node, verb).await?;
                    }
                }
                if widget.capabilities & 1 << 2 != 0 {
                    let gain = unity(codec, group, node, parameter::OUTPUT_AMP).await;
                    codec.command(node, SET_AMP | 0xb000 | gain).await?;
                }
                if widget.kind() == kind::CONVERTER {
                    codec.command(node, SET_FORMAT | u32::from(format)).await?;
                    codec
                        .command(node, SET_STREAM | u32::from(stream) << 4)
                        .await?;
                }
            }
            // Output, and the amplifier for headphones where there is one.
            let headphones = if capabilities & 1 << 3 != 0 { 0x80 } else { 0 };
            codec.command(pin, SET_PIN | 0x40 | headphones).await?;
            if capabilities & 1 << 16 != 0 {
                codec.command(pin, SET_EAPD | 0x02).await?;
            }
            outputs += 1;
        }
    }
    Some(outputs)
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeMap;

    use synordel_rt::exec::block_on;

    use super::*;

    /// Answers from a table, remembers what was set.
    #[derive(Default)]
    struct Fake {
        answers: BTreeMap<(u8, u32), u32>,
        set: Vec<(u8, u32)>,
    }

    impl Commands for Fake {
        async fn command(&mut self, node: u8, verb: u32) -> Option<u32> {
            let gets = [GET_PARAMETER, GET_CONNECTION, GET_CONFIGURATION];
            if gets.contains(&(verb & 0xf_ff00)) {
                return Some(self.answers.get(&(node, verb)).copied().unwrap_or(0));
            }
            self.set.push((node, verb));
            Some(0)
        }
    }

    impl Fake {
        fn parameter(&mut self, node: u8, parameter: u32, value: u32) {
            self.answers
                .insert((node, GET_PARAMETER | parameter), value);
        }

        fn widget(&mut self, node: u8, kind: u32, connections: &[u8]) {
            self.parameter(node, parameter::WIDGET, kind << 20 | 1 << 2 | 1 << 1);
            self.parameter(node, parameter::LIST_LENGTH, connections.len() as u32);
            let mut word = [0; 4];
            word[..connections.len()].copy_from_slice(connections);
            self.answers
                .insert((node, GET_CONNECTION), u32::from_le_bytes(word));
        }

        fn pin(&mut self, node: u8, connections: &[u8], configuration: u32) {
            self.widget(node, kind::PIN, connections);
            self.parameter(node, parameter::PIN, 1 << 4 | 1 << 16);
            self.answers
                .insert((node, GET_CONFIGURATION), configuration);
        }
    }

    /// Converter 2, mixer 3, pins: speaker 4, microphone 5, unused jack 6.
    fn laptop() -> Fake {
        let mut codec = Fake::default();
        codec.parameter(0, parameter::NODES, 1 << 16 | 1);
        codec.parameter(1, parameter::GROUP_TYPE, 1);
        codec.parameter(1, parameter::NODES, 2 << 16 | 5);
        codec.parameter(1, parameter::OUTPUT_AMP, 0x57);
        codec.widget(2, kind::CONVERTER, &[]);
        codec.widget(3, kind::MIXER, &[2]);
        codec.pin(4, &[3], 1 << 20);
        codec.pin(5, &[3], 0xa << 20);
        codec.pin(6, &[3], 1 << 30);
        codec
    }

    #[test]
    fn the_speaker_gets_a_way_from_the_converter() {
        let mut codec = laptop();
        assert_eq!(block_on(set_up(&mut codec, 1, 0x11)), Some(1));
        let set = |node, verb| codec.set.contains(&(node, verb));
        assert!(set(2, SET_FORMAT | 0x11) && set(2, SET_STREAM | 0x10));
        assert!(set(4, SET_PIN | 0x40) && set(4, SET_EAPD | 2));
        // Amplifiers at 0 dB of the group.
        assert!(set(2, SET_AMP | 0xb057) && set(3, SET_AMP | 0xb057));
        assert!(!codec.set.iter().any(|&(node, _)| node == 5 || node == 6));
    }

    #[test]
    fn a_graph_in_circles_ends() {
        let mut codec = laptop();
        codec.widget(3, kind::SELECTOR, &[3, 4]);
        assert_eq!(block_on(set_up(&mut codec, 1, 0x11)), Some(0));
    }
}
