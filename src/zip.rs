//! Reading zip files, as the Census Bureau packs its shapefiles.

use std::collections::HashMap;
use std::io::Read;

use anyhow::{Context, Result, bail};

/// The entries of a zip file (stored or deflated) that `want` accepts, by name. Enough of the
/// format for the Census Bureau's files: read from the central directory, no zip64, no encryption.
pub fn unzip(data: &[u8], want: impl Fn(&str) -> bool) -> Result<HashMap<String, Vec<u8>>> {
    let le16 = |b: &[u8], i: usize| -> Option<usize> { Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize) };
    let le32 = |b: &[u8], i: usize| -> Option<usize> { Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize) };
    // The end-of-central-directory record, within the last 64 KiB (and its comment).
    let eocd = (0..data.len().saturating_sub(21)).rev().take(70_000).find(|&i| data[i..].starts_with(b"PK\x05\x06")).context("not a zip file")?;
    let count = le16(data, eocd + 10).context("zip: short")?;
    let mut at = le32(data, eocd + 16).context("zip: short")?;
    let mut out = HashMap::new();
    for _ in 0..count {
        if !data.get(at..).is_some_and(|d| d.starts_with(b"PK\x01\x02")) {
            bail!("zip: bad central directory");
        }
        let method = le16(data, at + 10).context("zip: short")?;
        let size = le32(data, at + 20).context("zip: short")?;
        let (name_len, extra_len, comment_len) =
            (le16(data, at + 28).context("zip")?, le16(data, at + 30).context("zip")?, le16(data, at + 32).context("zip")?);
        let local = le32(data, at + 42).context("zip: short")?;
        let name = String::from_utf8_lossy(data.get(at + 46..at + 46 + name_len).context("zip: short")?).to_string();
        at += 46 + name_len + extra_len + comment_len;
        if !want(&name) {
            continue;
        }
        // The data follows the local header (its own name and extra field lengths).
        let start = local + 30 + le16(data, local + 26).context("zip")? + le16(data, local + 28).context("zip")?;
        let raw = data.get(start..start + size).context("zip: entry past the end")?;
        let bytes = match method {
            0 => raw.to_vec(),
            8 => {
                let mut v = Vec::new();
                flate2::read::DeflateDecoder::new(raw).read_to_end(&mut v).with_context(|| format!("zip: inflating {name}"))?;
                v
            }
            m => bail!("zip: {name} uses compression {m}"),
        };
        out.insert(name, bytes);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_zip() {
        // Deflated entries and a central directory.
        use std::io::Write;
        let mut z = Vec::new();
        let mut central = Vec::new();
        for (name, body) in [("a.shp", "shapes, shapes, shapes"), ("a.dbf", "a table"), ("a.txt", "x")] {
            let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(body.as_bytes()).unwrap();
            let data = enc.finish().unwrap();
            let offset = z.len() as u32;
            z.extend_from_slice(b"PK\x03\x04");
            z.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            z.extend_from_slice(&(data.len() as u32).to_le_bytes());
            z.extend_from_slice(&(body.len() as u32).to_le_bytes());
            z.extend_from_slice(&(name.len() as u16).to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(name.as_bytes());
            z.extend_from_slice(&data);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd = z.len() as u32;
        z.extend_from_slice(&central);
        z.extend_from_slice(b"PK\x05\x06\0\0\0\0\x03\0\x03\0");
        z.extend_from_slice(&(central.len() as u32).to_le_bytes());
        z.extend_from_slice(&cd.to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        let files = unzip(&z, |n| n != "a.txt").unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files["a.shp"], b"shapes, shapes, shapes");
        assert!(unzip(b"not a zip", |_| true).is_err());
    }
}
