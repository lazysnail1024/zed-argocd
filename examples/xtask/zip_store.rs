use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const DOS_TIME_ZERO: u16 = 0;
const DOS_DATE_1980_01_01: u16 = 0x0021;
const VERSION_NEEDED: u16 = 20;
const VERSION_MADE_BY_UNIX: u16 = (3 << 8) | 20;
pub const UNIX_REGULAR_FILE_ATTR: u32 = 0o100644 << 16;

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub external_attr: u32,
    pub data: Vec<u8>,
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Write a deterministic PKZIP archive using STORE (method 0) and fixed
/// 1980-01-01 Unix metadata so archive bytes never drift across hosts.
pub fn write_deterministic(entries: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    if entries.len() > u16::MAX as usize {
        return Err("Too many ZIP entries".into());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        if name_bytes.len() > u16::MAX as usize || data.len() > u32::MAX as usize {
            return Err(format!("ZIP entry exceeds 32-bit bounds: {name}"));
        }
        let offset = u32::try_from(out.len()).map_err(|_| "ZIP offset overflow")?;
        let checksum = crc32(data);
        let size = data.len() as u32;
        let name_len = name_bytes.len() as u16;

        // Local file header
        push_u32(&mut out, LOCAL_FILE_HEADER_SIG);
        push_u16(&mut out, VERSION_NEEDED);
        push_u16(&mut out, 0); // flags
        push_u16(&mut out, 0); // compression method: STORE
        push_u16(&mut out, DOS_TIME_ZERO);
        push_u16(&mut out, DOS_DATE_1980_01_01);
        push_u32(&mut out, checksum);
        push_u32(&mut out, size);
        push_u32(&mut out, size);
        push_u16(&mut out, name_len);
        push_u16(&mut out, 0); // extra length
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        push_u32(&mut central, CENTRAL_DIR_HEADER_SIG);
        push_u16(&mut central, VERSION_MADE_BY_UNIX);
        push_u16(&mut central, VERSION_NEEDED);
        push_u16(&mut central, 0); // flags
        push_u16(&mut central, 0); // compression method: STORE
        push_u16(&mut central, DOS_TIME_ZERO);
        push_u16(&mut central, DOS_DATE_1980_01_01);
        push_u32(&mut central, checksum);
        push_u32(&mut central, size);
        push_u32(&mut central, size);
        push_u16(&mut central, name_len);
        push_u16(&mut central, 0); // extra length
        push_u16(&mut central, 0); // comment length
        push_u16(&mut central, 0); // disk start
        push_u16(&mut central, 0); // internal attr
        push_u32(&mut central, UNIX_REGULAR_FILE_ATTR);
        push_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
    }

    let cd_offset =
        u32::try_from(out.len()).map_err(|_| "ZIP central directory offset overflow")?;
    let cd_size =
        u32::try_from(central.len()).map_err(|_| "ZIP central directory size overflow")?;
    out.extend_from_slice(&central);

    // End of central directory
    let count = entries.len() as u16;
    push_u32(&mut out, EOCD_SIG);
    push_u16(&mut out, 0); // disk
    push_u16(&mut out, 0); // cd disk
    push_u16(&mut out, count);
    push_u16(&mut out, count);
    push_u32(&mut out, cd_size);
    push_u32(&mut out, cd_offset);
    push_u16(&mut out, 0); // comment length

    Ok(out)
}

