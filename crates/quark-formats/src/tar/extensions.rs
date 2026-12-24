//! Bounded metadata for ordinary PAX and GNU TAR members. No output paths,
//! special file restoration, ownership or metadata application.
use super::{check, invalid, MAX_FILE};
use std::io;

pub(super) const MAX_EXTENSION: usize = 64 * 1024;
pub(super) const MAX_PATH: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dialect {
    Posix,
    Gnu,
}
#[derive(Default)]
pub(super) struct Overrides {
    path: Option<Vec<u8>>,
    size: Option<u64>,
    metadata_mask: u8,
}
pub(super) const UID: u8 = 1;
pub(super) const GID: u8 = 2;
pub(super) const MTIME: u8 = 4;
impl Overrides {
    pub(super) fn path(&self) -> Option<&[u8]> {
        self.path.as_deref()
    }
    pub(super) fn size(&self) -> Option<u64> {
        self.size
    }
    pub(super) fn metadata_mask(&self) -> u8 {
        self.metadata_mask
    }
}

fn decimal(bytes: &[u8]) -> io::Result<u64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(invalid("invalid PAX decimal field"));
    }
    bytes.iter().try_fold(0u64, |n, &b| {
        n.checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(b - b'0')))
            .ok_or_else(|| invalid("PAX decimal field overflow"))
    })
}

fn path_value(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_PATH || bytes.contains(&0) {
        return Err(invalid("PAX/GNU name exceeds supported UTF-8 policy"));
    }
    std::str::from_utf8(bytes).map_err(|_| invalid("PAX/GNU name is not UTF-8"))?;
    let mut path = Vec::new();
    path.try_reserve_exact(bytes.len())
        .map_err(|_| invalid("TAR name allocation"))?;
    path.extend_from_slice(bytes);
    Ok(path)
}

fn valid_time(bytes: &[u8]) -> bool {
    let rest = bytes.strip_prefix(b"-").unwrap_or(bytes);
    let mut parts = rest.split(|&b| b == b'.');
    let digits = |s: &[u8]| !s.is_empty() && s.len() <= 32 && s.iter().all(u8::is_ascii_digit);
    parts.next().is_some_and(digits) && parts.next().is_none_or(digits) && parts.next().is_none()
}

/// Parse the declared number of bytes from an already bounded extension record.
/// Repeated recognized keys take their last value in that header. Global and
/// file-local precedence is resolved by the caller.
pub(super) fn parse_pax(
    mut payload: &[u8],
    overrides: &mut Overrides,
    control: &dyn Fn(u64) -> bool,
) -> io::Result<()> {
    if payload.is_empty() || payload.len() > MAX_EXTENSION {
        return Err(invalid("PAX extended header size exceeds policy"));
    }
    while !payload.is_empty() {
        check(control, 0)?;
        let sep = payload
            .iter()
            .position(|&b| b == b' ')
            .filter(|&i| (1..=6).contains(&i))
            .ok_or_else(|| invalid("invalid PAX record length"))?;
        let length = usize::try_from(decimal(&payload[..sep])?)
            .map_err(|_| invalid("PAX record length overflow"))?;
        if length <= sep + 3 || length > payload.len() || payload[length - 1] != b'\n' {
            return Err(invalid("invalid PAX record extent"));
        }
        let record = &payload[sep + 1..length - 1];
        let eq = record
            .iter()
            .position(|&b| b == b'=')
            .filter(|&i| i > 0)
            .ok_or_else(|| invalid("invalid PAX key/value"))?;
        let key = &record[..eq];
        let value = &record[eq + 1..];
        let text = std::str::from_utf8(value).map_err(|_| invalid("PAX value is not UTF-8"))?;
        if value.contains(&0) {
            return Err(invalid("PAX NUL values are unsupported"));
        }
        match key {
            b"path" => {
                // Deleting a structural attribute makes its intended target
                // ambiguous for this subset. Do not fall back silently.
                overrides.path = Some(path_value(value)?);
            }
            b"size" => {
                let size = decimal(value)?;
                if size > MAX_FILE {
                    return Err(invalid("PAX entry exceeds file size budget"));
                }
                overrides.size = Some(size);
            }
            b"hdrcharset" => {
                if !matches!(text, "" | "UTF-8" | "ISO-IR 10646 2000 UTF-8") {
                    return Err(invalid("unsupported PAX header character encoding"));
                }
            }
            b"uid" | b"gid" => {
                if value.is_empty() {
                    return Err(invalid(
                        "empty PAX numeric metadata deletion is unsupported",
                    ));
                }
                decimal(value)?;
                overrides.metadata_mask |= if key == b"uid" { UID } else { GID };
            }
            b"mtime" | b"atime" | b"ctime" => {
                if !valid_time(value) {
                    return Err(invalid("invalid or empty PAX time"));
                }
                if key == b"mtime" {
                    overrides.metadata_mask |= MTIME;
                }
            }
            // Known descriptive fields are not restored and do not alter
            // archive extents, entry names or output permissions.
            b"uname" | b"gname" | b"comment" | b"charset" => {}
            b"linkpath" => return Err(invalid("TAR links are not supported")),
            _ => return Err(invalid("unsupported PAX metadata keyword")),
        }
        payload = &payload[length..];
    }
    Ok(())
}

