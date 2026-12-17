//! RFC 4648 base32 without padding: written lowercase, read in either case.

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u16, 0u32);
    for &byte in bytes {
        buffer = buffer << 8 | u16::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[usize::from(buffer >> bits & 31)] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[usize::from(buffer << (5 - bits) & 31)] as char);
    }
    out
}

/// Decodes exactly `N` bytes; any other length, a non-alphabet character or nonzero trailing
/// bits are refused, so each value has one spelling per case.
pub(crate) fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != (N * 8).div_ceil(5) {
        return None;
    }
    let mut out = [0u8; N];
    let (mut buffer, mut bits, mut at) = (0u16, 0u32, 0usize);
    for c in text.bytes() {
        let value = match c.to_ascii_lowercase() {
            c @ b'a'..=b'z' => c - b'a',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        buffer = buffer << 5 | u16::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out[at] = (buffer >> bits) as u8;
            at += 1;
            buffer &= (1 << bits) - 1;
        }
    }
    (buffer == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        // RFC 4648 section 10, lowercased and unpadded.
        for (plain, coded) in [
            ("f", "my"),
            ("fo", "mzxq"),
            ("foo", "mzxw6"),
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ] {
            assert_eq!(encode(plain.as_bytes()), coded);
        }
        assert_eq!(decode::<6>("MZXW6YTBOI"), Some(*b"foobar"));
        assert_eq!(decode::<6>("mzxw6ytboi"), Some(*b"foobar"));
    }

    #[test]
    fn round_trips_and_refuses_bad_text() {
        let bytes: [u8; 26] = core::array::from_fn(|i| (i * 37 + 11) as u8);
        let text = encode(&bytes);
        assert_eq!(text.len(), 42);
        assert_eq!(decode::<26>(&text), Some(bytes));
        assert_eq!(decode::<26>(&text[1..]), None);
        assert_eq!(decode::<26>(&format!("{text}a")), None);
        assert_eq!(decode::<26>(&text.replacen(&text[..1], "1", 1)), None);
        assert_eq!(decode::<1>("mz"), None, "nonzero trailing bits");
        assert_eq!(decode::<1>("my"), Some(*b"f"));
        assert_eq!(decode::<1>("m="), None);
    }
}
