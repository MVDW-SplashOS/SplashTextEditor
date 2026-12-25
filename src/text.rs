//! Bytes to text and back. What cannot be shown (the encoding, Windows line
//! ends, the newline that ends the file) is kept aside, so that saving an
//! unchanged file writes the same bytes.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Charset {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// what is left: every byte means something in it
    Windows1252,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Format {
    pub charset: Charset,
    pub crlf: bool,
    pub final_newline: bool,
}

impl Default for Format {
    fn default() -> Self {
        Format { charset: Charset::Utf8, crlf: false, final_newline: true }
    }
}

/// 0x80 to 0x9f; the rest is Latin-1. The five unused ones map to themselves.
const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

#[derive(Debug, PartialEq)]
pub struct Binary;

pub fn decode(bytes: &[u8]) -> Result<(String, Format), Binary> {
    let utf16 = |b: &[u8], f: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        if b.len() % 2 == 1 { None } else { String::from_utf16(&units).ok() }
    };
    let (text, charset) = match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => (String::from_utf8(rest.to_vec()).map_err(|_| Binary)?, Charset::Utf8Bom),
        [0xff, 0xfe, rest @ ..] => (utf16(rest, u16::from_le_bytes).ok_or(Binary)?, Charset::Utf16Le),
        [0xfe, 0xff, rest @ ..] => (utf16(rest, u16::from_be_bytes).ok_or(Binary)?, Charset::Utf16Be),
        _ => match std::str::from_utf8(bytes) {
            Ok(s) => (s.to_string(), Charset::Utf8),
            Err(_) => (bytes.iter().map(|b| if (0x80..0xa0).contains(b) { CP1252[*b as usize - 0x80] } else { *b as char }).collect(), Charset::Windows1252),
        },
    };
    // the text widget cannot hold it, and text does not have it
    if text.contains('\0') {
        return Err(Binary);
    }
    let newlines = text.matches('\n').count();
    // only when all of them are: a mixed file stays as it is
    let crlf = newlines > 0 && text.matches("\r\n").count() == newlines && text.matches('\r').count() == newlines;
    let mut text = if crlf { text.replace("\r\n", "\n") } else { text };
    let final_newline = text.is_empty() || (text.len() > 1 && text.ends_with('\n'));
    if final_newline {
        text.pop();
    }
    Ok((text, Format { charset, crlf, final_newline }))
}

/// `None`: the charset has no such character.
pub fn encode(text: &str, f: Format) -> Option<Vec<u8>> {
    let mut t = text.to_string();
    if f.final_newline && !t.is_empty() {
        t.push('\n');
    }
    if f.crlf {
        // pasted text may have them already
        t = t.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Some(match f.charset {
        Charset::Utf8 => t.into_bytes(),
        Charset::Utf8Bom => [&[0xef, 0xbb, 0xbf], t.as_bytes()].concat(),
        Charset::Utf16Le => [0xff, 0xfe].into_iter().chain(t.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        Charset::Utf16Be => [0xfe, 0xff].into_iter().chain(t.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
        Charset::Windows1252 => t
            .chars()
            .map(|c| match c as u32 {
                0..=0x7f | 0xa0..=0xff => Some(c as u8),
                _ => CP1252.iter().position(|x| *x == c).map(|i| i as u8 + 0x80),
            })
            .collect::<Option<_>>()?,
    })
}

/// A title for a document without a file: the start of its first line.
pub fn title(text: &str) -> String {
    let line = text.lines().map(|l| l.trim().trim_start_matches(['#', '/', '*', ' '])).find(|l| !l.is_empty()).unwrap_or("");
    let t: String = line.chars().filter(|c| !c.is_control()).take(40).collect();
    if t.is_empty() { "New Document".into() } else { t.trim().into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_survive() {
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("héé\r\n😀\r\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let all: Vec<u8> = (1..=255).collect();
        for bytes in [&b""[..], b"\n", b"\n\n", b"a", b"a\n", b"a\n\n", b"a\r\nb\r\n", b"a\r\nb", b"a\r\nb\n", b"a\rb\r", b"\r\n", b"\xef\xbb\xbfx\n", "é€😀\n".as_bytes(), b"caf\xe9 \x80\n", &utf16, &all] {
            let (text, f) = decode(bytes).unwrap();
            assert_eq!(encode(&text, f).unwrap(), bytes, "{text:?} {f:?}");
        }
    }

    #[test]
    fn what_is_shown() {
        assert_eq!(decode(b"a\r\nb\r\n").unwrap(), ("a\nb".into(), Format { crlf: true, ..Default::default() }));
        assert_eq!(decode(b"caf\xe9 \x80").unwrap().0, "café €");
        assert_eq!(decode(&[0xfe, 0xff, 0, b'h', 0, b'i']).unwrap().0, "hi");
        assert_eq!(decode(b"\x7fELF\0\0"), Err(Binary));
        assert_eq!(decode(&[0xff, 0xfe, 0]), Err(Binary));
        assert_eq!(encode("😀", Format { charset: Charset::Windows1252, ..Default::default() }), None);
    }

    #[test]
    fn pasted_windows_lines() {
        // text from elsewhere brings its own line ends into a CRLF file
        let (text, f) = decode(b"a\r\nb\r\n").unwrap();
        assert!(f.crlf);
        assert_eq!(encode(&(text + "\nc\r\nd"), f).unwrap(), b"a\r\nb\r\nc\r\nd\r\n");
    }

    #[test]
    fn titles() {
        assert_eq!(title("\n  # Shopping list\nmilk"), "Shopping list");
        assert_eq!(title(" \n\n"), "New Document");
    }
}
