"""Generate the Quark-owned default fold map from official Unicode 9 data only."""
from pathlib import Path
import hashlib
D=Path(__file__).resolve().parent.parent
data_path=D/"crates/quark-core/third-party-notices/unicode-9.0.0/CaseFolding.txt"
data=data_path.read_bytes()
assert hashlib.sha256(data).hexdigest()=="37d40cf8c2c35637f4a04e746814e1fc4eb764c272bed9238a87ee96a4866857"
rows={}
for line in data.decode().splitlines():
    payload=line.split("#",1)[0].strip()
    if not payload: continue
    source,kind,targets,_=payload.split(";")
    if kind.strip() not in ("C","F"): continue
    source=int(source,16)
    targets=[int(c,16) for c in targets.split()]
    assert source not in rows and 1<=len(targets)<=3
    assert all(0<=x<=0x10ffff and not 0xd800<=x<=0xdfff for x in [source]+targets)
    rows[source]=targets
assert len(rows)==1401
header="""//! Unicode 9.0.0 default (non-Turkic) full case folding for Quark path keys.
//!
//! This lookup is generated from the official CaseFolding.txt C/F mappings.
//! Data copyright © 2016 Unicode, Inc. Data provenance and permission notices
//! are in third-party-notices/unicode-9.0.0. Quark's lookup code is original.
//! Do not refresh the Unicode version without a separate path-policy review.

/// Concatenate the default full mapping of each input scalar; unmapped scalars
/// remain unchanged. The caller retains normalization and path validation.
pub(crate) fn fold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for scalar in input.chars() {
        match DEFAULT_FULL.binary_search_by_key(&(scalar as u32), |entry| entry.0) {
            Ok(index) => out.push_str(DEFAULT_FULL[index].1),
            Err(_) => out.push(scalar),
        }
    }
    out
}

// Sorted by the source scalar. Unicode data C and F statuses only;
// S (simple-only) and T (locale-specific Turkic) are deliberately excluded.
const DEFAULT_FULL: &[(u32, &str)] = &[
"""
tail=""" ];

#[cfg(test)]
mod tests {
    use super::{fold, DEFAULT_FULL};

    #[test]
    fn sorted_unique_valid_mapping_and_default_behavior() {
        assert_eq!(DEFAULT_FULL.len(), 1401);
        assert!(DEFAULT_FULL.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(DEFAULT_FULL.iter().all(|&(scalar, mapped)| {
            char::from_u32(scalar).is_some() && (1..=3).contains(&mapped.chars().count())
        }));
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(fold("Iİ"), "ii\\u{307}");
        assert_eq!(fold("\\u{1c90}\\u{10d0}"), "\\u{1c90}\\u{10d0}");
        assert_eq!(fold(""), "");
    }
}
"""
lines=[f'    (0x{k:x}, "'+''.join('\\u{'+format(v,'x')+'}' for v in rows[k])+'"),\n' for k in sorted(rows)]
out=D/"crates/quark-core/src/unicode9_casefold.rs"
out.parent.mkdir(parents=True,exist_ok=True)
out.write_text(header+''.join(lines)+tail.lstrip(),encoding="utf-8",newline="\n")
