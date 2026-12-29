//! What the window and its root helper share: the disks as the helper
//! reports them, and the line protocol between the two.
//!
//! The helper reads one request a line on stdin and answers with lines on
//! stdout, then `@ok` or `@error <why>`. Fields are tab-separated:
//!
//!   list    -> disk  NAME DESCR SCHEME FIRST LAST SECTORSIZE
//!              part  DISK INDEX START END TYPE LABEL ATTRIB OPEN FS FSLABEL MOUNT PROTECTED FREE
//!              free  DISK START END
//!   create  DISK START SECTORS TYPE LABEL  -> created INDEX
//!   delete  DISK INDEX
//!   format  DISK INDEX FS LABEL          (FS: ufs, fat32, or zfs with LABEL the pool)
//!   resize  DISK INDEX SECTORS
//!   label   DISK INDEX LABEL
//!   bootme  DISK INDEX on|off
//!
//! START, END and SECTORS are in the disk's sectors, END inclusive, as
//! gpart has them. PROTECTED is empty, or why the partition is never
//! changed. FREE is the bytes free in its file system, or empty when that
//! can't be told.

/// A partition, as `list` reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub index: u32,
    /// gpart's type: freebsd-zfs, apple-apfs, ms-basic-data, or !<GUID>.
    pub kind: String,
    pub label: String,
    /// gpart's attributes, as "bootme".
    pub attrib: String,
    /// Open: mounted, in an imported pool, or otherwise in use.
    pub open: bool,
    /// What's on it: ufs, msdosfs, zfs, apfs, or empty.
    pub fs: String,
    /// The FAT volume's name, the pool, or the APFS volumes.
    pub fs_label: String,
    /// Where it's mounted, or the pool it's in.
    pub mount: String,
    /// Why it's never changed (macOS's own), or empty.
    pub protected: String,
    /// Bytes free in its file system, when that can be told.
    pub free: Option<u64>,
}

/// A stretch of a disk: a partition or free space.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub part: Option<Part>,
}

impl Segment {
    pub fn sectors(&self) -> u64 {
        self.end + 1 - self.start
    }

    /// How full its file system is, 0 to 1, when that can be told.
    pub fn used(&self, sector_size: u64) -> Option<f64> {
        let free = self.part.as_ref()?.free? as f64;
        Some((1.0 - free / (self.sectors() * sector_size) as f64).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub name: String,
    pub descr: String,
    /// GPT, or empty when the disk has no partition table.
    pub scheme: String,
    pub first: u64,
    pub last: u64,
    pub sector_size: u64,
    pub segments: Vec<Segment>,
}

impl Disk {
    pub fn bytes(&self, sectors: u64) -> u64 {
        sectors * self.sector_size
    }

    pub fn size(&self) -> u64 {
        self.bytes(self.last + 1 - self.first)
    }
}

/// Bytes as people read them: 47 GB, 550 MB (powers of 1000, as macOS's
/// Disk Utility shows them).
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if v >= 100.0 || u == 0 { format!("{v:.0} {}", UNITS[u]) } else { format!("{v:.1} {}", UNITS[u]) }
}

/// A field for a line: no tabs or newlines in it.
pub fn field(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

/// The disks in `list`'s lines.
pub fn parse_list(lines: &[String]) -> Vec<Disk> {
    let mut disks: Vec<Disk> = Vec::new();
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        let num = |i: usize| f.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let s = |i: usize| f.get(i).copied().unwrap_or_default().to_owned();
        match f.first().copied() {
            Some("disk") => disks.push(Disk { name: s(1), descr: s(2), scheme: s(3), first: num(4), last: num(5), sector_size: num(6).max(1), segments: Vec::new() }),
            Some("part") => {
                if let Some(d) = disks.iter_mut().find(|d| d.name == f.get(1).copied().unwrap_or_default()) {
                    d.segments.push(Segment {
                        start: num(3),
                        end: num(4),
                        part: Some(Part {
                            index: num(2) as u32,
                            kind: s(5),
                            label: s(6),
                            attrib: s(7),
                            open: s(8) == "1",
                            fs: s(9),
                            fs_label: s(10),
                            mount: s(11),
                            protected: s(12),
                            free: f.get(13).and_then(|s| s.parse().ok()),
                        }),
                    });
                }
            }
            Some("free") => {
                if let Some(d) = disks.iter_mut().find(|d| d.name == f.get(1).copied().unwrap_or_default()) {
                    d.segments.push(Segment { start: num(2), end: num(3), part: None });
                }
            }
            _ => {}
        }
    }
    for d in &mut disks {
        d.segments.sort_by_key(|s| s.start);
    }
    disks
}

/// What a partition type is, in words.
pub fn kind_name(kind: &str) -> &str {
    match kind {
        "apple-apfs" => "APFS",
        "ms-basic-data" => "Microsoft basic data (FAT)",
        "freebsd-zfs" => "FreeBSD ZFS",
        "freebsd-ufs" => "FreeBSD UFS",
        "freebsd-swap" => "FreeBSD swap",
        "freebsd-boot" => "FreeBSD boot",
        "efi" => "EFI system",
        k if k.starts_with('!') || k.starts_with("apple-") => "Apple system",
        k => k,
    }
}

/// The file system, in words.
pub fn fs_name(fs: &str) -> &str {
    match fs {
        "ufs" => "UFS",
        "msdosfs" => "FAT",
        "zfs" => "ZFS",
        "apfs" => "APFS",
        "" => "No file system",
        f => f,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_round_trip() {
        let lines: Vec<String> = [
            "disk\tnda0\tAPPLE SSD\tGPT\t6\t99\t4096",
            "part\tnda0\t2\t50\t99\tfreebsd-ufs\tfreebsd\t\t0\tufs\t\t\t\t4096",
            "free\tnda0\t40\t49",
            "part\tnda0\t1\t6\t39\t!69646961\tiBoot\t\t0\t\t\t\tApple's system partition",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = &parse_list(&lines)[0];
        assert_eq!(d.segments.len(), 3);
        assert_eq!(d.segments[0].part.as_ref().unwrap().index, 1);
        assert!(d.segments[1].part.is_none());
        assert_eq!(d.segments[2].sectors(), 50);
        assert_eq!(d.size(), 94 * 4096);
        assert_eq!(d.segments[0].part.as_ref().unwrap().protected, "Apple's system partition");
        assert_eq!(d.segments[2].part.as_ref().unwrap().free, Some(4096));
        assert_eq!(d.segments[0].part.as_ref().unwrap().free, None);
        assert_eq!(d.segments[2].used(4096), Some(49.0 / 50.0));
    }

    #[test]
    fn sizes() {
        assert_eq!(human(50_000_003_072), "50.0 GB");
        assert_eq!(human(576_716_800), "577 MB");
        assert_eq!(human(999), "999 B");
    }
}
