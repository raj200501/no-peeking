//! Readers for the archive formats dependency caches keep packages in:
//! zip (wheels, Go module zips, eggs), tar and gzip-compressed tar (sdists,
//! `.crate` files, npm tarballs), and plain gzip.
//!
//! Only what the audit needs is implemented: iterate over regular members,
//! hand each one's name, modification time and bytes to a callback, never hold
//! more than one member in memory. Members larger than the caller's limit are
//! counted and skipped. Zip64, protected members and compression methods
//! other than stored and deflate are reported as unsupported rather than
//! guessed at.

use flate2::read::{DeflateDecoder, GzDecoder};
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Tar,
    /// Gzip stream: a tar archive inside, or a single compressed file.
    Gzip,
}

/// Callback for one regular member: name, modification time, content.
pub type Visit<'a> = dyn FnMut(&str, Option<i64>, &[u8]) + 'a;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Regular members handed to the callback.
    pub members: u64,
    pub skipped_large: u64,
    pub skipped_unsupported: u64,
    /// Newest member modification time, unix seconds.
    pub newest: Option<i64>,
}

fn tar_checksum_ok(header: &[u8]) -> bool {
    if header.len() < 512 {
        return false;
    }
    let Some(stored) = parse_octal(&header[148..156]) else {
        return false;
    };
    let sum: u64 = header[..512]
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(*b)
            }
        })
        .sum();
    sum == stored
}

/// Identify an archive from its first bytes (at least 512 for tar).
pub fn sniff(head: &[u8]) -> Option<Kind> {
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        Some(Kind::Zip)
    } else if head.starts_with(&[0x1f, 0x8b]) {
        Some(Kind::Gzip)
    } else if tar_checksum_ok(head) {
        Some(Kind::Tar)
    } else {
        None
    }
}

fn le16(b: &[u8], at: usize) -> usize {
    usize::from(b[at]) | usize::from(b[at + 1]) << 8
}

fn le32(b: &[u8], at: usize) -> u64 {
    u64::from(b[at])
        | u64::from(b[at + 1]) << 8
        | u64::from(b[at + 2]) << 16
        | u64::from(b[at + 3]) << 24
}

/// MS-DOS date and time to unix seconds. Zip stores local time without a
/// zone; it is read as UTC.
fn dos_time(date: usize, time: usize) -> Option<i64> {
    let year = 1980 + (date >> 9) as i64;
    let month = ((date >> 5) & 0x0f) as i64;
    let day = (date & 0x1f) as i64;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let text = format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        (time >> 11).min(23),
        ((time >> 5) & 0x3f).min(59),
        ((time & 0x1f) * 2).min(59)
    );
    crate::util::parse_time(&text).ok()
}

const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];

/// True when the file ends with a zip end-of-central-directory record, which
/// is how a zip embedded after other data (an HTTP cache entry) is recognized.
pub fn has_zip_trailer<R: Read + Seek>(file: &mut R) -> bool {
    locate_eocd(file).is_ok()
}

fn locate_eocd<R: Read + Seek>(file: &mut R) -> io::Result<(u64, Vec<u8>)> {
    let len = file.seek(SeekFrom::End(0))?;
    let tail_len = len.min(66_000);
    file.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail)?;
    let mut at = tail.len().checked_sub(22);
    while let Some(pos) = at {
        if tail[pos..pos + 4] == EOCD {
            let comment = le16(&tail, pos + 20);
            if pos + 22 + comment <= tail.len() {
                return Ok((len - tail_len + pos as u64, tail[pos..pos + 22].to_vec()));
            }
        }
        at = pos.checked_sub(1);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "no zip end record",
    ))
}

