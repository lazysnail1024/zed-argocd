use crate::package::Res;
use std::collections::{BTreeMap, BTreeSet};

const LFH: u32 = 0x0403_4b50;
const CDH: u32 = 0x0201_4b50;
const EOCD: u32 = 0x0605_4b50;
pub const UNIX_REGULAR_FILE_ATTR: u32 = 0o100644 << 16;
pub struct ZipEntry(pub String, pub u32, pub Vec<u8>);

macro_rules! le {
    ($b:expr; $($v:expr),+) => { $($b.extend_from_slice(&$v.to_le_bytes());)+ };
}
fn ru<const N: usize>(b: &[u8], o: usize) -> Res<[u8; N]> {
    Ok(need!(b.get(o..o + N) => "EOF").try_into().unwrap())
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}
/// Write a deterministic STORE (method 0) PKZIP archive with fixed 1980-01-01 Unix metadata.
pub fn write_deterministic(entries: &BTreeMap<String, Vec<u8>>) -> Res<Vec<u8>> {
    chk!(entries.len() <= u16::MAX as usize => "Too many ZIP entries");
    let (mut out, mut cd) = (Vec::new(), Vec::new());
    for (name, data) in entries {
        let nb = name.as_bytes();
        chk!(nb.len() <= u16::MAX as usize && data.len() <= u32::MAX as usize => "ZIP entry exceeds 32-bit bounds: {name}");
        let off = need!(u32::try_from(out.len()).ok() => "ZIP offset overflow");
        let (crc, sz, nl) = (crc32(data), data.len() as u32, nb.len() as u16);
        le!(out; LFH, 20u16, 0u16, 0u16, 0u16, 0x0021u16, crc, sz, sz, nl, 0u16);
        out.extend_from_slice(nb);
        out.extend_from_slice(data);
        le!(cd; CDH, 0x0314u16, 20u16, 0u16, 0u16, 0u16, 0x0021u16, crc, sz, sz, nl, 0u16, 0u16, 0u16, 0u16, UNIX_REGULAR_FILE_ATTR, off);
        cd.extend_from_slice(nb);
    }
    let cd_off = need!(u32::try_from(out.len()).ok() => "ZIP central directory offset overflow");
    let cd_sz = need!(u32::try_from(cd.len()).ok() => "ZIP central directory size overflow");
    out.extend_from_slice(&cd);
    let cnt = entries.len() as u16;
    le!(out; EOCD, 0u16, 0u16, cnt, cnt, cd_sz, cd_off, 0u16);
    Ok(out)
}
/// Read and strictly verify a STORE-encoded PKZIP archive.
pub fn read_store(b: &[u8]) -> Res<Vec<ZipEntry>> {
    chk!(b.len() >= 22 => "Archive is too small to be a ZIP file");
    let r2 = |o| ru::<2>(b, o).map(|a| u16::from_le_bytes(a) as usize);
    let r4 = |o| ru::<4>(b, o).map(u32::from_le_bytes);
    let lo = b.len().saturating_sub(22 + 65535);
    let eoc = |&p: &usize| r4(p).ok() == Some(EOCD) && p + 22 + r2(p + 20).unwrap_or(0) == b.len();
    let eocd = need!((lo..=b.len() - 22).rev().find(eoc) => "Missing ZIP EOCD record");
    let total = r2(eocd + 10)?;
    let (cd_sz, cd_off) = (r4(eocd + 12)? as usize, r4(eocd + 16)? as usize);
    chk!(cd_off.checked_add(cd_sz) == Some(eocd) => "ZIP central directory bounds are invalid");
    let (mut pos, mut out, mut seen) = (cd_off, Vec::with_capacity(total), BTreeSet::new());
    for _ in 0..total {
        chk!(pos + 46 <= eocd && r4(pos)? == CDH => "Invalid ZIP central directory header");
        let method = r2(pos + 10)?;
        chk!(method == 0 => "Expected STORE ZIP method 0, found {method}");
        let (crc, comp) = (r4(pos + 16)?, r4(pos + 20)? as usize);
        chk!(comp == r4(pos + 24)? as usize => "STORE entry size mismatch");
        let (nend, skip) = (pos + 46 + r2(pos + 28)?, r2(pos + 30)? + r2(pos + 32)?);
        let (attr, loc) = (r4(pos + 38)?, r4(pos + 42)? as usize);
        chk!(nend + skip <= eocd => "Truncated ZIP central directory entry");
        let nm = need!(std::str::from_utf8(&b[pos + 46..nend]).ok() => "Non-UTF8 ZIP name");
        chk!(seen.insert(nm) => "Duplicate ZIP entry: {nm}");
        pos = nend + skip;
        chk!(loc + 30 <= cd_off && r4(loc)? == LFH => "Invalid local header for {nm}");
        let start = loc + 30 + r2(loc + 26)? + r2(loc + 28)?;
        let end = need!(start.checked_add(comp) => "ZIP entry overflow");
        chk!(end <= cd_off => "Truncated ZIP payload for {nm}");
        let data = b[start..end].to_vec();
        chk!(crc32(&data) == crc => "CRC-32 mismatch for {nm}");
        out.push(ZipEntry(nm.into(), attr, data));
    }
    chk!(pos == eocd => "Trailing bytes in ZIP central directory");
    Ok(out)
}
