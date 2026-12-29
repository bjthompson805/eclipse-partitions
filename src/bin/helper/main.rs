//! eclipse-partitions-helper: the root side of eclipse-partitions. It reads
//! requests on stdin and answers on stdout (the protocol is in lib.rs), and
//! does every change itself, through gpart, newfs, newfs_msdos and zpool.
//!
//! What it refuses, whatever it is asked:
//!   - anything on macOS's own partitions: Apple's system partitions (iBoot,
//!     Recovery: gpart types it can't name) and APFS containers with macOS
//!     volumes (apfsinfo reads their roles; without apfsinfo, every APFS
//!     container is macOS's);
//!   - erasing, deleting or shrinking a partition in use (mounted, in an
//!     imported pool);
//!   - shrinking a UFS or ZFS file system, or resizing FAT or APFS, which
//!     FreeBSD can't do.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::Command;

mod space;

use eclipse_partitions::field;

/// Eclipse FreeBSD's APFS reader (its installer's): one "ROLE NAME" line per
/// volume, ROLE 0 for a volume with no role in macOS.
const APFSINFO: &str = "/usr/libexec/bsdinstall/apfsinfo";
/// Free space smaller than this (alignment gaps) isn't shown.
const MIN_FREE: u64 = 1 << 20;
/// The types a new partition may have.
const NEW_TYPES: &[&str] = &["freebsd-ufs", "freebsd-zfs", "freebsd-swap", "ms-basic-data"];

type R<T> = Result<T, String>;

fn run(cmd: &str, args: &[&str]) -> R<String> {
    let out = Command::new(cmd).args(args).output().map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() { format!("{cmd} {} failed", args.join(" ")) } else { err })
    }
}

/// A partition as GEOM has it, with what the helper found on it.
#[derive(Clone, Debug, Default)]
struct Provider {
    name: String,
    index: u32,
    start: u64,
    end: u64,
    kind: String,
    label: String,
    attrib: Vec<String>,
    open: bool,
    fs: String,
    fs_label: String,
    mount: String,
    protected: String,
}

#[derive(Clone, Debug, Default)]
struct Disk {
    name: String,
    descr: String,
    scheme: String,
    first: u64,
    last: u64,
    sector_size: u64,
    parts: Vec<Provider>,
}

/// The disks partitions go on: NVMe, SATA, USB and SD, not memory disks
/// or CDs.
fn disk_names() -> Vec<String> {
    let names = run("sysctl", &["-n", "kern.disks"]).unwrap_or_default();
    let mut v: Vec<String> = names
        .split_whitespace()
        .filter(|n| ["nda", "ada", "da", "nvd", "mmcsd", "vtbd", "sdda"].iter().any(|p| n.strip_prefix(p).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()) && !r.is_empty())))
        .map(str::to_owned)
        .collect();
    v.sort();
    v
}

/// "key: value" from GEOM's indented lines.
fn kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.trim().split_once(':')?;
    Some((k.trim(), v.trim()))
}

fn read_disk(name: &str) -> Disk {
    let mut d = Disk { name: name.to_owned(), sector_size: 512, ..Default::default() };
    for line in run("geom", &["disk", "list", name]).unwrap_or_default().lines() {
        match kv(line) {
            Some(("descr", v)) => d.descr = v.to_owned(),
            Some(("Sectorsize", v)) => d.sector_size = v.parse().unwrap_or(512),
            Some(("Mediasize", v)) if d.last == 0 => {
                let bytes: u64 = v.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
                d.last = (bytes / d.sector_size.max(1)).saturating_sub(1);
            }
            _ => {}
        }
    }
    let Ok(text) = run("geom", &["part", "list", name]) else { return d };
    let mut cur: Option<Provider> = None;
    let mut in_providers = false;
    for line in text.lines() {
        if line.starts_with("Providers:") {
            in_providers = true;
            continue;
        }
        if line.starts_with("Consumers:") {
            break;
        }
        if !in_providers {
            match kv(line) {
                Some(("scheme", v)) => d.scheme = v.to_owned(),
                Some(("first", v)) => d.first = v.parse().unwrap_or(0),
                Some(("last", v)) => d.last = v.parse().unwrap_or(d.last),
                _ => {}
            }
            continue;
        }
        // "1. Name: nda0p1" starts a provider.
        if let Some(rest) = line.split_once(". Name: ").map(|(_, n)| n) {
            if let Some(p) = cur.take() {
                d.parts.push(p);
            }
            cur = Some(Provider { name: rest.trim().to_owned(), ..Default::default() });
            continue;
        }
        let Some(p) = cur.as_mut() else { continue };
        match kv(line) {
            Some(("Mode", v)) => p.open = v != "r0w0e0",
            Some(("label", v)) => p.label = if v == "(null)" { String::new() } else { v.to_owned() },
            Some(("type", v)) => p.kind = v.to_owned(),
            Some(("index", v)) => p.index = v.parse().unwrap_or(0),
            Some(("start", v)) => p.start = v.parse().unwrap_or(0),
            Some(("end", v)) => p.end = v.parse().unwrap_or(0),
            Some(("attrib", v)) => p.attrib.push(v.to_owned()),
            _ => {}
        }
    }
    if let Some(p) = cur {
        d.parts.push(p);
    }
    d
}

