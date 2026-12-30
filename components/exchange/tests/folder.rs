//! The folder against a 9P2000.L server in memory, which can also misbehave.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange::Problem;
use synordel_contracts::exchange::exchange_writer::Found;
use synordel_exchange::{Folder, MAX_FILES, PART, Wire, is_plain_name};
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

type Tree = Rc<RefCell<BTreeMap<Vec<Vec<u8>>, Node>>>;

/// What the host of the folder is like.
#[derive(Default)]
struct Disk {
    /// Bytes that can still be written.
    room: Cell<Option<usize>>,
    read_only: Cell<bool>,
    no_links: Cell<bool>,
}

struct Server {
    disk: Rc<Disk>,
    /// By path; the root is not listed.
    tree: Tree,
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
    fn node(&self, at: &[Vec<u8>]) -> Option<Node> {
        match at.is_empty() {
            true => Some(Node::Folder),
            false => self.tree.borrow().get(at).cloned(),
        }
    }

    fn child(&self, fid: u32, name: &[u8]) -> Vec<Vec<u8>> {
        assert!(name != b".." && !name.contains(&b'/'), "leaves the folder");
        let mut at = self.fids[&fid].clone();
        at.push(name.to_vec());
        at
    }

    fn writable(&self) -> Result<(), u32> {
        match self.disk.read_only.get() {
            true => Err(30),
            false => Ok(()),
        }
    }

