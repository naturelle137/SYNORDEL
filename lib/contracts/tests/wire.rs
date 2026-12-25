//! The wire format: fixed examples, random round trips, hostile input.

use synordel_contracts::common::{ObjectId, Origin, Property, Rect, Value};
use synordel_contracts::example::counter::{Info, Mode, Reading};
use synordel_contracts::manifest::{
    ComponentSpec, GrantKind, GrantSpec, Manifest, PciMatch, Restart,
};
use synordel_contracts::storage::{ObjectInfo, Query, VersionId};
use synordel_contracts::{common::ContentHash, startup};
use synordel_idl::wire::{self, MAX_DEPTH, decode_message, encode_message, from_bytes, to_bytes};
use synordel_idl::{Decode, DecodeError, Encode, EncodeError};
use synordel_sys::{Event, Handle, raw::host};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() >> 16) as usize % limit
    }

    fn list<T>(&mut self, limit: usize, make: impl Fn(&mut Self) -> T) -> Vec<T> {
        (0..self.below(limit)).map(|_| make(self)).collect()
    }

    fn option<T>(&mut self, make: impl Fn(&mut Self) -> T) -> Option<T> {
        self.below(2).eq(&0).then(|| make(self))
    }

    fn text(&mut self) -> String {
        const CHARACTERS: [char; 6] = ['a', 'Z', ' ', 'ä', '€', '𝄞'];
        let characters = self.list(12, |random| CHARACTERS[random.below(6)]);
        characters.into_iter().collect()
    }

    fn id(&mut self) -> ObjectId {
        let mut bytes = [0; 16];
        bytes.fill_with(|| self.next() as u8);
        ObjectId { bytes }
    }

    fn hash(&mut self) -> VersionId {
        let mut bytes = [0; 32];
        bytes.fill_with(|| self.next() as u8);
        VersionId {
            hash: ContentHash { bytes },
        }
    }

    fn value(&mut self, depth: u32) -> Value {
        match self.below(if depth == 0 { 8 } else { 9 }) {
            0 => Value::None,
            1 => Value::Bool(self.below(2) == 0),
            2 => Value::Int(self.next() as i64),
            3 => Value::Float(self.next() as f64),
            4 => Value::Text(self.text()),
            5 => Value::Time(self.next() as i64),
            6 => Value::Object(self.id()),
            7 => Value::Bytes(self.list(40, |random| random.next() as u8)),
            _ => Value::List(self.list(5, |random| random.value(depth - 1))),
        }
    }

    fn property(&mut self) -> Property {
        Property {
            name: self.text(),
            value: self.value(4),
        }
    }

    fn object(&mut self) -> ObjectInfo {
        ObjectInfo {
            id: self.id(),
            kind: self.text(),
            name: self.text(),
            size: self.next(),
            created: self.next() as i64,
            modified: self.next() as i64,
            head: self.hash(),
            versions: self.next() as u32,
            branch: self.text(),
            properties: self.list(6, Random::property),
            recovery: self.below(2) == 0,
        }
    }

    fn query(&mut self) -> Query {
        Query {
            text: self.text(),
            kinds: self.list(4, Random::text),
            collection: self.option(Random::id),
            related_to: self.option(Random::id),
            include_recovery: self.below(2) == 0,
            limit: self.next() as u32,
            whole_words: self.below(2) == 0,
        }
    }

    fn reading(&mut self) -> Reading {
        match self.below(3) {
            0 => Reading::None,
            1 => Reading::Text(self.text()),
            _ => Reading::Pair(Info {
                name: self.text(),
                value: self.next(),
                tags: self.list(3, Random::text),
                note: self.option(Random::text),
            }),
        }
    }

    fn component(&mut self) -> ComponentSpec {
        ComponentSpec {
            id: self.text(),
            program: self.text(),
            label_de: self.text(),
            label_en: self.text(),
            icon: self.text(),
            application: self.below(2) == 0,
            multiple: self.below(2) == 0,
            opens: self.list(3, Random::text),
            provides: self.list(3, Random::text),
            grants: self.list(4, |random| GrantSpec {
                name: random.text(),
                kind: GrantKind::ALL[random.below(GrantKind::ALL.len())],
                provider: random.text(),
                contract: random.text(),
                mask: random.next() as u32,
                description_de: random.text(),
                description_en: random.text(),
                hosts: random.list(3, Random::text),
            }),
            pci: self.option(|random| PciMatch {
                class: random.next() as u8,
                subclass: random.next() as u8,
                interface: random.next() as u8,
                vendor: random.option(|random| random.next() as u16),
                devices: (0..random.below(3)).map(|_| random.next() as u16).collect(),
            }),
            class: self.text(),
            memory_limit: self.next(),
            restart: Restart::ALL[self.below(2)],
            autostart: self.below(2) == 0,
        }
    }
}