fn read_zip<R: Read + Seek>(
    file: &mut R,
    max_member: u64,
    each: &mut Visit<'_>,
) -> Result<Summary, String> {
    let err = |e: io::Error| e.to_string();
    let (eocd_pos, eocd) = locate_eocd(file).map_err(err)?;
    let entries = le16(&eocd, 10);
    let cd_size = le32(&eocd, 12);
    let cd_offset = le32(&eocd, 16);
    if entries == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff {
        return Err("zip64 archives are not supported".into());
    }
    // Data placed before the archive shifts every stored offset by `base`.
    let base = eocd_pos
        .checked_sub(cd_size)
        .and_then(|v| v.checked_sub(cd_offset))
        .ok_or("zip central directory lies outside the file")?;
    if cd_size > 256 * 1024 * 1024 {
        return Err("zip central directory is too large".into());
    }
    file.seek(SeekFrom::Start(base + cd_offset)).map_err(err)?;
    let mut directory = vec![0u8; cd_size as usize];
    file.read_exact(&mut directory).map_err(err)?;
    let mut summary = Summary::default();
    let mut data: Vec<u8> = Vec::new();
    let mut at = 0usize;
    while at + 46 <= directory.len() && directory[at..at + 4] == [0x50, 0x4b, 0x01, 0x02] {
        let flags = le16(&directory, at + 8);
        let method = le16(&directory, at + 10);
        let time = le16(&directory, at + 12);
        let date = le16(&directory, at + 14);
        let packed = le32(&directory, at + 20);
        let size = le32(&directory, at + 24);
        let name_len = le16(&directory, at + 28);
        let extra_len = le16(&directory, at + 30);
        let comment_len = le16(&directory, at + 32);
        let local = le32(&directory, at + 42);
        let name_end = at + 46 + name_len;
        if name_end > directory.len() {
            break;
        }
        let name = String::from_utf8_lossy(&directory[at + 46..name_end]).into_owned();
        at = name_end + extra_len + comment_len;
        if name.ends_with('/') {
            continue;
        }
        let stamp = dos_time(date, time);
        if let Some(t) = stamp {
            summary.newest = Some(summary.newest.map_or(t, |n: i64| n.max(t)));
        }
        if flags & 1 != 0 || (method != 0 && method != 8) || packed == 0xffff_ffff {
            summary.skipped_unsupported += 1;
            continue;
        }
        if size > max_member || packed > max_member.saturating_mul(4).max(1 << 20) {
            summary.skipped_large += 1;
            continue;
        }
        let mut header = [0u8; 30];
        file.seek(SeekFrom::Start(base + local)).map_err(err)?;
        if file.read_exact(&mut header).is_err() || header[..4] != [0x50, 0x4b, 0x03, 0x04] {
            summary.skipped_unsupported += 1;
            continue;
        }
        let skip = le16(&header, 26) + le16(&header, 28);
        file.seek(SeekFrom::Current(skip as i64)).map_err(err)?;
        let mut raw = vec![0u8; packed as usize];
        if file.read_exact(&mut raw).is_err() {
            summary.skipped_unsupported += 1;
            continue;
        }
        if method == 0 {
            data = raw;
        } else {
            data.clear();
            let mut decoder = DeflateDecoder::new(&raw[..]).take(max_member + 1);
            if decoder.read_to_end(&mut data).is_err() {
                summary.skipped_unsupported += 1;
                continue;
            }
            if data.len() as u64 > max_member {
                summary.skipped_large += 1;
                continue;
            }
        }
        summary.members += 1;
        each(&name, stamp, &data);
    }
    Ok(summary)
}

fn parse_octal(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        // GNU base-256 encoding for values that do not fit in octal.
        let mut value = 0u64;
        for byte in &field[1..] {
            value = value.checked_mul(256)?.checked_add(u64::from(*byte))?;
        }
        return Some(value);
    }
    let mut value = 0u64;
    let mut seen = false;
    for byte in field {
        match byte {
            b'0'..=b'7' => {
                value = value.checked_mul(8)?.checked_add(u64::from(byte - b'0'))?;
                seen = true;
            }
            b' ' | 0 if !seen => continue,
            _ => break,
        }
    }
    seen.then_some(value)
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn read_full(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            return if filled == 0 {
                Ok(false)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated archive",
                ))
            };
        }
        filled += n;
    }
    Ok(true)
}

fn discard(reader: &mut dyn Read, count: u64) -> io::Result<()> {
    io::copy(&mut reader.take(count), &mut io::sink()).map(|_| ())
}

fn pax_path(records: &[u8]) -> Option<String> {
    // Records look like "<len> <key>=<value>\n".
    let mut rest = records;
    while !rest.is_empty() {
        let space = rest.iter().position(|b| *b == b' ')?;
        let len: usize = std::str::from_utf8(&rest[..space]).ok()?.parse().ok()?;
        if len == 0 || len > rest.len() {
            return None;
        }
        let record = &rest[space + 1..len];
        if let Some(value) = record.strip_prefix(b"path=") {
            let value = value.strip_suffix(b"\n").unwrap_or(value);
            return Some(String::from_utf8_lossy(value).into_owned());
        }
        rest = &rest[len..];
    }
    None
}

