//! Self-contained RFC 4648 base64 encoder and decoder (standard and URL-safe).

const STD_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(alphabet[((triple >> 18) & 0x3f) as usize]);
        out.push(alphabet[((triple >> 12) & 0x3f) as usize]);
        if chunk.len() > 1 {
            out.push(alphabet[((triple >> 6) & 0x3f) as usize]);
        } else if pad {
            out.push(b'=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(triple & 0x3f) as usize]);
        } else if pad {
            out.push(b'=');
        }
    }
    // SAFETY: every pushed byte comes from ASCII alphabet or `=`.
    unsafe { String::from_utf8_unchecked(out) }
}

fn decode_val(b: u8, url_safe: bool) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' if !url_safe => Some(62),
        b'/' if !url_safe => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

fn decode_with(input: &[u8], url_safe: bool, require_pad: bool) -> Result<Vec<u8>, &'static str> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if require_pad && !input.len().is_multiple_of(4) {
        return Err("invalid base64 length");
    }
    let body = if !require_pad {
        let trimmed = input
            .strip_suffix(b"==")
            .or_else(|| input.strip_suffix(b"="))
            .unwrap_or(input);
        if trimmed.len() % 4 == 1 {
            return Err("invalid base64 length");
        }
        trimmed
    } else {
        input
    };
    let mut out = Vec::with_capacity((body.len() / 4) * 3 + 2);
    for (idx, chunk) in body.chunks(4).enumerate() {
        let is_last = (idx + 1) * 4 >= body.len();
        match chunk.len() {
            4 => {
                let pad_count = if is_last && chunk[3] == b'=' {
                    if chunk[2] == b'=' { 2 } else { 1 }
                } else {
                    0
                };
                let v0 = decode_val(chunk[0], url_safe).ok_or("invalid base64 byte")?;
                let v1 = decode_val(chunk[1], url_safe).ok_or("invalid base64 byte")?;
                match pad_count {
                    2 => {
                        if v1 & 0x0f != 0 {
                            return Err("non-zero trailing base64 bits");
                        }
                        out.push((v0 << 2) | (v1 >> 4));
                    }
                    1 => {
                        let v2 = decode_val(chunk[2], url_safe).ok_or("invalid base64 byte")?;
                        if v2 & 0x03 != 0 {
                            return Err("non-zero trailing base64 bits");
                        }
                        out.push((v0 << 2) | (v1 >> 4));
                        out.push((v1 << 4) | (v2 >> 2));
                    }
                    _ => {
                        let v2 = decode_val(chunk[2], url_safe).ok_or("invalid base64 byte")?;
                        let v3 = decode_val(chunk[3], url_safe).ok_or("invalid base64 byte")?;
                        out.push((v0 << 2) | (v1 >> 4));
                        out.push((v1 << 4) | (v2 >> 2));
                        out.push((v2 << 6) | v3);
                    }
                }
            }
            3 => {
                let v0 = decode_val(chunk[0], url_safe).ok_or("invalid base64 byte")?;
                let v1 = decode_val(chunk[1], url_safe).ok_or("invalid base64 byte")?;
                let v2 = decode_val(chunk[2], url_safe).ok_or("invalid base64 byte")?;
                if v2 & 0x03 != 0 {
                    return Err("non-zero trailing base64 bits");
                }
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
            }
            2 => {
                let v0 = decode_val(chunk[0], url_safe).ok_or("invalid base64 byte")?;
                let v1 = decode_val(chunk[1], url_safe).ok_or("invalid base64 byte")?;
                if v1 & 0x0f != 0 {
                    return Err("non-zero trailing base64 bits");
                }
                out.push((v0 << 2) | (v1 >> 4));
            }
            _ => return Err("invalid base64 length"),
        }
    }
    Ok(out)
}

/// Encodes `input` as standard RFC 4648 base64 with `=` padding.
pub fn encode(input: &[u8]) -> String {
    encode_with(input, STD_ALPHABET, true)
}

/// Decodes standard RFC 4648 base64 (with `=` padding).
pub fn decode(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    decode_with(input, false, true)
}

/// Encodes `input` as URL-safe RFC 4648 base64 without padding.
pub fn encode_url_nopad(input: &[u8]) -> String {
    encode_with(input, URL_ALPHABET, false)
}

/// Decodes URL-safe RFC 4648 base64 (with or without `=` padding).
pub fn decode_url(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    decode_with(input, true, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_standard_vectors() {
        let cases: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0, 255, 1], "AP8B"),
            (&[0xfb, 0xff, 0xfe], "+//+"),
        ];
        for &(raw, expected) in cases {
            assert_eq!(encode(raw), expected);
            assert_eq!(decode(expected.as_bytes()).unwrap(), raw);
        }
    }

    #[test]
    fn url_safe_round_trips() {
        let raw = [0xfb, 0xff, 0xfe, 0x00, 0x10];
        let encoded = encode_url_nopad(&raw);
        assert_eq!(encoded, "-__-ABA");
        assert_eq!(decode_url(encoded.as_bytes()).unwrap(), raw);
        assert_eq!(decode_url(b"-__-ABA=").unwrap(), raw);
    }

    #[test]
    fn rejects_invalid_inputs() {
        for bad in [
            &b"not base64"[..],
            &b"Zg="[..],
            &b"Zg"[..],
            &b"Zh=="[..], // non-zero trailing pad bits
            &b"Zm9="[..], // non-zero trailing pad bits
            &b"===="[..],
            &b"Zm==Zm9v"[..],
        ] {
            assert!(
                decode(bad).is_err(),
                "expected error for {:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert!(decode_url(b"a").is_err());
        assert!(decode_url(b"+/==").is_err());
    }
}