#[test]
fn format_is_fixed() {
    let info = Info {
        name: "ab".into(),
        value: 0x0102,
        tags: vec!["x".into(), String::new()],
        note: None,
    };
    #[rustfmt::skip]
    let expected = [
        2, 0, 0, 0, b'a', b'b',
        2, 1, 0, 0, 0, 0, 0, 0,
        2, 0, 0, 0, 1, 0, 0, 0, b'x', 0, 0, 0, 0,
        0,
    ];
    assert_eq!(to_bytes(&info).unwrap(), expected);
    assert_eq!(
        to_bytes(Reading::Text("z".into())).unwrap(),
        [1, 0, 0, 0, 1, 0, 0, 0, b'z']
    );
    assert_eq!(to_bytes(Mode::Running).unwrap(), [1, 0, 0, 0]);
    assert_eq!(to_bytes(Some(true)).unwrap(), [1, 1]);
    assert_eq!(to_bytes([1u16, 2]).unwrap(), [1, 0, 2, 0]);
    let rect = Rect {
        x: -1,
        y: 0,
        width: 1,
        height: 2,
    };
    assert_eq!(
        to_bytes(rect).unwrap(),
        [255, 255, 255, 255, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]
    );
}

/// Encodes, compares, and then damages the bytes. Whatever still decodes has
/// to encode to the same bytes again: there is one encoding per value.
fn exercise<T>(random: &mut Random, value: T)
where
    T: Decode + PartialEq + std::fmt::Debug,
    for<'a> &'a T: Encode,
{
    let bytes = to_bytes(&value).unwrap();
    assert_eq!(from_bytes::<T>(&bytes).unwrap(), value);
    assert!(bytes.len() >= T::MIN_SIZE);
    for _ in 0..20 {
        let mut damaged = bytes.clone();
        match random.below(4) {
            0 => damaged.truncate(random.below(bytes.len())),
            1 => damaged.push(0),
            2 => {
                let at = random.below(bytes.len());
                damaged[at] = random.next() as u8;
            }
            _ => {
                let at = random.below(bytes.len());
                let end = (at + 4).min(bytes.len());
                damaged[at..end].fill([0, 1, 0x7f, 0xff][random.below(4)]);
            }
        }
        match from_bytes::<T>(&damaged) {
            // NaNs differ from themselves, so compare the bytes only.
            Ok(value) => assert_eq!(to_bytes(&value).unwrap(), damaged),
            Err(_) => assert_ne!(damaged, bytes),
        }
    }
}

#[test]
fn random_values_survive_and_damage_is_noticed() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    for _ in 0..2000 {
        let value = random.value(6);
        exercise(&mut random, value);
        let object = random.object();
        exercise(&mut random, object);
        let query = random.query();
        exercise(&mut random, query);
        let reading = random.reading();
        exercise(&mut random, reading);
        let manifest = Manifest {
            version: random.text(),
            commit: random.text(),
            components: random.list(4, Random::component),
        };
        exercise(&mut random, manifest);
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut random = Random(77);
    for _ in 0..200_000 {
        // Small numbers make plausible lengths and variants.
        let bytes = random.list(80, |random| match random.below(4) {
            0 => random.next() as u8,
            1 => random.below(10) as u8,
            _ => 0,
        });
        let _ = from_bytes::<Value>(&bytes);
        let _ = from_bytes::<ObjectInfo>(&bytes);
        let _ = from_bytes::<Manifest>(&bytes);
        let _ = from_bytes::<Vec<Reading>>(&bytes);
    }
}

