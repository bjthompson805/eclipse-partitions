//! How much of a file system is free. A mounted one and an imported pool are
//! asked; the others are read from the partition itself, never written: the
//! counts UFS keeps in its superblock, FAT32's FSInfo sector (or its table),
//! and APFS's space manager. A pool that isn't imported can't be told
//! without walking it, so it has no answer.

use std::fs::File;
use std::os::unix::fs::FileExt;

use crate::run;

/// Free bytes of what's on `dev`: the file system `fs`, mounted or pooled at
/// `at` ("pool NAME") or neither.
pub fn free(dev: &str, fs: &str, at: &str) -> Option<u64> {
    if let Some(pool) = at.strip_prefix("pool ") {
        return run("zfs", &["list", "-Hpo", "available", pool]).ok()?.trim().parse().ok();
    }
    if !at.is_empty() {
        // Negative when only root's reserve is left.
        let out = run("df", &["-k", at]).ok()?;
        let kib: i64 = out.lines().last()?.split_whitespace().nth(3)?.parse().ok()?;
        return Some(kib.max(0) as u64 * 1024);
    }
    let disk = File::open(dev).ok()?;
    match fs {
        "ufs" => ufs(&disk),
        "msdosfs" => fat32(&disk),
        "apfs" => apfs(&disk),
        _ => None,
    }
}

/// `len` bytes at `at`. A disk is read in whole sectors: both are multiples
/// of 4096.
fn read(f: &File, at: u64, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0; len];
    f.read_exact_at(&mut b, at).ok()?;
    Some(b)
}

fn u16_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?).into())
}

fn u32_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?).into())
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// UFS2: struct fs, 64 KiB in (sys/ufs/ffs/fs.h). As df counts, without the
/// reserve kept for root.
fn ufs(f: &File) -> Option<u64> {
    let sb = read(f, 65536, 4096)?;
    if u32_at(&sb, 1372)? != 0x1954_0119 {
        return None;
    }
    let (fsize, frag, minfree) = (u32_at(&sb, 52)?, u32_at(&sb, 56)?, u32_at(&sb, 60)?);
    let (nbfree, nffree, dsize) = (u64_at(&sb, 1016)?, u64_at(&sb, 1032)?, u64_at(&sb, 1088)?);
    let frags = nbfree.checked_mul(frag)?.checked_add(nffree)?;
    frags.saturating_sub(dsize.checked_mul(minfree)? / 100).checked_mul(fsize)
}

fn fat32(f: &File) -> Option<u64> {
    let bs = read(f, 0, 4096)?;
    let (sector, per_cluster, reserved, fats) = (u16_at(&bs, 11)?, u64::from(bs[13]), u16_at(&bs, 14)?, u64::from(bs[16]));
    // FAT12 and FAT16 have a 16-bit table size here, and no FSInfo.
    if !matches!(sector, 512 | 1024 | 2048 | 4096) || per_cluster == 0 || u16_at(&bs, 22)? != 0 {
        return None;
    }
    let (sectors, table) = (u32_at(&bs, 32)?, u32_at(&bs, 36)?);
    let clusters = sectors.checked_sub(reserved + fats * table)? / per_cluster;
    let cluster = sector * per_cluster;
    let info_at = u16_at(&bs, 48)? * sector;
    let info = read(f, info_at / 4096 * 4096, 4096)?;
    let info = &info[(info_at % 4096) as usize..];
    if u32_at(info, 0)? == 0x4161_5252 && u32_at(info, 484)? == 0x6141_7272 {
        let n = u32_at(info, 488)?;
        if n <= clusters {
            return Some(n * cluster);
        }
    }
    // Not kept there: count the table's empty entries. The first two aren't
    // clusters.
    let start = reserved * sector;
    let end = start + (clusters + 2) * 4;
    let mut free = 0;
    let mut at = start / 4096 * 4096;
    while at < end {
        let b = read(f, at, 1 << 20).or_else(|| read(f, at, 4096))?;
        let from = start.max(at) - at;
        let to = (end - at).min(b.len() as u64);
        free += b[from as usize..to as usize].chunks_exact(4).filter(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]]) & 0x0fff_ffff == 0).count() as u64;
        at += b.len() as u64;
    }
    Some(free * cluster)
}