    fn answer(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>, u32> {
        let u32_at = |at: usize| u32::from_le_bytes(body[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(body[at..at + 8].try_into().unwrap());
        let string = |at: usize| {
            let length = usize::from(u16::from_le_bytes([body[at], body[at + 1]]));
            (body[at + 2..at + 2 + length].to_vec(), at + 2 + length)
        };
        Ok(match kind {
            14 => {
                self.writable()?;
                let (name, _) = string(4);
                let at = self.child(u32_at(0), &name);
                if self.node(&at).is_some() {
                    return Err(17);
                }
                self.tree
                    .borrow_mut()
                    .insert(at.clone(), Node::File(Vec::new()));
                self.fids.insert(u32_at(0), at);
                vec![0; 17]
            }
            118 => {
                let data = &body[16..16 + u32_at(12) as usize];
                if let Some(room) = self.disk.room.get() {
                    if data.len() > room {
                        return Err(28);
                    }
                    self.disk.room.set(Some(room - data.len()));
                }
                let at = self.fids[&u32_at(0)].clone();
                let mut tree = self.tree.borrow_mut();
                let Some(Node::File(file)) = tree.get_mut(&at) else {
                    return Err(5);
                };
                assert_eq!(file.len() as u64, u64_at(4));
                file.extend(data);
                (data.len() as u32).to_le_bytes().to_vec()
            }
            50 => Vec::new(),
            72 => {
                self.writable()?;
                let (name, _) = string(4);
                let at = self.child(u32_at(0), &name);
                if self.node(&at).is_some() {
                    return Err(17);
                }
                self.tree.borrow_mut().insert(at, Node::Folder);
                vec![0; 13]
            }
            70 => {
                self.writable()?;
                if self.disk.no_links.get() {
                    return Err(1);
                }
                let (name, _) = string(8);
                let at = self.child(u32_at(0), &name);
                if self.node(&at).is_some() {
                    return Err(17);
                }
                let file = self.node(&self.fids[&u32_at(4)]).ok_or(2u32)?;
                self.tree.borrow_mut().insert(at, file);
                Vec::new()
            }
            74 => {
                self.writable()?;
                let (from, next) = string(4);
                let (to, _) = string(next + 4);
                let into = u32::from_le_bytes(body[next..next + 4].try_into().unwrap());
                let (from, to) = (self.child(u32_at(0), &from), self.child(into, &to));
                let file = self.tree.borrow_mut().remove(&from).ok_or(2u32)?;
                self.tree.borrow_mut().insert(to, file);
                Vec::new()
            }
            76 => {
                self.writable()?;
                let (name, _) = string(4);
                let at = self.child(u32_at(0), &name);
                let inside = |key: &Vec<Vec<u8>>| key.len() > at.len() && key.starts_with(&at);
                if self.tree.borrow().keys().any(inside) {
                    return Err(39);
                }
                self.tree.borrow_mut().remove(&at).ok_or(2u32)?;
                Vec::new()
            }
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
                let tree = self.tree.borrow();
                let names = [b".".to_vec(), b"..".to_vec()].into_iter().chain(
                    tree.keys()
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
    disk: Rc<Disk>,
    tree: Tree,
}

fn host(files: &[(&[u8], Node)]) -> Host {
    let damage = Rc::new(Cell::new(Damage::None));
    let trapped = Rc::new(Cell::new(false));
    let disk = Rc::new(Disk::default());
    let tree: Tree = Rc::new(RefCell::new(
        files
            .iter()
            .map(|(name, node)| (path(name), node.clone()))
            .collect(),
    ));
    let server = Server {
        disk: disk.clone(),
        tree: tree.clone(),
        fids: BTreeMap::new(),
        damage: damage.clone(),
        trapped: trapped.clone(),
    };
    Host {
        folder: block_on(Folder::attach(server)).unwrap(),
        damage,
        trapped,
        disk,
        tree,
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

fn stage(host: &mut Host, path: &str, data: &[u8], replace: bool) -> Result<(), ExchangeError> {
    block_on(
        host.folder
            .stage(path, data.len() as u64, replace, |offset, part| {
                let offset = offset as usize;
                part.copy_from_slice(&data[offset..offset + part.len()]);
                true
            }),
    )
}

/// Every path of the server with the content of the files.
fn all(host: &Host) -> Vec<(String, Option<Vec<u8>>)> {
    let tree = host.tree.borrow();
    tree.iter()
        .map(|(path, node)| {
            let name = String::from_utf8(path.join(&b'/')).unwrap();
            match node {
                Node::File(data) => (name, Some(data.clone())),
                _ => (name, None),
            }
        })
        .collect()
}

fn entry(name: &str, data: &[u8]) -> (String, Option<Vec<u8>>) {
    (name.into(), Some(data.to_vec()))
}

#[test]
fn staged_files_get_their_names_together() {
    for no_links in [false, true] {
        let mut host = host(&[(b"old", file(b"before"))]);
        host.disk.no_links.set(no_links);
        let big: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
        stage(&mut host, "Urlaub/Sub/big", &big, false).unwrap();
        stage(&mut host, "Urlaub/leer", b"", false).unwrap();
        stage(&mut host, "old", b"after", true).unwrap();
        // Nothing is under its name before.
        assert!(
            all(&host)
                .iter()
                .all(|(name, data)| data.is_none() || name.contains(PART) || name == "old")
        );
        assert_eq!(block_on(host.folder.look("old")), Ok((Found::File, 6)));
        block_on(host.folder.publish()).unwrap();
        assert_eq!(
            all(&host),
            [
                ("Urlaub".into(), None),
                ("Urlaub/Sub".into(), None),
                entry("Urlaub/Sub/big", &big),
                entry("Urlaub/leer", b""),
                entry("old", b"after"),
            ],
            "no_links {no_links}"
        );
        assert_eq!(block_on(host.folder.look("Urlaub")), Ok((Found::Folder, 0)));
        assert_eq!(
            block_on(host.folder.look("gone/x")),
            Ok((Found::Nothing, 0))
        );
    }
}

#[test]
fn a_full_or_read_only_host_keeps_nothing() {
    for read_only in [false, true] {
        let mut host = host(&[(b"old", file(b"before"))]);
        stage(&mut host, "old", b"after", true).unwrap();
        let wanted = match read_only {
            true => {
                host.disk.read_only.set(true);
                ExchangeError::ReadOnly
            }
            false => {
                host.disk.room.set(Some(100_000));
                ExchangeError::NoSpace
            }
        };
        assert_eq!(
            stage(&mut host, "new/big", &vec![1; 150_000], false),
            Err(wanted)
        );
        host.disk.read_only.set(false);
        block_on(host.folder.discard());
        assert_eq!(all(&host), [entry("old", b"before")], "{read_only}");
    }
}

#[test]
fn what_is_there_is_replaced_only_when_said() {
    let mut host = host(&[(b"a", file(b"theirs")), (b"dir", Node::Folder)]);
    stage(&mut host, "b", b"mine", false).unwrap();
    // It appeared after it was looked at.
    stage(&mut host, "a", b"mine", false).unwrap();
    assert_eq!(block_on(host.folder.publish()), Err(ExchangeError::Exists));
    block_on(host.folder.discard());
    let before = [entry("a", b"theirs"), ("dir".into(), None)];
    assert_eq!(all(&host), before, "not even `b`");
    stage(&mut host, "dir", b"x", true).unwrap();
    assert_eq!(block_on(host.folder.publish()), Err(ExchangeError::Exists));
    block_on(host.folder.discard());
    assert_eq!(
        stage(&mut host, "a/b", b"x", false),
        Err(ExchangeError::Exists)
    );
    for path in [".hidden", "../x", "a//b", "new\nline", "a/b/c/d/e"] {
        assert_eq!(
            stage(&mut host, &path.replace("\\n", "\n"), b"x", false),
            Err(ExchangeError::BadPath),
            "{path}"
        );
    }
    assert_eq!(all(&host), before);
}

#[test]
fn a_listing_removes_what_a_switched_off_machine_left() {
    let left = format!("d/{PART}0123456789abcdef");
    let mut host = host(&[
        (b"d", Node::Folder),
        (left.as_bytes(), file(b"half")),
        (b"d/.keep", file(b"theirs")),
    ]);
    // What is being staged stays.
    stage(&mut host, "d/new", b"x", false).unwrap();
    let (files, _) = block_on(host.folder.list()).unwrap();
    assert!(files.is_empty());
    block_on(host.folder.publish()).unwrap();
    let names: Vec<String> = all(&host).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["d", "d/.keep", "d/new"]);
}
