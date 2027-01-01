//! What a release's file is, read from its bytes: a torrent with its info hash, or an NZB. Pure.
//!
//! A torrent is one bencoded dictionary. Its info hash is the SHA-1 of the bytes of the value
//! under `info`, as they stand in the file: written again in another order they would give another
//! hash. So the value's place in the file is found, and nothing of it is rebuilt.

use crate::guide::blob;

/// How deep lists and dictionaries may lie in each other. A torrent needs four or five.
const DEEPEST: usize = 32;

/// A release's file, by what its bytes say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseFile {
    /// A torrent. `info_hash`: its hash of version 1, 40 hexadecimal digits in upper case. `None`
    /// for one of version 2 alone, whose files version 1 cannot name.
    Torrent { info_hash: Option<String> },
    /// An NZB: the list of a usenet post's parts.
    Nzb,
}

/// What these bytes are. `None` for anything else: a web page, an error in JSON, a cut file.
pub fn release_file(bytes: &[u8]) -> Option<ReleaseFile> {
    if let Some(info) = info_of(bytes) {
        let v1 = value_of(info, b"pieces").is_some();
        return Some(ReleaseFile::Torrent {
            info_hash: v1.then(|| blob::sha1_hex(info).to_ascii_uppercase()),
        });
    }
    nzb_start(bytes).map(|_| ReleaseFile::Nzb)
}

/// Where an NZB's text begins, past a byte order mark and white space: at its first `<`. `None`
/// for a file without the root element of one in its head.
pub fn nzb_start(bytes: &[u8]) -> Option<usize> {
    let start = bytes.iter().position(|b| *b == b'<')?;
    let before = bytes[..start]
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&bytes[..start]);
    let head = &bytes[start..bytes.len().min(start + 4096)];
    (before.iter().all(u8::is_ascii_whitespace)
        && head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<nzb")))
    .then_some(start)
}

/// The bytes of a torrent's `info`, when the whole file is one dictionary that has it.
fn info_of(bytes: &[u8]) -> Option<&[u8]> {
    // A file may end in a line break its site added.
    let end = bytes.trim_ascii_end();
    (end_of(end, 0, 0)? == end.len())
        .then(|| value_of(end, b"info"))
        .flatten()
        .filter(|info| info.first() == Some(&b'd'))
}

/// The bytes of the value under `key` in the dictionary that `bytes` begins with.
fn value_of<'a>(bytes: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    if bytes.first() != Some(&b'd') {
        return None;
    }
    let mut at = 1;
    while bytes.get(at)? != &b'e' {
        let (name, next) = text_at(bytes, at)?;
        let end = end_of(bytes, next, 1)?;
        if name == key {
            return bytes.get(next..end);
        }
        at = end;
    }
    None
}

/// Where the value that begins at `at` ends. `None` for bytes that are no bencoding.
fn end_of(bytes: &[u8], at: usize, depth: usize) -> Option<usize> {
    if depth > DEEPEST {
        return None;
    }
    match bytes.get(at)? {
        b'i' => {
            let len = bytes[at + 1..].iter().take(24).position(|b| *b == b'e')?;
            let digits = &bytes[at + 1..at + 1 + len];
            let plain = digits.strip_prefix(b"-").unwrap_or(digits);
            (!plain.is_empty() && plain.iter().all(u8::is_ascii_digit)).then_some(at + len + 2)
        }
        b'l' => {
            let mut at = at + 1;
            while bytes.get(at)? != &b'e' {
                at = end_of(bytes, at, depth + 1)?;
            }
            Some(at + 1)
        }
        b'd' => {
            let mut at = at + 1;
            while bytes.get(at)? != &b'e' {
                let (_, next) = text_at(bytes, at)?;
                at = end_of(bytes, next, depth + 1)?;
            }
            Some(at + 1)
        }
        _ => text_at(bytes, at).map(|(_, end)| end),
    }
}

/// The text at `at`, `4:spam`, and where it ends.
fn text_at(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let rest = bytes.get(at..)?;
    let colon = rest.iter().take(12).position(|b| *b == b':')?;
    let digits = rest.get(..colon).filter(|d| !d.is_empty())?;
    let mut len = 0usize;
    for d in digits {
        if !d.is_ascii_digit() {
            return None;
        }
        len = len.checked_mul(10)?.checked_add(usize::from(d - b'0'))?;
    }
    let start = at + colon + 1;
    let end = start.checked_add(len)?;
    Some((bytes.get(start..end)?, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A torrent with its keys as its maker wrote them: `info` between others, and an unsorted
    /// key inside it, which a rebuilt dictionary would move.
    fn torrent(info: &str) -> Vec<u8> {
        format!("d8:announce20:http://tracker.test/4:info{info}8:url-listl4:spam3:hamee")
            .into_bytes()
    }
    const INFO: &str =
        "d4:name9:Movie.mkv6:lengthi12e12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";

    #[test]
    fn a_torrent_is_known_by_the_hash_of_its_info_as_it_stands() {
        let hash = blob::sha1_hex(INFO.as_bytes()).to_ascii_uppercase();
        assert_eq!(hash.len(), 40);
        let known = Some(ReleaseFile::Torrent {
            info_hash: Some(hash),
        });
        let mut file = torrent(INFO);
        assert_eq!(release_file(&file), known);
        file.extend(b"\r\n");
        assert_eq!(release_file(&file), known, "a line break at the end");

        // One of version 2 alone has no pieces of version 1.
        let newer = torrent("d9:file treede12:meta versioni2e4:name5:Moviee");
        assert_eq!(
            release_file(&newer),
            Some(ReleaseFile::Torrent { info_hash: None })
        );
    }

    #[test]
    fn what_is_no_torrent_and_no_nzb_is_nothing() {
        let whole = torrent(INFO);
        for cut in 0..whole.len() {
            assert_eq!(release_file(&whole[..cut]), None, "cut at {cut}");
        }
        let deep = [vec![b'l'; 50_000], vec![b'e'; 50_000]].concat();
        let huge = b"d4:info99999999999:aaae".to_vec();
        for other in [
            deep,
            huge,
            b"d4:name5:Moviee".to_vec(),
            b"d4:info4:texte".to_vec(),
            b"i-e".to_vec(),
            b"<!DOCTYPE html><html><body>Log in</body></html>".to_vec(),
            br#"{"error":"Invalid API key"}"#.to_vec(),
            b"Here is your file: <nzb></nzb>".to_vec(),
            Vec::new(),
        ] {
            assert_eq!(
                release_file(&other),
                None,
                "{:?}",
                &other[..other.len().min(40)]
            );
        }
    }

    #[test]
    fn an_nzb_is_known_by_its_root() {
        let plain = "<?xml version=\"1.0\"?>\n<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\">\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"></nzb>";
        assert_eq!(release_file(plain.as_bytes()), Some(ReleaseFile::Nzb));
        let marked = format!("\u{feff}\n{plain}");
        assert_eq!(nzb_start(marked.as_bytes()), Some(4));
        assert_eq!(release_file(b"<NZB></NZB>"), Some(ReleaseFile::Nzb));
    }
}