/// What's mounted where (devices, and labels as /dev/gpt/<label>), and the
/// devices of imported pools.
fn mounts() -> (HashMap<String, String>, HashMap<String, String>) {
    let mut m = HashMap::new();
    for line in run("mount", &["-p"]).unwrap_or_default().lines() {
        let mut f = line.split_whitespace();
        if let (Some(dev), Some(at)) = (f.next(), f.next()) {
            if dev.starts_with("/dev/") {
                m.insert(dev.to_owned(), at.to_owned());
            }
        }
    }
    let mut pools = HashMap::new();
    let mut pool = String::new();
    for line in run("zpool", &["list", "-vHP"]).unwrap_or_default().lines() {
        let first = line.split('\t').find(|s| !s.is_empty()).unwrap_or_default();
        if !line.starts_with('\t') {
            pool = first.to_owned();
        } else if first.starts_with("/dev/") {
            pools.insert(first.to_owned(), pool.clone());
        }
    }
    (m, pools)
}

/// What's on a partition, where it's in use, and whether it's macOS's.
fn inspect(p: &mut Provider, mounts: &HashMap<String, String>, pools: &HashMap<String, String>) {
    let dev = format!("/dev/{}", p.name);
    let names = [dev.clone(), format!("/dev/gpt/{}", p.label)];
    if let Some(at) = names.iter().find_map(|n| mounts.get(n)) {
        p.mount = at.clone();
    } else if let Some(pool) = names.iter().find_map(|n| pools.get(n)) {
        p.mount = format!("pool {pool}");
    }
    if p.kind.starts_with('!') || (p.kind.starts_with("apple-") && p.kind != "apple-apfs") {
        p.protected = "Apple's system partition (iBoot or Recovery)".into();
        return;
    }
    match p.kind.as_str() {
        "apple-apfs" => {
            p.fs = "apfs".into();
            match run(APFSINFO, &[&dev]) {
                Ok(vols) => {
                    let mut names = Vec::new();
                    let mut roles = false;
                    for v in vols.lines() {
                        let (role, name) = v.split_once(' ').unwrap_or((v, ""));
                        roles |= role != "0";
                        names.push(name.to_owned());
                    }
                    p.fs_label = names.join(", ");
                    if roles {
                        p.protected = "macOS's own: its system, data or recovery volumes".into();
                    }
                }
                Err(_) => p.protected = "An APFS container this system can't read the volumes of: taken as macOS's".into(),
            }
        }
        "freebsd-zfs" => {
            p.fs = "zfs".into();
            let label = run("zdb", &["-l", &dev]).unwrap_or_default();
            p.fs_label = label.lines().find_map(|l| l.trim().strip_prefix("name: '")).map(|n| n.trim_end_matches('\'').to_owned()).unwrap_or_default();
            if p.fs_label.is_empty() {
                p.fs.clear();
            }
        }
        _ => {
            if let Ok(out) = run("fstyp", &["-l", &dev]) {
                let out = out.trim();
                let (fs, label) = out.split_once(' ').unwrap_or((out, ""));
                p.fs = fs.to_owned();
                p.fs_label = label.to_owned();
            }
        }
    }
}

fn read_all() -> Vec<Disk> {
    let (m, pools) = mounts();
    disk_names()
        .iter()
        .map(|n| {
            let mut d = read_disk(n);
            for p in &mut d.parts {
                inspect(p, &m, &pools);
            }
            d.parts.sort_by_key(|p| p.start);
            d
        })
        .collect()
}

/// The free stretches of `d`, in order.
fn free_space(d: &Disk) -> Vec<(u64, u64)> {
    if d.scheme.is_empty() {
        return Vec::new();
    }
    let min = MIN_FREE / d.sector_size.max(1);
    let mut free = Vec::new();
    let mut at = d.first;
    for p in &d.parts {
        if p.start > at && p.start - at >= min {
            free.push((at, p.start - 1));
        }
        at = at.max(p.end + 1);
    }
    if d.last >= at && d.last + 1 - at >= min {
        free.push((at, d.last));
    }
    free
}

