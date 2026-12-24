//! Works on a store in a raw disk image, a partition of one, or a device.
//!
//! ```text
//! storectl <image> [--offset BYTES] [--size BYTES] <command>
//!   format [label] [--force]       create an empty store
//!   info                           identity, statistics, snapshots
//!   ls [text]                      objects, or search results
//!   show <id>                      one object with versions and relations
//!   put <kind> <name> <file>       add an object, `-` reads standard input
//!   get <id> [file]                content of the head
//!   collection <name> <id>…        a collection of objects
//!   snapshot <name>
//!   gc                             reclaim and compact all space
//!   check                          read everything, compare all structures
//! ```
//!
//! Numbers take the suffixes K, M, G. `check` ends with status 1 if it finds
//! damage, any failure with status 2.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use synordel_store::*;

/// A range of a file or device.
struct FileDisk {
    file: File,
    offset: u64,
    blocks: u64,
}

impl BlockIo for FileDisk {
    fn blocks(&self) -> u64 {
        self.blocks
    }
    async fn read(&self, block: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        self.file
            .read_exact_at(buf, self.at(block, buf.len())?)
            .map_err(|_| IoError)
    }
    async fn write(&self, block: u64, buf: &[u8]) -> std::result::Result<(), IoError> {
        self.file
            .write_all_at(buf, self.at(block, buf.len())?)
            .map_err(|_| IoError)
    }
    async fn flush(&self) -> std::result::Result<(), IoError> {
        self.file.sync_data().map_err(|_| IoError)
    }
}

impl FileDisk {
    fn at(&self, block: u64, len: usize) -> std::result::Result<u64, IoError> {
        if block + (len / BLOCK_SIZE) as u64 > self.blocks {
            return Err(IoError);
        }
        Ok(self.offset + block * BLOCK_SIZE as u64)
    }
}

struct Host;

impl Environment for Host {
    fn now(&self) -> i64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.map_or(0, |t| t.as_nanos() as i64)
    }
    fn random(&self, out: &mut [u8]) {
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(out))
            .expect("/dev/urandom is readable");
    }
}

type Failure = Box<dyn std::error::Error>;

fn number(text: &str) -> std::result::Result<u64, Failure> {
    let (digits, unit) = match text.chars().last() {
        Some('K') => (&text[..text.len() - 1], 1 << 10),
        Some('M') => (&text[..text.len() - 1], 1 << 20),
        Some('G') => (&text[..text.len() - 1], 1 << 30),
        _ => (text, 1),
    };
    Ok(digits.parse::<u64>()? * unit)
}

/// Removes `--name value` from the arguments.
fn option(args: &mut Vec<String>, name: &str) -> std::result::Result<Option<u64>, Failure> {
    let Some(at) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    args.remove(at);
    if at == args.len() {
        return Err(format!("{name} needs a value").into());
    }
    number(&args.remove(at)).map(Some)
}

fn object(text: &str) -> std::result::Result<ObjectId, Failure> {
    ObjectId::parse(text).ok_or_else(|| format!("`{text}` is not an object id").into())
}

fn cause(message: &str) -> Cause {
    Cause::new(Origin::System, "storectl", message)
}

fn uuid(id: &[u8; 16]) -> String {
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    parts.join("-")
}

