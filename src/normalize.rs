//! Line normalization shared by every content comparison in the tool.
//!
//! Two lines are considered the same when they are equal after
//! [`normalize_line`]: the trailing carriage return is dropped, leading and
//! trailing whitespace is removed and every internal run of whitespace becomes
//! one space. Nothing else is touched: case, punctuation and comments are
//! compared as written, so a match can always be confirmed by eye.

/// Normalize `raw` into `out`, reusing the allocation of `out`.
///
/// Invalid UTF-8 is replaced lossily; the result is only used for comparison.
pub fn normalize_into(raw: &[u8], out: &mut String) {
    out.clear();
    let text = String::from_utf8_lossy(raw);
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch == '\u{feff}' {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
}

/// Normalize one line of text. See the module documentation for the rules.
pub fn normalize_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    normalize_into(line.as_bytes(), &mut out);
    out
}

/// A normalized line is significant when it can carry evidence on its own:
/// at least three non-space characters, one of them alphanumeric. Lines such
/// as `}`, `);` or `fi` are never counted as matches.
pub fn is_significant(normalized: &str) -> bool {
    let mut non_space = 0usize;
    let mut alnum = false;
    for ch in normalized.chars() {
        if !ch.is_whitespace() {
            non_space += 1;
            alnum |= ch.is_alphanumeric();
        }
    }
    non_space >= 3 && alnum
}

/// 64-bit FNV-1a hash of a normalized line. Used as a compact key; every
/// reported match is re-checked on the text itself by the caller's sample.
pub fn line_hash(normalized: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalized.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Split a buffer into lines on `\n`. The terminator is not included and a
/// final empty piece after a trailing newline is not produced.
pub fn split_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let trimmed = match bytes.last() {
        Some(b'\n') => &bytes[..bytes.len() - 1],
        _ => bytes,
    };
    let empty = bytes.is_empty();
    trimmed.split(|b| *b == b'\n').filter(move |_| !empty)
}

/// Heuristic used by git itself: a NUL byte in the first 8000 bytes means the
/// content is treated as binary and is not compared line by line.
pub fn looks_binary(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8000)];
    head.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_whitespace_and_trims() {
        assert_eq!(normalize_line("  if x  ==\t1:  \r"), "if x == 1:");
        assert_eq!(normalize_line("\t\t"), "");
        assert_eq!(normalize_line("a"), "a");
    }

    #[test]
    fn crlf_and_lf_lines_are_equal() {
        assert_eq!(normalize_line("return 1;\r"), normalize_line("return 1;"));
    }

    #[test]
    fn significance_excludes_punctuation_only_lines() {
        assert!(!is_significant("}"));
        assert!(!is_significant(");"));
        assert!(!is_significant("fi"));
        assert!(is_significant("x=1"));
        assert!(is_significant("return None"));
    }

    #[test]
    fn split_lines_handles_trailing_newline_and_empty() {
        let lines: Vec<&[u8]> = split_lines(b"a\nb\n").collect();
        assert_eq!(lines, vec![b"a".as_slice(), b"b".as_slice()]);
        let lines: Vec<&[u8]> = split_lines(b"a\n\nb").collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(split_lines(b"").count(), 0);
        assert_eq!(split_lines(b"\n").count(), 1);
    }

    #[test]
    fn binary_detection() {
        assert!(looks_binary(b"ab\0cd"));
        assert!(!looks_binary(b"plain text\n"));
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(line_hash(""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(line_hash("a"), line_hash("b"));
    }
}