pub(super) fn parse_longname(payload: &[u8]) -> io::Result<Vec<u8>> {
    let bytes = payload
        .strip_suffix(&[0])
        .ok_or_else(|| invalid("unterminated GNU TAR long name"))?;
    path_value(bytes)
}

/// Encode the portable PAX record length in octets, including its newline.
/// Restricted callers supply fixed ASCII keys and bounded UTF-8 values.
pub(super) fn append_record(out: &mut Vec<u8>, key: &str, value: &str) -> io::Result<()> {
    if value.is_empty() || value.len() > MAX_PATH || value.as_bytes().contains(&0) {
        return Err(invalid("unsupported PAX value"));
    }
    let base = 1 + key.len() + 1 + value.len() + 1;
    let mut length = base + 1;
    for _ in 0..6 {
        let digits = length.to_string();
        let actual = base + digits.len();
        if actual == length {
            if out.len() + length > MAX_EXTENSION {
                return Err(invalid("PAX extended header size exceeds policy"));
            }
            out.try_reserve_exact(length)
                .map_err(|_| invalid("PAX record allocation"))?;
            out.extend_from_slice(digits.as_bytes());
            out.push(b' ');
            out.extend_from_slice(key.as_bytes());
            out.push(b'=');
            out.extend_from_slice(value.as_bytes());
            out.push(b'\n');
            return Ok(());
        }
        length = actual;
    }
    Err(invalid("PAX record length did not converge"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_pax_utf8_and_numeric_record_roundtrip() {
        let mut encoded = Vec::new();
        append_record(&mut encoded, "path", "folder/café.txt").unwrap();
        append_record(&mut encoded, "size", "513").unwrap();
        append_record(&mut encoded, "mtime", "1700000000.125").unwrap();
        let mut attrs = Overrides::default();
        parse_pax(&encoded, &mut attrs, &|_| true).unwrap();
        assert_eq!(attrs.path(), Some("folder/café.txt".as_bytes()));
        assert_eq!(attrs.size(), Some(513));
        let mut local = Overrides::default();
        parse_pax(&encoded, &mut local, &|_| true).unwrap();
        assert!(parse_pax(&encoded, &mut local, &|_| false).is_err());
    }
    #[test]
    fn named_owners_do_not_override_numeric_metadata_validation() {
        let mut encoded = Vec::new();
        append_record(&mut encoded, "uname", "owner").unwrap();
        append_record(&mut encoded, "gname", "group").unwrap();
        let mut attrs = Overrides::default();
        parse_pax(&encoded, &mut attrs, &|_| true).unwrap();
        assert_eq!(attrs.metadata_mask(), 0);
        let mut numbers = Vec::new();
        append_record(&mut numbers, "uid", "1000").unwrap();
        append_record(&mut numbers, "gid", "100").unwrap();
        append_record(&mut numbers, "mtime", "1700000000.125").unwrap();
        parse_pax(&numbers, &mut attrs, &|_| true).unwrap();
        assert_eq!(attrs.metadata_mask(), UID | GID | MTIME);
    }
}
