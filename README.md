# eclipse-partitions

A partition manager for FreeBSD, built with GTK4 and libadwaita. It shows
each disk drawn to scale, and creates, deletes, formats, grows and labels
partitions. It's part of [Eclipse FreeBSD](https://github.com/bjthompson805/eclipse-freebsd),
whose live system ships it, and runs on any FreeBSD with a GPT disk.

## What it does

- **See**: every disk, its partitions and free space to scale, with each
  one's type, label, file system (UFS, ZFS, FAT, APFS), size, free space, and
  where it's mounted or which pool it's in. A ZFS pool's free space shows
  only while it's imported.
- **Create** a partition in free space, for FreeBSD UFS, a new ZFS pool,
  FAT32 (which macOS reads and writes too) or swap; **delete** one.
- **Format** a partition: UFS (`newfs -U -j`), FAT32 (`newfs_msdos -F 32`)
  or a new ZFS pool (`zpool create`, then exported: `zpool import` mounts
  it).
- **Grow** a partition into the free space after it, and its file system
  with it (`growfs` for UFS, `zpool online -e` for ZFS). A partition with
  no file system yet can also shrink.
- **Label** a partition (its GPT label, `/dev/gpt/<label>`), and mark a
  FreeBSD partition to **boot first** (GPT's `bootme`, which Eclipse
  FreeBSD's boot menu puts at the top).

## What it never does

On a Mac, macOS's own partitions are shown and never changed: Apple's
system partitions (iBoot, Recovery) and APFS containers with macOS volumes.
An APFS container made for FreeBSD (in Disk Utility, with no macOS volumes)
can be erased; telling the two apart takes Eclipse FreeBSD's `apfsinfo`,
and without it every APFS container counts as macOS's.

It also won't erase, delete or shrink a partition in use (mounted, or in an
imported pool), shrink UFS or ZFS, or resize FAT or APFS: FreeBSD can't.

## How it works

The window runs as you. Every change goes through a small root helper,
`eclipse-partitions-helper`, started once per session: through `sudo` when
that needs no password, else `pkexec`, which asks for an administrator's
password through the polkit agent. The helper checks each request again
against the disks as they are, so the rules above hold whatever it's asked.
It reads requests on stdin and answers on stdout; the protocol is in
`src/lib.rs`.

## Building

Needs Rust, GTK 4.12 or later and libadwaita 1.6 or later
(`pkg install rust gtk4 libadwaita pkgconf`):

```sh
cargo build --release
install -m 755 target/release/eclipse-partitions /usr/local/bin/
install -o root -g wheel -m 755 target/release/eclipse-partitions-helper /usr/local/libexec/
install -m 644 data/io.github.bjthompson805.EclipsePartitions.desktop /usr/local/share/applications/
```

Run from the build directory, it uses the helper next to it.

## License

BSD 2-Clause; see [LICENSE](LICENSE).