/// Apple's checksum of an APFS object, over all but its first 8 bytes.
fn fletcher(b: &[u8]) -> u64 {
    const M: u64 = 0xffff_ffff;
    let (mut x, mut y) = (0, 0);
    for w in b[8..].chunks_exact(4) {
        x = (x + u64::from(u32::from_le_bytes([w[0], w[1], w[2], w[3]]))) % M;
        y = (y + x) % M;
    }
    let a = M - (x + y) % M;
    (M - (x + a) % M) << 32 | a
}

/// APFS, as Apple's reference has it: the newest good container superblock
/// in the checkpoint area, whose checkpoint maps say where its space manager
/// is, which counts the free blocks. The volumes share them.
fn apfs(f: &File) -> Option<u64> {
    const BLOCK: u64 = 4096;
    let block = |n: u64| read(f, n.checked_mul(BLOCK)?, BLOCK as usize);
    let first = block(0)?;
    if first.get(32..36)? != b"NXSB" || u32_at(&first, 36)? != BLOCK {
        return None;
    }
    // The top bit says the area is in pieces, which small containers have.
    let (count, base) = (u32_at(&first, 104)?, u64_at(&first, 112)?);
    if count == 0 || count > 1 << 16 {
        return None;
    }
    let area = |i: u64| block(base.checked_add(i % count)?);
    let good = |b: &Vec<u8>| u64_at(b, 0) == Some(fletcher(b));
    let sb = (0..count).filter_map(area).filter(|b| &b[32..36] == b"NXSB" && good(b)).max_by_key(|b| u64_at(b, 16))?;
    let (index, len, manager) = (u32_at(&sb, 136)?, u32_at(&sb, 140)?, u64_at(&sb, 152)?);
    for i in 0..len.min(count) {
        let map = area(index + i)?;
        if u32_at(&map, 24)? & 0xffff != 0xc {
            continue;
        }
        for m in map[40..].chunks_exact(40).take(u32_at(&map, 36)? as usize) {
            if u64_at(m, 24)? == manager {
                let sm = block(u64_at(m, 32)?)?;
                // Its main device's counts; the second is a Fusion Drive's.
                let (blocks, free) = (u64_at(&sm, 48)?, u64_at(&sm, 72)?);
                return (u32_at(&sm, 24)? & 0xffff == 5 && free <= blocks).then(|| free * BLOCK);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file system made in a file, read, and removed.
    fn image(name: &str, cmd: &str, args: &[&str]) -> (std::path::PathBuf, File) {
        let p = std::env::temp_dir().join(format!("eclipse-partitions-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let path = p.to_str().unwrap();
        run(cmd, &args.iter().map(|a| if *a == "IMG" { path } else { a }).collect::<Vec<_>>()).unwrap();
        let f = File::options().read(true).write(true).open(&p).unwrap();
        (p, f)
    }

    #[test]
    fn fat() {
        let (p, f) = image("fat", "newfs_msdos", &["-F", "32", "-C", "300m", "-S", "512", "-c", "4", "IMG"]);
        let kept = fat32(&f).unwrap();
        // The same from the table, with FSInfo's count unknown.
        f.write_all_at(&[0xff; 4], 512 + 488).unwrap();
        let counted = fat32(&f).unwrap();
        std::fs::remove_file(p).unwrap();
        assert_eq!(kept, counted);
        assert!(kept > 295 << 20 && kept < 300 << 20, "{kept}");
    }

    #[test]
    fn not_a_file_system() {
        let (p, f) = image("none", "truncate", &["-s", "1m", "IMG"]);
        let found = (ufs(&f), fat32(&f), apfs(&f));
        std::fs::remove_file(p).unwrap();
        assert_eq!(found, (None, None, None));
    }
}