/// Read and strictly verify a STORE-encoded PKZIP archive.
pub fn read_store(bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if bytes.len() < 22 {
        return Err("Archive is too small to be a ZIP file".into());
    }
    let search_start = bytes.len().saturating_sub(22 + 65535);
    let mut eocd_pos = None;
    for pos in (search_start..=bytes.len() - 22).rev() {
        if read_u32(bytes, pos)? == EOCD_SIG {
            let comment_len = read_u16(bytes, pos + 20)? as usize;
            if pos + 22 + comment_len == bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or("Missing ZIP end-of-central-directory record")?;
    let total_entries = read_u16(bytes, eocd + 10)? as usize;
    let cd_size = read_u32(bytes, eocd + 12)? as usize;
    let cd_offset = read_u32(bytes, eocd + 16)? as usize;
    if cd_offset.checked_add(cd_size).is_none_or(|end| end != eocd) {
        return Err("ZIP central directory bounds are invalid".into());
    }

    let mut pos = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);
    let mut seen = BTreeSet::new();

    for _ in 0..total_entries {
        if pos + 46 > eocd || read_u32(bytes, pos)? != CENTRAL_DIR_HEADER_SIG {
            return Err("Invalid ZIP central directory header".into());
        }
        let method = read_u16(bytes, pos + 10)?;
        if method != 0 {
            return Err(format!("Expected STORE ZIP method 0, found {method}"));
        }
        let expected_crc = read_u32(bytes, pos + 16)?;
        let comp_size = read_u32(bytes, pos + 20)? as usize;
        let uncomp_size = read_u32(bytes, pos + 24)? as usize;
        if comp_size != uncomp_size {
            return Err("STORE entry size mismatch".into());
        }
        let name_len = read_u16(bytes, pos + 28)? as usize;
        let extra_len = read_u16(bytes, pos + 30)? as usize;
        let comment_len = read_u16(bytes, pos + 32)? as usize;
        let external_attr = read_u32(bytes, pos + 38)?;
        let local_offset = read_u32(bytes, pos + 42)? as usize;

        let name_end = pos + 46 + name_len;
        if name_end + extra_len + comment_len > eocd {
            return Err("Truncated ZIP central directory entry".into());
        }
        let name = std::str::from_utf8(&bytes[pos + 46..name_end])
            .map_err(|_| "Non-UTF8 ZIP entry name")?
            .to_string();
        if !seen.insert(name.clone()) {
            return Err(format!("Duplicate ZIP entry: {name}"));
        }
        pos = name_end + extra_len + comment_len;

        if local_offset + 30 > cd_offset || read_u32(bytes, local_offset)? != LOCAL_FILE_HEADER_SIG
        {
            return Err(format!("Invalid local header for ZIP entry: {name}"));
        }
        let local_name_len = read_u16(bytes, local_offset + 26)? as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28)? as usize;
        let data_start = local_offset + 30 + local_name_len + local_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or("ZIP entry overflow")?;
        if data_end > cd_offset {
            return Err(format!("Truncated ZIP payload for {name}"));
        }
        let data = bytes[data_start..data_end].to_vec();
        if crc32(&data) != expected_crc {
            return Err(format!("CRC-32 mismatch for ZIP entry: {name}"));
        }
        entries.push(ZipEntry {
            name,
            external_attr,
            data,
        });
    }

    if pos != eocd {
        return Err("Trailing bytes in ZIP central directory".into());
    }
    Ok(entries)
}

pub fn extract_store(bytes: &[u8], dest: &Path) -> Result<Vec<ZipEntry>, String> {
    let entries = read_store(bytes)?;
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in &entries {
        if entry.name.starts_with('/')
            || entry.name.contains("..")
            || entry.name.contains('\\')
            || entry.name.contains(':')
        {
            return Err(format!("Unsafe ZIP path: {}", entry.name));
        }
        let target = dest.join(&entry.name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&target, &entry.data).map_err(|e| e.to_string())?;
    }
    Ok(entries)
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u16(buf: &[u8], offset: usize) -> Result<u16, String> {
    let slice: [u8; 2] = buf
        .get(offset..offset + 2)
        .ok_or("Unexpected EOF reading u16")?
        .try_into()
        .map_err(|_| "Invalid u16 slice")?;
    Ok(u16::from_le_bytes(slice))
}

fn read_u32(buf: &[u8], offset: usize) -> Result<u32, String> {
    let slice: [u8; 4] = buf
        .get(offset..offset + 4)
        .ok_or("Unexpected EOF reading u32")?
        .try_into()
        .map_err(|_| "Invalid u32 slice")?;
    Ok(u32::from_le_bytes(slice))
}