fn read_tar(
    reader: &mut dyn Read,
    max_member: u64,
    each: &mut Visit<'_>,
) -> Result<Summary, String> {
    let err = |e: io::Error| e.to_string();
    let mut summary = Summary::default();
    let mut header = [0u8; 512];
    let mut pending_name: Option<String> = None;
    let mut data: Vec<u8> = Vec::new();
    loop {
        if !read_full(reader, &mut header).map_err(err)? {
            break;
        }
        if header.iter().all(|b| *b == 0) {
            break;
        }
        if !tar_checksum_ok(&header) {
            return Err("not a tar archive (bad header checksum)".into());
        }
        let size = parse_octal(&header[124..136]).ok_or("tar member without a size")?;
        let padding = (512 - size % 512) % 512;
        let kind = header[156];
        let special = matches!(kind, b'L' | b'x');
        if (kind == b'0' || kind == 0 || kind == b'7' || special) && size <= max_member.max(1 << 16)
        {
            data.resize(size as usize, 0);
            reader.read_exact(&mut data).map_err(err)?;
            discard(reader, padding).map_err(err)?;
        } else {
            let regular = kind == b'0' || kind == 0 || kind == b'7';
            if regular {
                summary.skipped_large += 1;
                pending_name = None;
            }
            discard(reader, size + padding).map_err(err)?;
            continue;
        }
        match kind {
            b'L' => pending_name = Some(cstr(&data)),
            b'x' => {
                if let Some(path) = pax_path(&data) {
                    pending_name = Some(path);
                }
            }
            _ => {
                let name = pending_name.take().unwrap_or_else(|| {
                    let name = cstr(&header[..100]);
                    let prefix = if &header[257..262] == b"ustar" {
                        cstr(&header[345..500])
                    } else {
                        String::new()
                    };
                    if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}/{name}")
                    }
                });
                let stamp = parse_octal(&header[136..148]).map(|t| t as i64);
                if let Some(t) = stamp {
                    summary.newest = Some(summary.newest.map_or(t, |n: i64| n.max(t)));
                }
                if size > max_member {
                    summary.skipped_large += 1;
                } else {
                    summary.members += 1;
                    each(&name, stamp, &data);
                }
            }
        }
    }
    Ok(summary)
}

/// Iterate over the regular members of the archive at `path`.
pub fn for_each_member(
    path: &Path,
    kind: Kind,
    max_member: u64,
    each: &mut Visit<'_>,
) -> Result<Summary, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    read_any(BufReader::new(file), &name, kind, max_member, each)
}

/// Iterate over the members of an archive held in memory (an archive found
/// inside another archive). `name` is the member name it was stored under.
pub fn for_each_member_bytes(
    name: &str,
    bytes: &[u8],
    kind: Kind,
    max_member: u64,
    each: &mut Visit<'_>,
) -> Result<Summary, String> {
    read_any(Cursor::new(bytes), name, kind, max_member, each)
}

fn read_any<R: Read + Seek>(
    mut reader: R,
    name: &str,
    kind: Kind,
    max_member: u64,
    each: &mut Visit<'_>,
) -> Result<Summary, String> {
    match kind {
        Kind::Zip => read_zip(&mut reader, max_member, each),
        Kind::Tar => read_tar(&mut reader, max_member, each),
        Kind::Gzip => {
            let mut decoder = GzDecoder::new(reader);
            let mut first = vec![0u8; 512];
            let mut filled = 0;
            while filled < first.len() {
                match decoder.read(&mut first[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) => return Err(e.to_string()),
                }
            }
            first.truncate(filled);
            if tar_checksum_ok(&first) {
                let mut chained = Cursor::new(first).chain(decoder);
                return read_tar(&mut chained, max_member, each);
            }
            // A single compressed file: one member named after the archive.
            let mut data = first;
            let mut limited = decoder.take(max_member + 1);
            limited.read_to_end(&mut data).map_err(|e| e.to_string())?;
            let mut summary = Summary::default();
            if data.len() as u64 > max_member {
                summary.skipped_large = 1;
            } else {
                let base = name.rsplit('/').next().unwrap_or(name);
                let stem = base
                    .strip_suffix(".gz")
                    .or_else(|| base.strip_suffix(".tgz"))
                    .unwrap_or(base);
                summary.members = 1;
                each(stem, None, &data);
            }
            Ok(summary)
        }
    }
}

/// Writers used to build archives for tests and benchmark fixtures. They
/// produce the simplest valid form of each format.
pub mod write {
    use flate2::write::{DeflateEncoder, GzEncoder};
    use flate2::{Compression, Crc};
    use std::io::Write;

