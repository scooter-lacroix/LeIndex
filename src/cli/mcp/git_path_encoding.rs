//! Shared decoding for Git's human-readable pathname headers.

use std::io;

/// Git's C-quoted pathname format: standard single-byte escapes or three
/// octal digits. Preserve raw bytes; lossy UTF-8 could make paths alias.
pub(super) fn unquote_git_path(raw: &[u8]) -> io::Result<Vec<u8>> {
    let Some(quoted) = raw.strip_prefix(b"\"") else {
        return Ok(raw.to_vec());
    };
    let body = quoted
        .strip_suffix(b"\"")
        .ok_or_else(|| invalid("unterminated Git pathname quote"))?;
    let mut bytes = body.iter().copied();
    let mut result = Vec::with_capacity(body.len());
    while let Some(b) = bytes.next() {
        let value = match b {
            b'\\' => match bytes.next() {
                Some(b'a') => 7,
                Some(b'b') => 8,
                Some(b't') => b'\t',
                Some(b'n') => b'\n',
                Some(b'v') => 11,
                Some(b'f') => 12,
                Some(b'r') => b'\r',
                Some(b'\"') => b'\"',
                Some(b'\\') => b'\\',
                Some(first @ b'0'..=b'3') => {
                    let second = octal(bytes.next())?;
                    let third = octal(bytes.next())?;
                    (first - b'0') * 64 + second * 8 + third
                }
                _ => return Err(invalid("unsupported Git pathname escape")),
            },
            b'\"' => return Err(invalid("unexpected Git pathname quote")),
            b => b,
        };
        result.push(value);
    }
    Ok(result)
}

fn octal(byte: Option<u8>) -> io::Result<u8> {
    match byte {
        Some(byte @ b'0'..=b'7') => Ok(byte - b'0'),
        _ => Err(invalid("invalid Git pathname octal escape")),
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
