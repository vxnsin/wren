//! Looks inside zip and gzip attachments without unpacking them, to spot decompression bombs.

use std::collections::HashSet;

#[derive(Debug, PartialEq, Eq)]
pub enum Finding {
    /// Unpacking would blow up memory or disk.
    Bomb(String),
    /// Worth a warning, not dangerous by itself.
    Note(String),
}

const MAX_TOTAL: u64 = 2 << 30;
const BIG: u64 = 100 << 20;
const MAX_RATIO: u64 = 100;
const MAX_ENTRIES: u64 = 10_000;
const NESTED: [&str; 8] = [".zip", ".gz", ".tgz", ".7z", ".rar", ".bz2", ".xz", ".tar"];

pub fn inspect(data: &[u8]) -> Option<Finding> {
    if data.starts_with(b"PK\x03\x04") {
        return zip(data);
    }
    if data.starts_with(&[0x1f, 0x8b]) {
        return gzip(data);
    }
    None
}

fn u16_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?) as u64)
}

fn u32_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?) as u64)
}

fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

fn ratio_bomb(unpacked: u64, packed: usize) -> bool {
    unpacked > MAX_TOTAL || (unpacked > BIG && unpacked / (packed.max(1) as u64) > MAX_RATIO)
}

fn human(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.0} MB", n as f64 / (1u64 << 20) as f64),
        n => format!("{} KB", n.div_ceil(1024)),
    }
}

fn gzip(data: &[u8]) -> Option<Finding> {
    // The trailer only keeps the size modulo 4 GiB, which still catches the usual bombs.
    let size = u32_at(data, data.len().checked_sub(4)?)?;
    ratio_bomb(size, data.len()).then(|| Finding::Bomb(format!("unpacks to {} from {}", human(size), human(data.len() as u64))))
}

/// Central directory: (entry count, offset), following the zip64 record when the classic one is full.
fn directory(d: &[u8]) -> Option<(u64, u64)> {
    let last = d.len().checked_sub(22)?;
    let eocd = (last.saturating_sub(65_535)..=last).rev().find(|&i| d[i..].starts_with(b"PK\x05\x06"))?;
    let (count, offset) = (u16_at(d, eocd + 10)?, u32_at(d, eocd + 16)?);
    if count != 0xFFFF && offset != 0xFFFF_FFFF {
        return Some((count, offset));
    }
    let loc = eocd.checked_sub(20)?;
    if !d[loc..].starts_with(b"PK\x06\x07") {
        return None;
    }
    let rec = usize::try_from(u64_at(d, loc + 8)?).ok()?;
    if !d.get(rec..)?.starts_with(b"PK\x06\x06") {
        return None;
    }
    Some((u64_at(d, rec + 32)?, u64_at(d, rec + 48)?))
}

fn zip(d: &[u8]) -> Option<Finding> {
    let (count, offset) = directory(d)?;
    if count > MAX_ENTRIES {
        return Some(Finding::Bomb(format!("holds {count} files")));
    }
    let mut pos = usize::try_from(offset).ok()?;
    let (mut total, mut offsets, mut nested) = (0u64, HashSet::new(), None);
    for _ in 0..count {
        if !d.get(pos..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (mut size, mut packed, mut local) = (u32_at(d, pos + 24)?, u32_at(d, pos + 20)?, u32_at(d, pos + 42)?);
        let (name_len, extra_len, comment_len) =
            (u16_at(d, pos + 28)? as usize, u16_at(d, pos + 30)? as usize, u16_at(d, pos + 32)? as usize);
        let name = String::from_utf8_lossy(d.get(pos + 46..pos + 46 + name_len)?).to_lowercase();
        let extra = d.get(pos + 46 + name_len..pos + 46 + name_len + extra_len)?;
        let mut e = 0;
        while e + 4 <= extra.len() {
            let (id, len) = (u16_at(extra, e)?, u16_at(extra, e + 2)? as usize);
            if id == 1 {
                // zip64 values follow in this order, only for the fields that were maxed out.
                let mut f = e + 4;
                for v in [&mut size, &mut packed, &mut local] {
                    if *v == 0xFFFF_FFFF {
                        *v = u64_at(extra, f)?;
                        f += 8;
                    }
                }
            }
            e += 4 + len;
        }
        total = total.saturating_add(size);
        offsets.insert(local);
        if nested.is_none() && NESTED.iter().any(|x| name.ends_with(x)) {
            nested = Some(name);
        }
        pos += 46 + name_len + extra_len + comment_len;
    }
    if ratio_bomb(total, d.len()) {
        return Some(Finding::Bomb(format!("unpacks to {} from {}", human(total), human(d.len() as u64))));
    }
    if (offsets.len() as u64) < count {
        return Some(Finding::Bomb("several files point at the same data".into()));
    }
    nested.map(|n| Finding::Note(format!("contains another archive ({n})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip with the given (name, claimed size, local offset) entries.
    fn fake_zip(entries: &[(&str, u32, u32)]) -> Vec<u8> {
        let mut d = b"PK\x03\x04".to_vec();
        d.resize(64, 0);
        let cd = d.len() as u32;
        for (name, size, local) in entries {
            let mut h = b"PK\x01\x02".to_vec();
            h.resize(46, 0);
            h[20..24].copy_from_slice(&10u32.to_le_bytes());
            h[24..28].copy_from_slice(&size.to_le_bytes());
            h[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
            h[42..46].copy_from_slice(&local.to_le_bytes());
            h.extend_from_slice(name.as_bytes());
            d.extend_from_slice(&h);
        }
        let cd_size = d.len() as u32 - cd;
        let mut end = b"PK\x05\x06".to_vec();
        end.resize(22, 0);
        end[8..10].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        end[10..12].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        end[12..16].copy_from_slice(&cd_size.to_le_bytes());
        end[16..20].copy_from_slice(&cd.to_le_bytes());
        d.extend_from_slice(&end);
        d
    }

    #[test]
    fn plain_zip_passes() {
        assert_eq!(inspect(&fake_zip(&[("a.txt", 2000, 0), ("b.pdf", 90_000, 30)])), None);
    }

    #[test]
    fn huge_ratio_is_a_bomb() {
        let z = fake_zip(&[("big.bin", 4_000_000_000, 0)]);
        assert!(matches!(inspect(&z), Some(Finding::Bomb(_))));
    }

    #[test]
    fn shared_data_is_a_bomb() {
        let z = fake_zip(&[("a", 10, 0), ("b", 10, 0), ("c", 10, 0)]);
        assert_eq!(inspect(&z), Some(Finding::Bomb("several files point at the same data".into())));
    }

    #[test]
    fn nested_archive_is_noted() {
        let z = fake_zip(&[("inner.zip", 100, 0)]);
        assert_eq!(inspect(&z), Some(Finding::Note("contains another archive (inner.zip)".into())));
    }

    #[test]
    fn gzip_trailer() {
        let mut g = vec![0x1f, 0x8b, 8, 0];
        g.resize(1000, 0);
        g.extend_from_slice(&3_000_000_000u32.to_le_bytes());
        assert!(matches!(inspect(&g), Some(Finding::Bomb(_))));
        let mut small = vec![0x1f, 0x8b, 8, 0];
        small.extend_from_slice(&5000u32.to_le_bytes());
        assert_eq!(inspect(&small), None);
        assert_eq!(inspect(b"not an archive"), None);
    }
}