fn list(out: &mut impl Write) -> R<()> {
    for d in read_all() {
        let _ = writeln!(out, "disk\t{}\t{}\t{}\t{}\t{}\t{}", d.name, field(&d.descr), d.scheme, d.first, d.last, d.sector_size);
        for p in &d.parts {
            let _ = writeln!(
                out,
                "part\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                d.name,
                p.index,
                p.start,
                p.end,
                field(&p.kind),
                field(&p.label),
                field(&p.attrib.join(",")),
                u8::from(p.open),
                field(&p.fs),
                field(&p.fs_label),
                field(&p.mount),
                field(&p.protected),
                space::free(&format!("/dev/{}", p.name), &p.fs, &p.mount).map(|b| b.to_string()).unwrap_or_default()
            );
        }
        for (s, e) in free_space(&d) {
            let _ = writeln!(out, "free\t{}\t{s}\t{e}", d.name);
        }
    }
    Ok(())
}

/// The disk and partition a request names, read afresh.
fn target(disk: &str, index: &str) -> R<(Disk, Provider)> {
    let index: u32 = index.parse().map_err(|_| format!("{index} is not a partition number"))?;
    let d = read_all().into_iter().find(|d| d.name == disk).ok_or_else(|| format!("There is no disk {disk}."))?;
    let p = d.parts.iter().find(|p| p.index == index).cloned().ok_or_else(|| format!("{disk} has no partition {index}."))?;
    if !p.protected.is_empty() {
        return Err(format!("Partition {index} is never changed: {}.", p.protected));
    }
    Ok((d, p))
}

fn not_open(p: &Provider) -> R<()> {
    if p.open {
        let at = if p.mount.is_empty() { "in use".to_owned() } else { format!("in use ({})", p.mount) };
        return Err(format!("Partition {} is {at}: unmount it (or export its pool) first.", p.index));
    }
    Ok(())
}

fn sectors(s: &str) -> R<u64> {
    s.parse().map_err(|_| format!("{s} is not a number of sectors"))
}

fn check_label(label: &str) -> R<()> {
    if label.len() > 36 || !label.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
        return Err("A label has up to 36 letters, digits, _ . and -.".into());
    }
    Ok(())
}

fn pools_in_use() -> Vec<String> {
    let mut v: Vec<String> = run("zpool", &["list", "-H", "-o", "name"]).unwrap_or_default().lines().map(str::to_owned).collect();
    for l in run("zpool", &["import"]).unwrap_or_default().lines() {
        if let Some(n) = l.trim().strip_prefix("pool: ") {
            v.push(n.to_owned());
        }
    }
    v
}

fn create(a: &[&str], out: &mut impl Write) -> R<()> {
    let [disk, start, count, kind, label] = a else { return Err("create DISK START SECTORS TYPE LABEL".into()) };
    let (start, count) = (sectors(start)?, sectors(count)?);
    if !NEW_TYPES.contains(kind) {
        return Err(format!("A new partition is one of {}.", NEW_TYPES.join(", ")));
    }
    check_label(label)?;
    let d = read_all().into_iter().find(|d| d.name == *disk).ok_or_else(|| format!("There is no disk {disk}."))?;
    if count == 0 || !free_space(&d).iter().any(|(s, e)| start >= *s && start + count - 1 <= *e) {
        return Err("The new partition must fit in free space.".into());
    }
    let (b, s) = (start.to_string(), count.to_string());
    let mut args = vec!["add", "-a", "4k", "-b", &b, "-s", &s, "-t", kind];
    if !label.is_empty() {
        args.extend(["-l", label]);
    }
    args.push(disk);
    run("gpart", &args)?;
    // Its number, for a format straight after: the partition that starts
    // where asked (aligned up to 4 KiB).
    let d = read_disk(disk);
    let slack = 4096 / d.sector_size.max(1);
    if let Some(p) = d.parts.iter().find(|p| p.start >= start && p.start <= start + slack) {
        let _ = writeln!(out, "created\t{}", p.index);
    }
    Ok(())
}

fn delete(a: &[&str]) -> R<()> {
    let [disk, index] = a else { return Err("delete DISK INDEX".into()) };
    let (_, p) = target(disk, index)?;
    not_open(&p)?;
    run("gpart", &["delete", "-i", index, disk]).map(|_| ())
}

