//! The folder against a 9P2000.L server in memory, which can also misbehave.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::exchange::exchange::{ExchangeError, Problem};
use synordel_exchange::{Folder, MAX_FILES, Wire, is_plain_name};
use synordel_rt::exec::block_on;

#[derive(Clone)]
enum Node {
    Folder,
    File(Vec<u8>),
    Link,
    Pipe,
    Secret,
}

/// Damage to the next reply of a kind.
#[derive(Clone, Copy, PartialEq)]
enum Damage {
    None,
    Silent,
    Short,
    Kind,
    Endless,
}

struct Server {
    /// By path; the root is not listed.
    tree: BTreeMap<Vec<Vec<u8>>, Node>,
    fids: BTreeMap<u32, Vec<Vec<u8>>>,
    damage: Rc<Cell<Damage>>,
    /// Opened what is not a plain file or folder.
    trapped: Rc<Cell<bool>>,
}

fn reply(kind: u8, tag: [u8; 2], body: &[u8]) -> Vec<u8> {
    let mut out = ((7 + body.len()) as u32).to_le_bytes().to_vec();
    out.push(kind);
    out.extend(tag);
    out.extend(body);
    out
}

fn path(text: &[u8]) -> Vec<Vec<u8>> {
    text.split(|&b| b == b'/').map(<[u8]>::to_vec).collect()
}

impl Server {
    fn node(&self, at: &[Vec<u8>]) -> Option<&Node> {
        match at.is_empty() {
            true => Some(&Node::Folder),
            false => self.tree.get(at),
        }
    }

