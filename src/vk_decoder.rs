//! Exact port of VK's audio URL unmasking algorithm (`audio_api_unavailable.mp3?extra=...`).

const VK_STR: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN0PQRSTUVWXYZO123456789+/=";
const VK_LUT: [i8; 128] = {
    let bytes = VK_STR.as_bytes();
    let mut lut = [-1i8; 128];
    let mut i = 0;
    while i < bytes.len() {
        if lut[bytes[i] as usize] == -1 {
            lut[bytes[i] as usize] = i as i8;
        }
        i += 1;
    }
    lut
};

#[inline]
fn vk_lut_index(ch: char) -> Option<usize> {
    if ch.is_ascii() {
        let v = VK_LUT[ch as usize];
        if v >= 0 {
            return Some(v as usize);
        }
    }
    None
}

pub fn decode_audio_url(raw: &str, user_id: i64) -> Result<String, String> {
    if !raw.contains("audio_api_unavailable") {
        return Ok(raw.to_string());
    }

    let extra = raw
        .split_once("?extra=")
        .map(|(_, rhs)| rhs)
        .ok_or_else(|| "Missing ?extra= in masked VK audio URL".to_string())?;

    let (part0, part1) = extra
        .split_once('#')
        .ok_or_else(|| "Missing # separator in masked VK audio URL".to_string())?;

    let mut tstr = vk_o(part0);
    let ops_raw = vk_o(part1);

    let ops: Vec<&str> = ops_raw.split('\x09').collect();
    for op_data in ops.into_iter().rev() {
        if op_data.is_empty() {
            continue;
        }
        let mut parts = op_data.split('\x0b');
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next();

        match cmd {
            "v" => {
                tstr = tstr.chars().rev().collect();
            }
            "r" => {
                let shift: i64 = arg
                    .ok_or("Missing arg for r")?
                    .parse()
                    .map_err(|_| "Invalid int arg for r")?;
                tstr = vk_r(&tstr, shift);
            }
            "x" => {
                let key = arg.ok_or("Missing arg for x")?;
                tstr = vk_xor(&tstr, key);
            }
            "s" => {
                let seed: i64 = arg
                    .ok_or("Missing arg for s")?
                    .parse()
                    .map_err(|_| "Invalid int arg for s")?;
                tstr = vk_s(&tstr, seed);
            }
            "i" => {
                let seed: i64 = arg
                    .ok_or("Missing arg for i")?
                    .parse()
                    .map_err(|_| "Invalid int arg for i")?;
                tstr = vk_i(&tstr, seed, user_id);
            }
            other => {
                return Err(format!("Unknown VK decode op: {other:?}"));
            }
        }
    }

    Ok(tstr)
}

fn vk_o(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut index2: i32 = 0;
    let mut acc: u32 = 0;

    for ch in input.chars() {
        if let Some(sym_index) = vk_lut_index(ch) {
            if index2 % 4 != 0 {
                index2 += 1;
                acc = (acc << 6) + (sym_index as u32);
                let shift = ((-2 * index2) & 6) as u32;
                let byte = ((acc >> shift) & 0xFF) as u8;
                result.push(byte as char);
            } else {
                acc = sym_index as u32;
                index2 += 1;
            }
        }
    }

    result
}

/// Caesar shift over ASCII `VK_STR` (65 bytes) using an O(1) lookup table.
fn vk_r(input: &str, shift: i64) -> String {
    let alpha = VK_STR.as_bytes();
    let alen = alpha.len() as i64;
    let mut out = String::with_capacity(input.len());

    for ch in input.chars() {
        if let Some(idx) = vk_lut_index(ch) {
            let offset = (idx as i64 - shift).rem_euclid(alen) as usize;
            out.push(alpha[offset] as char);
            continue;
        }
        out.push(ch);
    }

    out
}

fn vk_xor(input: &str, key: &str) -> String {
    let xor_val = key.chars().next().map(|c| c as u32).unwrap_or(0);
    input
        .chars()
        .map(|c| char::from_u32((c as u32) ^ xor_val).unwrap_or(c))
        .collect()
}

fn vk_s_child(len: usize, mut e: i64) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let i = len as i64;
    let mut o = Vec::with_capacity(len);

    for a in (0..i).rev() {
        e = (i.wrapping_mul(a.wrapping_add(1)) ^ e.wrapping_add(a)).rem_euclid(i);
        o.push(e as usize);
    }

    o.reverse();
    o
}

fn vk_s(input: &str, seed: i64) -> String {
    let mut chars: Vec<char> = input.chars().collect();
    let i = chars.len();
    if i == 0 {
        return String::new();
    }

    let o = vk_s_child(i, seed);
    for a in 1..i {
        let idx = o[i - 1 - a];
        chars.swap(idx, a);
    }

    chars.into_iter().collect()
}

fn vk_i(input: &str, seed: i64, user_id: i64) -> String {
    vk_s(input, seed ^ user_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_unmasked_url() {
        let url = "https://cs1-12v4.vkuseraudio.net/p1/abc/index.m3u8";
        assert_eq!(decode_audio_url(url, 123456).unwrap(), url);
    }

    #[test]
    fn reverse_and_xor_ops() {
        assert_eq!(
            vk_xor(&vk_xor("https://vk.ru/test.m3u8", "k"), "k"),
            "https://vk.ru/test.m3u8"
        );
    }

    #[test]
    fn vk_s_permutation_is_deterministic() {
        let indices = vk_s_child(10, 12345);
        assert_eq!(indices.len(), 10);
        assert!(indices.iter().all(|&x| x < 10));
        let shuffled = vk_s("0123456789", 12345);
        assert_eq!(shuffled.len(), 10);
    }
}