fn format(a: &[&str]) -> R<()> {
    let [disk, index, fs, label] = a else { return Err("format DISK INDEX FS LABEL".into()) };
    let (_, p) = target(disk, index)?;
    not_open(&p)?;
    let dev = format!("/dev/{}", p.name);
    match *fs {
        "ufs" => {
            check_label(label)?;
            run("gpart", &["modify", "-i", index, "-t", "freebsd-ufs", disk])?;
            let mut args = vec!["-U", "-j"];
            if !label.is_empty() {
                args.extend(["-L", label]);
            }
            args.push(&dev);
            run("newfs", &args).map(|_| ())
        }
        "fat32" => {
            if label.len() > 11 || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return Err("A FAT volume name has up to 11 letters, digits, _ and -.".into());
            }
            run("gpart", &["modify", "-i", index, "-t", "ms-basic-data", disk])?;
            let upper = label.to_ascii_uppercase();
            let mut args = vec!["-F", "32"];
            if !upper.is_empty() {
                args.extend(["-L", &upper]);
            }
            args.push(&dev);
            run("newfs_msdos", &args).map(|_| ())
        }
        "zfs" => {
            let pool = *label;
            if !pool.starts_with(|c: char| c.is_ascii_lowercase()) || !pool.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
                return Err("A pool name starts with a lowercase letter and has letters, digits, _ . and - only.".into());
            }
            if pools_in_use().iter().any(|n| n == pool) && p.fs_label != pool {
                return Err(format!("Pool {pool} is in use on another partition; each needs a name of its own."));
            }
            run("gpart", &["modify", "-i", index, "-t", "freebsd-zfs", disk])?;
            let _ = run("zpool", &["labelclear", "-f", &dev]);
            run("zpool", &["create", "-f", "-o", "ashift=12", "-O", "compression=lz4", "-O", "atime=off", pool, &dev])?;
            // Not left imported: it mounts where it's imported (zpool import).
            run("zpool", &["export", pool]).map(|_| ())
        }
        f => Err(format!("{f} is not ufs, fat32 or zfs")),
    }
}

fn resize(a: &[&str]) -> R<()> {
    let [disk, index, count] = a else { return Err("resize DISK INDEX SECTORS".into()) };
    let count = sectors(count)?;
    let (d, p) = target(disk, index)?;
    let now = p.end + 1 - p.start;
    // As far as the free space right after it.
    let max_end = free_space(&d).iter().find(|(s, _)| *s == p.end + 1).map(|(_, e)| *e).unwrap_or(p.end);
    if count == 0 || p.start + count - 1 > max_end {
        return Err("It can grow only into the free space right after it.".into());
    }
    match p.fs.as_str() {
        "ufs" | "zfs" if count < now => return Err(format!("{} can't be made smaller; only grown.", eclipse_partitions::fs_name(&p.fs))),
        "ufs" | "zfs" | "" => {}
        f => return Err(format!("FreeBSD can't resize {}.", eclipse_partitions::fs_name(f))),
    }
    if count < now {
        not_open(&p)?;
    }
    let c = count.to_string();
    run("gpart", &["resize", "-i", index, "-a", "4k", "-s", &c, disk])?;
    let dev = format!("/dev/{}", p.name);
    match p.fs.as_str() {
        "ufs" => run("growfs", &["-y", &dev]).map(|_| ()),
        "zfs" => match p.mount.strip_prefix("pool ") {
            Some(pool) => run("zpool", &["online", "-e", pool, &dev]).map(|_| ()),
            // Not imported: it grows when imported with autoexpand, or zpool online -e.
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

fn label(a: &[&str]) -> R<()> {
    let [disk, index, label] = a else { return Err("label DISK INDEX LABEL".into()) };
    check_label(label)?;
    target(disk, index)?;
    run("gpart", &["modify", "-i", index, "-l", label, disk]).map(|_| ())
}

fn bootme(a: &[&str]) -> R<()> {
    let [disk, index, on] = a else { return Err("bootme DISK INDEX on|off".into()) };
    let (_, p) = target(disk, index)?;
    if !p.kind.starts_with("freebsd-") {
        return Err("Only a FreeBSD partition boots first.".into());
    }
    let verb = if *on == "on" { "set" } else { "unset" };
    run("gpart", &[verb, "-a", "bootme", "-i", index, disk]).map(|_| ())
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let words: Vec<&str> = line.split('\t').collect();
        let (verb, args) = words.split_first().map(|(v, a)| (*v, a)).unwrap_or(("", &[]));
        let result = match verb {
            "list" => list(&mut out),
            "create" => create(args, &mut out),
            "delete" => delete(args),
            "format" => format(args),
            "resize" => resize(args),
            "label" => label(args),
            "bootme" => bootme(args),
            "" => continue,
            v => Err(format!("unknown request {v}")),
        };
        let _ = match result {
            Ok(()) => writeln!(out, "@ok"),
            Err(e) => writeln!(out, "@error {}", field(&e)),
        };
        let _ = out.flush();
    }
}