    fn dos_stamp(unix: i64) -> (u16, u16) {
        let text = crate::util::format_utc(unix.max(315_532_800));
        let num = |range: std::ops::Range<usize>| text[range].parse::<u16>().unwrap_or(0);
        let date = ((num(0..4).saturating_sub(1980)) << 9) | (num(5..7) << 5) | num(8..10);
        let time = (num(11..13) << 11) | (num(14..16) << 5) | (num(17..19) / 2);
        (date, time)
    }

    /// A zip archive; members are deflated when `deflate` is true.
    pub fn zip(members: &[(&str, &[u8])], mtime: i64, deflate: bool) -> Vec<u8> {
        let (date, time) = dos_stamp(mtime);
        let mut out: Vec<u8> = Vec::new();
        let mut directory: Vec<u8> = Vec::new();
        for (name, content) in members {
            let mut crc = Crc::new();
            crc.update(content);
            let packed: Vec<u8> = if deflate {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(content).expect("write to memory");
                encoder.finish().expect("finish in memory")
            } else {
                content.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let mut common: Vec<u8> = Vec::new();
            common.extend_from_slice(&20u16.to_le_bytes());
            common.extend_from_slice(&0u16.to_le_bytes());
            common.extend_from_slice(&method.to_le_bytes());
            common.extend_from_slice(&time.to_le_bytes());
            common.extend_from_slice(&date.to_le_bytes());
            common.extend_from_slice(&crc.sum().to_le_bytes());
            common.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            common.extend_from_slice(&(content.len() as u32).to_le_bytes());
            common.extend_from_slice(&(name.len() as u16).to_le_bytes());
            common.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&common);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);
            directory.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&common);
            directory.extend_from_slice(&[0u8; 10]);
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&directory);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend_from_slice(&(members.len() as u16).to_le_bytes());
        out.extend_from_slice(&(members.len() as u16).to_le_bytes());
        out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// An uncompressed ustar archive.
    pub fn tar(members: &[(&str, &[u8])], mtime: i64) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for (name, content) in members {
            let mut header = [0u8; 512];
            let (prefix, base) = if name.len() > 100 {
                let cut = name[..name.len() - 1]
                    .rfind('/')
                    .filter(|c| *c <= 155 && name.len() - c - 1 <= 100)
                    .expect("member name fits ustar prefix and name fields");
                (&name[..cut], &name[cut + 1..])
            } else {
                ("", *name)
            };
            header[..base.len()].copy_from_slice(base.as_bytes());
            header[100..108].copy_from_slice(b"0000644\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            header[124..136].copy_from_slice(format!("{:011o}\0", content.len()).as_bytes());
            header[136..148].copy_from_slice(format!("{:011o}\0", mtime.max(0)).as_bytes());
            header[148..156].copy_from_slice(b"        ");
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
            let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
            header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            out.extend_from_slice(&header);
            out.extend_from_slice(content);
            out.resize(out.len() + (512 - content.len() % 512) % 512, 0);
        }
        out.resize(out.len() + 1024, 0);
        out
    }

    pub fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("write to memory");
        encoder.finish().expect("finish in memory")
    }

    pub fn tar_gz(members: &[(&str, &[u8])], mtime: i64) -> Vec<u8> {
        gzip(&tar(members, mtime))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    type Seen = Vec<(String, Option<i64>, Vec<u8>)>;

    fn collect(path: &Path, max: u64) -> (Summary, Seen) {
        let mut head = vec![0u8; 512];
        let n = File::open(path).unwrap().read(&mut head).unwrap();
        let kind = sniff(&head[..n]).expect("recognized archive");
        let mut seen: Seen = Vec::new();
        let summary = for_each_member(path, kind, max, &mut |name, time, data| {
            seen.push((name.to_string(), time, data.to_vec()));
        })
        .unwrap();
        (summary, seen)
    }

    const STAMP: i64 = 1_709_251_200; // 2024-03-01T00:00:00Z

    #[test]
    fn zip_stored_and_deflated_round_trip() {
        let tmp = TempDir::new("zip").unwrap();
        let big = "line of text\n".repeat(500);
        for deflate in [false, true] {
            let bytes = write::zip(
                &[("pkg/a.py", b"x = 1\n"), ("pkg/b.py", big.as_bytes())],
                STAMP,
                deflate,
            );
            let path = tmp.path().join(format!("a-{deflate}.whl"));
            std::fs::write(&path, &bytes).unwrap();
            let (summary, seen) = collect(&path, 1 << 20);
            assert_eq!(summary.members, 2);
            assert_eq!(seen[0].0, "pkg/a.py");
            assert_eq!(seen[0].2, b"x = 1\n");
            assert_eq!(seen[1].2, big.as_bytes());
            assert_eq!(summary.newest, Some(STAMP));
        }
    }

    #[test]
    fn zip_after_a_prefix_is_still_readable() {
        let tmp = TempDir::new("zip-prefix").unwrap();
        let mut bytes = b"cc=4,some-cache-header\r\n\r\n".to_vec();
        bytes.extend_from_slice(&write::zip(&[("m.py", b"value = 42\n")], STAMP, true));
        let path = tmp.path().join("cache-entry");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(sniff(&bytes[..64]), None);
        let mut file = File::open(&path).unwrap();
        assert!(has_zip_trailer(&mut file));
        let mut seen = Vec::new();
        for_each_member(&path, Kind::Zip, 1 << 20, &mut |name, _, data| {
            seen.push((name.to_string(), data.to_vec()))
        })
        .unwrap();
        assert_eq!(seen, vec![("m.py".to_string(), b"value = 42\n".to_vec())]);
    }

    #[test]
    fn tar_and_tar_gz_round_trip_with_long_names() {
        let tmp = TempDir::new("tar").unwrap();
        let long = format!("{}/deep/file.rs", "d".repeat(120));
        let members: Vec<(&str, &[u8])> = vec![
            ("crate-1.0.0/src/lib.rs", b"pub fn f() {}\n"),
            (long.as_str(), b"// deep\n"),
        ];
        let plain = tmp.path().join("a.tar");
        std::fs::write(&plain, write::tar(&members, STAMP)).unwrap();
        let (summary, seen) = collect(&plain, 1 << 20);
        assert_eq!(summary.members, 2);
        assert_eq!(seen[1].0, long);
        assert_eq!(seen[0].1, Some(STAMP));
        let packed = tmp.path().join("a.crate");
        std::fs::write(&packed, write::tar_gz(&members, STAMP)).unwrap();
        let (summary, seen) = collect(&packed, 1 << 20);
        assert_eq!(summary.members, 2);
        assert_eq!(seen[0].2, b"pub fn f() {}\n");
    }

    #[test]
    fn plain_gzip_is_one_member() {
        let tmp = TempDir::new("gz").unwrap();
        let path = tmp.path().join("notes.txt.gz");
        std::fs::write(&path, write::gzip(b"hello\nworld\n")).unwrap();
        let (summary, seen) = collect(&path, 1 << 20);
        assert_eq!(summary.members, 1);
        assert_eq!(seen[0].0, "notes.txt");
        assert_eq!(seen[0].2, b"hello\nworld\n");
    }

    #[test]
    fn large_members_are_skipped_not_loaded() {
        let tmp = TempDir::new("big").unwrap();
        let big = vec![b'a'; 100_000];
        let path = tmp.path().join("a.zip");
        std::fs::write(
            &path,
            write::zip(&[("big.txt", &big), ("small.txt", b"ok\n")], STAMP, true),
        )
        .unwrap();
        let (summary, seen) = collect(&path, 1000);
        assert_eq!(summary.skipped_large, 1);
        assert_eq!(seen.len(), 1);
        let path = tmp.path().join("a.tar.gz");
        std::fs::write(
            &path,
            write::tar_gz(&[("big.txt", &big), ("small.txt", b"ok\n")], STAMP),
        )
        .unwrap();
        let (summary, seen) = collect(&path, 1000);
        assert_eq!(summary.skipped_large, 1);
        assert_eq!(seen[0].0, "small.txt");
    }

    #[test]
    fn garbage_is_rejected() {
        let tmp = TempDir::new("bad").unwrap();
        let path = tmp.path().join("x.zip");
        std::fs::write(&path, b"PK\x03\x04 this is not really a zip").unwrap();
        assert!(for_each_member(&path, Kind::Zip, 1000, &mut |_, _, _| {}).is_err());
        assert_eq!(sniff(b"plain text file\n"), None);
        assert_eq!(sniff(&[0u8; 512]), None);
    }

    #[test]
    fn octal_fields() {
        assert_eq!(parse_octal(b"0000644\0"), Some(0o644));
        assert_eq!(parse_octal(b"     17 "), Some(0o17));
        assert_eq!(parse_octal(b"\0\0\0\0"), None);
        assert_eq!(parse_octal(&[0x80, 0, 0, 1, 0]), Some(256));
    }
}