    fn answer(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>, u32> {
        let u32_at = |at: usize| u32::from_le_bytes(body[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(body[at..at + 8].try_into().unwrap());
        Ok(match kind {
            100 => {
                let mut out = 8192u32.to_le_bytes().to_vec();
                out.extend([8, 0]);
                out.extend(b"9P2000.L");
                out
            }
            104 => {
                self.fids.insert(u32_at(0), Vec::new());
                vec![0; 13]
            }
            110 => {
                let (from, to) = (u32_at(0), u32_at(4));
                let count = u16::from_le_bytes([body[8], body[9]]);
                let mut at = self.fids[&from].clone();
                let mut rest = &body[10..];
                let mut steps = 0u16;
                for _ in 0..count {
                    let length = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    let name = rest[2..2 + length].to_vec();
                    rest = &rest[2 + length..];
                    assert!(name != b".." && !name.contains(&b'/'), "leaves the folder");
                    if !matches!(self.node(&at), Some(Node::Folder)) {
                        break;
                    }
                    at.push(name);
                    if self.node(&at).is_none() {
                        break;
                    }
                    steps += 1;
                }
                if steps == count {
                    assert!(!self.fids.contains_key(&to), "a fid was not given back");
                    self.fids.insert(to, at);
                } else if steps == 0 {
                    return Err(2);
                }
                let mut out = steps.to_le_bytes().to_vec();
                out.resize(2 + 13 * usize::from(steps), 0);
                out
            }
            120 => {
                self.fids.remove(&u32_at(0)).ok_or(9u32)?;
                Vec::new()
            }
            24 => {
                let node = self.node(&self.fids[&u32_at(0)]).ok_or(2u32)?;
                let (mode, size): (u32, u64) = match node {
                    Node::Folder => (0o040755, 4096),
                    Node::File(data) => (0o100644, data.len() as u64),
                    Node::Secret => (0o100000, 4),
                    Node::Link => (0o120777, 4),
                    Node::Pipe => (0o010644, 0),
                };
                let mut out = vec![0; 8 + 13];
                out.extend(mode.to_le_bytes());
                out.extend([0; 24]);
                out.extend(size.to_le_bytes());
                out.extend([0; 32]);
                out.extend(1_700_000_000u64.to_le_bytes());
                out.extend(5u64.to_le_bytes());
                out.extend([0; 32]);
                out
            }
            12 => {
                match self.node(&self.fids[&u32_at(0)]) {
                    Some(Node::Folder | Node::File(_)) => {}
                    Some(Node::Secret) => return Err(13),
                    _ => self.trapped.set(true),
                }
                vec![0; 17]
            }
            40 => {
                let at = self.fids[&u32_at(0)].clone();
                let offset = u64_at(4) as usize;
                let limit = u32_at(12) as usize;
                let names = [b".".to_vec(), b"..".to_vec()].into_iter().chain(
                    self.tree
                        .keys()
                        .filter(|key| key.len() == at.len() + 1 && key.starts_with(&at))
                        .map(|key| key.last().unwrap().clone()),
                );
                let mut entries = Vec::new();
                for (index, name) in names.enumerate().skip(offset) {
                    let mut entry = vec![0; 13];
                    let next = match self.damage.get() {
                        Damage::Endless => 0,
                        _ => index as u64 + 1,
                    };
                    entry.extend(next.to_le_bytes());
                    entry.push(8);
                    entry.extend((name.len() as u16).to_le_bytes());
                    entry.extend(name);
                    if entries.len() + entry.len() > limit {
                        break;
                    }
                    entries.extend(entry);
                }
                let mut out = (entries.len() as u32).to_le_bytes().to_vec();
                out.extend(entries);
                out
            }
            116 => {
                let Some(Node::File(data)) = self.node(&self.fids[&u32_at(0)]) else {
                    return Err(5);
                };
                let offset = (u64_at(4) as usize).min(data.len());
                let end = data.len().min(offset + u32_at(12) as usize);
                let mut out = ((end - offset) as u32).to_le_bytes().to_vec();
                out.extend(&data[offset..end]);
                out
            }
            other => panic!("message {other}"),
        })
    }
}

impl Wire for Server {
    async fn call(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        assert_eq!(
            request.len(),
            u32::from_le_bytes(request[..4].try_into().unwrap()) as usize
        );
        let (kind, tag) = (request[4], [request[5], request[6]]);
        let mut out = match self.answer(kind, &request[7..]) {
            Ok(body) => reply(kind + 1, tag, &body),
            Err(number) => reply(7, tag, &number.to_le_bytes()),
        };
        match self.damage.get() {
            Damage::Silent => return None,
            Damage::Short => out.truncate(out.len() - 1),
            Damage::Kind => out[4] = 99,
            _ => {}
        }
        Some(out)
    }
}

struct Host {
    folder: Folder<Server>,
    damage: Rc<Cell<Damage>>,
    trapped: Rc<Cell<bool>>,
}

fn host(files: &[(&[u8], Node)]) -> Host {
    let damage = Rc::new(Cell::new(Damage::None));
    let trapped = Rc::new(Cell::new(false));
    let server = Server {
        tree: files
            .iter()
            .map(|(name, node)| (path(name), node.clone()))
            .collect(),
        fids: BTreeMap::new(),
        damage: damage.clone(),
        trapped: trapped.clone(),
    };
    Host {
        folder: block_on(Folder::attach(server)).unwrap(),
        damage,
        trapped,
    }
}

fn file(data: &[u8]) -> Node {
    Node::File(data.to_vec())
}

fn read(host: &mut Host, path: &str, limit: u64) -> Result<Vec<u8>, ExchangeError> {
    let mut data = Vec::new();
    let length = block_on(host.folder.read(path, limit, |offset, part| {
        assert_eq!(offset as usize, data.len());
        data.extend(part);
        true
    }))?;
    assert_eq!(length as usize, data.len());
    Ok(data)
}

#[test]
fn files_of_the_folder_and_below() {
    let big = vec![7; 100_000];
    let mut host = host(&[
        (b"z.txt", file(b"last")),
        ("Grüße".as_bytes(), Node::Folder),
        ("Grüße/ä.md".as_bytes(), file(b"hallo")),
        (b".hidden", file(b"x")),
        (b"empty", file(b"")),
        (b"big", Node::File(big.clone())),
    ]);
    let (files, truncated) = block_on(host.folder.list()).unwrap();
    assert!(!truncated);
    let found: Vec<(&str, u64)> = files.iter().map(|f| (f.path.as_str(), f.size)).collect();
    assert_eq!(
        found,
        [
            ("Grüße/ä.md", 5),
            ("big", 100_000),
            ("empty", 0),
            ("z.txt", 4)
        ]
    );
    assert_eq!(files[0].modified, 1_700_000_000_000_000_005);
    assert_eq!(read(&mut host, "Grüße/ä.md", 5).unwrap(), b"hallo");
    assert_eq!(read(&mut host, "big", 100_000).unwrap(), big);
    assert_eq!(read(&mut host, "empty", 0).unwrap(), b"");
    assert_eq!(read(&mut host, "big", 99_999), Err(ExchangeError::TooLarge));
    assert_eq!(read(&mut host, "gone", 10), Err(ExchangeError::Gone));
    assert_eq!(read(&mut host, "z.txt/x", 10), Err(ExchangeError::Gone));
}

#[test]
fn nothing_but_plain_files_is_opened() {
    let mut host = host(&[
        (b"link", Node::Link),
        (b"pipe", Node::Pipe),
        (b"secret", Node::Secret),
        (b"new\nline", file(b"x")),
        (b"latin\xfc", file(b"x")),
        ("cod\u{202e}fdp.exe".as_bytes(), file(b"x")),
        (b"fine", file(b"x")),
    ]);
    let (files, _) = block_on(host.folder.list()).unwrap();
    let problem = |name: &str| files.iter().find(|f| f.path == name).map(|f| f.problem);
    assert_eq!(problem("link"), Some(Problem::Link));
    assert_eq!(problem("pipe"), Some(Problem::Special));
    assert_eq!(problem("new\u{fffd}line"), Some(Problem::Name));
    assert_eq!(problem("latin\u{fffd}"), Some(Problem::Name));
    assert_eq!(problem("cod\u{fffd}fdp.exe"), Some(Problem::Name));
    assert_eq!(problem("fine"), Some(Problem::None));
    assert_eq!(read(&mut host, "link", 100), Err(ExchangeError::NotAFile));
    assert_eq!(read(&mut host, "pipe", 100), Err(ExchangeError::NotAFile));
    assert_eq!(
        read(&mut host, "secret", 100),
        Err(ExchangeError::Unreadable)
    );
    for path in [
        "..",
        "a/../b",
        "/etc/passwd",
        "",
        "a//b",
        "new\nline",
        "a/b/c/d/e",
    ] {
        assert_eq!(
            read(&mut host, path, 100),
            Err(ExchangeError::BadPath),
            "{path}"
        );
    }
    assert!(!host.trapped.get());
}

#[test]
fn plain_names() {
    for name in ["a", "Grüße (1).txt", "👨\u{200d}👩.png", "..."] {
        assert!(is_plain_name(name), "{name}");
    }
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a\0",
        "\u{7}",
        "a\u{200f}b",
        "\u{feff}x",
    ] {
        assert!(!is_plain_name(name), "{name:?}");
    }
}

#[test]
fn long_and_deep_folders_end() {
    let names: Vec<String> = (0..MAX_FILES + 5).map(|n| format!("f{n:05}")).collect();
    let many: Vec<(&[u8], Node)> = names.iter().map(|n| (n.as_bytes(), file(b""))).collect();
    let (files, truncated) = block_on(host(&many).folder.list()).unwrap();
    assert_eq!((files.len(), truncated), (MAX_FILES, true));

    let mut deep = host(&[
        (b"a", Node::Folder),
        (b"a/b", Node::Folder),
        (b"a/b/c", Node::Folder),
        (b"a/b/c/seen", file(b"")),
        (b"a/b/c/d", Node::Folder),
        (b"a/b/c/d/unseen", file(b"")),
    ]);
    let (files, truncated) = block_on(deep.folder.list()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a/b/c/seen");
    assert!(truncated);
}

#[test]
fn a_server_that_misbehaves_fails_the_request_only() {
    let mut host = host(&[(b"a", file(b"x"))]);
    for damage in [Damage::Silent, Damage::Short, Damage::Kind] {
        host.damage.set(damage);
        assert_eq!(block_on(host.folder.list()), Err(ExchangeError::Device));
        assert_eq!(read(&mut host, "a", 9), Err(ExchangeError::Device));
        host.damage.set(Damage::None);
        // The real server would not have kept the fid.
    }
    host.damage.set(Damage::Endless);
    let (_, truncated) = block_on(host.folder.list()).unwrap();
    assert!(truncated);
}