async fn run(mut args: Vec<String>) -> std::result::Result<bool, Failure> {
    let offset = option(&mut args, "--offset")?.unwrap_or(0);
    let size = option(&mut args, "--size")?;
    let force = args.iter().any(|a| a == "--force");
    args.retain(|a| a != "--force");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let [path, command, rest @ ..] = &args[..] else {
        return Err("usage: storectl <image> [--offset N] [--size N] <command> …".into());
    };
    let reads_only = matches!(*command, "info" | "ls" | "show" | "get" | "check");
    let file = OpenOptions::new()
        .read(true)
        .write(!reads_only)
        .open(path)?;
    let length = match file.metadata()? {
        m if m.file_type().is_block_device() => {
            std::io::Seek::seek(&mut &file, std::io::SeekFrom::End(0))?
        }
        m => m.len(),
    };
    let available = length.checked_sub(offset).ok_or("offset behind the end")?;
    let size = size.unwrap_or(available);
    if size > available {
        return Err("the image is smaller than that; enlarge it first (truncate -s)".into());
    }
    let disk = FileDisk {
        file,
        offset,
        blocks: size / BLOCK_SIZE as u64,
    };

    if *command == "format" {
        if !force && !matches!(probe(&disk).await, Err(Error::NotAStore)) {
            return Err("there is a store already; use --force to destroy it".into());
        }
        let label = rest.first().copied().unwrap_or("Synordel").into();
        Store::format(&disk, &Host, FormatOptions { label, uuid: None }).await?;
        println!("{}", uuid(&probe(&disk).await?.uuid));
        return Ok(true);
    }

    let store = Store::mount(disk, Box::new(Host), Options::default()).await?;
    match (*command, rest) {
        ("info", []) => {
            let (d, s) = (store.device(), store.stats());
            println!("label         {}", d.label);
            println!("uuid          {}", uuid(&d.uuid));
            println!("format        {FORMAT_VERSION}");
            println!("generation    {}", d.generation);
            println!("objects       {}", s.objects);
            println!("versions      {}", s.versions);
            println!("chunks        {}", s.chunks);
            println!("used          {} of {} KiB", s.used >> 10, s.capacity >> 10);
            println!("deduplicated  {} KiB", s.deduplicated >> 10);
            for s in store.snapshots().await? {
                println!("snapshot      {} {}", s.generation, s.name);
            }
        }
        ("ls", text) => {
            let query = Query {
                text: text.join(" "),
                recovery: RecoveryFilter::Include,
                ..Query::default()
            };
            for o in store.query(&query).await? {
                let mark = if o.recovery { " (recovery)" } else { "" };
                println!("{} {:>10} {:<20} {}{mark}", o.id, o.size, o.kind, o.name);
            }
        }
        ("show", [id]) => {
            let id = object(id)?;
            println!("{:#?}", store.info(id).await?);
            for v in store.versions(id).await? {
                println!("{} {:>10} {} {}", v.id, v.size, v.branch, v.message);
            }
            for r in store.relations(id).await? {
                println!("{} {} {}", r.source, r.kind, r.target);
            }
        }
        ("put", [kind, name, file]) => {
            let mut input: Box<dyn Read> = match *file {
                "-" => Box::new(std::io::stdin()),
                file => Box::new(File::open(file)?),
            };
            let mut writer = store.writer();
            let mut buffer = vec![0; 1 << 20];
            loop {
                match input.read(&mut buffer)? {
                    0 => break,
                    n => writer.write(&buffer[..n]).await?,
                }
            }
            let content = writer.finish().await?;
            let made = store.create(kind, name, content, vec![], cause("import"));
            println!("{}", made.await?.value.id);
        }
        ("get", [id, file @ ..]) => {
            let mut out: Box<dyn Write> = match file {
                [file] => Box::new(File::create(file)?),
                _ => Box::new(std::io::stdout()),
            };
            let reader = store.open(object(id)?, None).await?;
            let mut buffer = vec![0; 1 << 20];
            let mut at = 0;
            while at < reader.size() {
                let n = reader.read_at(at, &mut buffer).await?;
                out.write_all(&buffer[..n])?;
                at += n as u64;
            }
            out.flush()?;
        }
        ("collection", [name, members @ ..]) => {
            let mut tx = store.begin(cause("import"));
            let id = tx.create("system/collection", name, "", vec![]).await?;
            for member in members {
                tx.relate(Relation {
                    source: id,
                    target: object(member)?,
                    kind: CONTAINS.into(),
                    origin: Origin::System,
                    confidence: 100,
                    time: 0,
                })?;
            }
            tx.commit().await?;
            println!("{id}");
        }
        ("snapshot", [name]) => println!("{}", store.snapshot(name).await?.value),
        ("gc", []) => {
            let before = store.stats().used;
            while store.gc_step(4096).await?.more {}
            let mut moved = 0;
            loop {
                let step = store.compact_step(256).await?;
                moved += step.done;
                if !step.more {
                    break;
                }
            }
            let freed = before.saturating_sub(store.stats().used);
            println!("{} KiB freed, {moved} chunks moved", freed >> 10);
        }
        ("check", []) => {
            let report = store.check().await?;
            for problem in &report.problems {
                println!("problem: {problem}");
            }
            let mut v = Verification::default();
            while !v.finished {
                store.verify_step(&mut v, 4096).await?;
            }
            println!(
                "{} pages, {} chunks, {} KiB of content read; {} pages and {} chunks damaged",
                v.pages,
                v.chunks,
                v.bytes >> 10,
                v.damaged_pages,
                v.damaged_chunks
            );
            return Ok(report.problems.is_empty() && v.damaged_pages + v.damaged_chunks == 0);
        }
        _ => return Err(format!("unknown command or arguments: {command}").into()),
    }
    Ok(true)
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect();
    match run_ready(run(args)) {
        Some(Ok(true)) => ExitCode::SUCCESS,
        Some(Ok(false)) => ExitCode::from(1),
        Some(Err(e)) => {
            eprintln!("storectl: {e}");
            ExitCode::from(2)
        }
        None => unreachable!("file access never waits"),
    }
}