#[test]
fn lengths_are_not_trusted() {
    // Claims four billion elements; must fail before allocating for them.
    assert_eq!(
        from_bytes::<Vec<Value>>(&[0xff; 8]),
        Err(DecodeError::BadLength)
    );
    assert_eq!(
        from_bytes::<String>(&[5, 0, 0, 0, b'a']),
        Err(DecodeError::BadLength)
    );
    assert_eq!(
        from_bytes::<Vec<Handle>>(&[1, 0, 0, 0]),
        Err(DecodeError::BadLength)
    );
    assert_eq!(from_bytes::<u64>(&[0; 7]), Err(DecodeError::Truncated));
    assert_eq!(from_bytes::<u8>(&[0; 2]), Err(DecodeError::TrailingData));
    assert_eq!(from_bytes::<bool>(&[2]), Err(DecodeError::BadVariant));
    assert_eq!(
        from_bytes::<Origin>(&[4, 0, 0, 0]),
        Err(DecodeError::BadVariant)
    );
    assert_eq!(
        from_bytes::<String>(&[1, 0, 0, 0, 0xff]),
        Err(DecodeError::BadUtf8)
    );
}

fn nested(depth: u32) -> Value {
    (1..depth).fold(Value::None, |value, _| Value::List(vec![value]))
}

#[test]
fn nesting_is_limited() {
    let deepest = nested(MAX_DEPTH);
    let bytes = to_bytes(&deepest).unwrap();
    assert_eq!(from_bytes::<Value>(&bytes), Ok(deepest));
    assert_eq!(to_bytes(nested(MAX_DEPTH + 1)), Err(EncodeError::TooDeep));

    // The same message made by hand, and one that would exhaust the stack.
    for depth in [MAX_DEPTH, 8000] {
        let mut bytes = [8, 0, 0, 0, 1, 0, 0, 0].repeat(depth as usize);
        bytes.extend([0; 4]);
        assert_eq!(from_bytes::<Value>(&bytes), Err(DecodeError::TooDeep));
    }
}

#[test]
fn capabilities_travel_in_order_and_never_leak() {
    let startup = |count: usize| startup::Startup {
        component: "x".into(),
        arguments: Vec::new(),
        grants: (0..count)
            .map(|index| startup::Grant {
                name: format!("grant-{index}"),
                capability: Event::create().unwrap().into(),
            })
            .collect(),
    };
    let original = startup(16);
    let koids: Vec<u64> = original
        .grants
        .iter()
        .map(|grant| grant.capability.koid().unwrap())
        .collect();
    let mut message = encode_message(original).unwrap();
    let missing = message.handles.pop().unwrap();
    assert_eq!(
        decode_message::<startup::Startup>(message).unwrap_err(),
        DecodeError::MissingHandle
    );
    // The failed decoder has closed what it had taken.
    assert!(missing.inspect().is_ok());
    drop(missing);

    let message = encode_message(startup(16)).unwrap();
    let decoded: startup::Startup = decode_message(message).unwrap();
    assert_eq!(decoded.grants.len(), koids.len());
    assert!(
        decoded
            .grants
            .is_sorted_by_key(|grant| { grant.capability.koid().unwrap() })
    );
    let mut message = encode_message(decoded).unwrap();
    message.handles.push(Event::create().unwrap().into());
    assert_eq!(
        decode_message::<startup::Startup>(message).unwrap_err(),
        DecodeError::TrailingData
    );

    let before = host::open_handles();
    assert_eq!(
        encode_message(startup(17)).unwrap_err(),
        EncodeError::TooManyHandles
    );
    // Other tests run in parallel but keep only a few handles open.
    assert!(host::open_handles() < before + 10);
}

#[test]
fn messages_have_a_maximum_size() {
    let bytes = vec![0u8; wire::MAX_VALUE_BYTES];
    assert_eq!(to_bytes(&bytes), Err(EncodeError::TooLarge));
    assert!(encode_message(&bytes[..65_532]).is_ok());
    assert_eq!(encode_message(&bytes[..65_533]), Err(EncodeError::TooLarge));
}

#[test]
fn every_contract_file_is_included() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
    let mut files: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sidl"))
        .collect();
    files.sort();
    assert_eq!(files, synordel_contracts::FILES);
}

#[test]
fn enums_order_by_severity() {
    use synordel_contracts::actions::Effect;
    assert!(Effect::Observe < Effect::Reversible && Effect::Reversible < Effect::Irreversible);
    assert_eq!(Effect::default(), Effect::Observe);
}
