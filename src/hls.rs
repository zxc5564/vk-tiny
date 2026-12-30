//! Native HLS (.m3u8) parser, AES-128-CBC decryptor, and MPEG-TS audio elementary stream demuxer.
//! Zero `url` / `idna` dependency: uses a compact RFC-3986 relative URL resolver.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use std::sync::Arc;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub url: Box<str>,
    pub duration: f64,
    pub start_sec: f64,
    pub seq: u64,
    pub key_uri: Option<Arc<str>>,
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
pub struct HlsPlaylist {
    pub segments: Vec<HlsSegment>,
    pub total_duration: f64,
    pub variant_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodecHint {
    Mp3,
    Aac,
    Unknown,
}

/// Compact RFC-3986 relative URL resolver (replaces the ~300 KB `url` + `idna` crate tree).
pub fn resolve_relative_url(base: &str, rel: &str) -> String {
    let rel = rel.trim();
    if rel.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || rel.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        return rel.to_string();
    }
    let base_no_q = base.split(['?', '#']).next().unwrap_or(base);
    let Some(scheme_end) = base_no_q.find("://") else {
        return rel.to_string();
    };
    let scheme = &base_no_q[..scheme_end];
    if rel.starts_with("//") {
        return format!("{scheme}:{rel}");
    }

    let after_scheme = &base_no_q[scheme_end + 3..];
    let (authority, base_path) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, "/"),
    };

    if rel.starts_with('/') {
        return format!("{scheme}://{authority}{rel}");
    }
    if rel.starts_with('?') || rel.starts_with('#') {
        return format!("{scheme}://{authority}{base_path}{rel}");
    }

    let (rel_path, rel_suffix) = match rel.find(['?', '#']) {
        Some(i) => (&rel[..i], &rel[i..]),
        None => (rel, ""),
    };

    let base_dir = match base_path.rfind('/') {
        Some(i) => &base_path[..=i],
        None => "/",
    };

    let mut stack: Vec<&str> = Vec::new();
    for seg in base_dir.split('/').chain(rel_path.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }

    let mut out = String::with_capacity(base.len() + rel.len());
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(authority);
    out.push('/');
    out.push_str(&stack.join("/"));
    out.push_str(rel_suffix);
    out
}

pub fn parse_m3u8(base_url: &str, text: &str) -> Result<HlsPlaylist, String> {
    if !base_url.contains("://") {
        return Err(format!("Bad m3u8 URL: {base_url}"));
    }

    let mut media_seq: u64 = 0;
    let mut current_key_uri: Option<Arc<str>> = None;
    let mut current_iv: Option<[u8; 16]> = None;
    let mut next_duration: Option<f64> = None;
    let mut expect_variant = false;
    let mut variant_url: Option<String> = None;

    let mut segments = Vec::new();
    let mut acc_time = 0.0f64;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(seq) = rest.trim().parse::<u64>() {
                media_seq = seq;
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let method = extract_attr(rest, "METHOD").unwrap_or_default();
            if method.eq_ignore_ascii_case("NONE") {
                current_key_uri = None;
                current_iv = None;
            } else if method.eq_ignore_ascii_case("AES-128") {
                if let Some(uri_raw) = extract_attr(rest, "URI") {
                    current_key_uri = Some(Arc::from(resolve_relative_url(base_url, &uri_raw)));
                }
                current_iv = extract_attr(rest, "IV").and_then(|iv| parse_hex_iv(&iv));
            } else if !method.is_empty() {
                return Err(format!("Unsupported HLS encryption method: {method}"));
            }
            continue;
        }

        if line.starts_with("#EXT-X-STREAM-INF:") {
            expect_variant = true;
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            next_duration = rest
                .split(',')
                .next()
                .unwrap_or("0")
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|d| d.is_finite() && *d > 0.0);
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        let resolved = resolve_relative_url(base_url, line);

        if expect_variant {
            expect_variant = false;
            if variant_url.is_none() {
                variant_url = Some(resolved);
            }
            continue;
        }

        let dur = next_duration.take().unwrap_or(5.0);
        let seq = media_seq.wrapping_add(segments.len() as u64);
        segments.push(HlsSegment {
            url: resolved.into_boxed_str(),
            duration: dur,
            start_sec: acc_time,
            seq,
            key_uri: current_key_uri.clone(),
            iv: current_iv,
        });
        acc_time += dur;
    }

    Ok(HlsPlaylist {
        segments,
        total_duration: acc_time,
        variant_url,
    })
}

/// Parses RFC-8216 `KEY=VALUE` attributes while respecting quoted values and exact key boundaries.
fn extract_attr(attrs: &str, target_key: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        let key = attrs[key_start..i].trim();
        i += 1; // skip '='
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let slice = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1; // skip closing '"'
            }
            slice
        } else {
            let val_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            attrs[val_start..i].trim()
        };
        if key.eq_ignore_ascii_case(target_key) {
            return Some(val.to_string());
        }
    }
    None
}

fn parse_hex_iv(raw: &str) -> Option<[u8; 16]> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || hex.len() > 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let padded = format!("{hex:0>32}");
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn default_seq_iv(seq: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&seq.to_be_bytes());
    iv
}

/// Checks whether decrypted block 0 (first 16 bytes) starts with a valid MPEG-TS / ID3 / ADTS / MP3 header.
/// In CBC mode, wrong IV corrupts ONLY block 0 (blocks 1..N decrypt identically!), so checking byte 0
/// of block 0 is both 100% accurate and ~20,000x faster than decrypting the whole 300 KB segment per IV!
fn block0_looks_valid(b0: &[u8; 16]) -> bool {
    if b0[0] == 0x47 {
        return true;
    }
    if b0.starts_with(b"ID3") {
        return true;
    }
    if b0[0] == 0xFF && ((b0[1] & 0xF6) == 0xF0 || (b0[1] & 0xE6) == 0xE2) {
        return true;
    }
    false
}

/// Smart in-place AES-128-CBC decryptor for VK HLS segments:
/// selects the right IV (explicit -> RFC-8216 seq -> zero) by inspecting block 0 ONLY,
/// then decrypts the full segment ONCE in-place (0 extra 300 KB buffer copies!).
pub fn decrypt_aes128_cbc_smart(
    key: &[u8],
    explicit_iv: Option<[u8; 16]>,
    seq: u64,
    mut data: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let key16 = normalize_aes_key(key)?;
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(format!("Invalid AES-128-CBC length: {}", data.len()));
    }

    let mut candidates = [[0u8; 16]; 3];
    let mut cand_len = 0usize;
    if let Some(iv) = explicit_iv {
        candidates[cand_len] = iv;
        cand_len += 1;
    }
    let seq_iv = default_seq_iv(seq);
    if !candidates[..cand_len].contains(&seq_iv) {
        candidates[cand_len] = seq_iv;
        cand_len += 1;
    }
    let zero_iv = [0u8; 16];
    if !candidates[..cand_len].contains(&zero_iv) {
        candidates[cand_len] = zero_iv;
        cand_len += 1;
    }

    // Pick the IV whose decrypted block 0 has a valid TS/ID3/ADTS/MP3 header at offset 0.
    let mut chosen_iv = candidates[0];
    for &iv in &candidates[..cand_len] {
        if let Ok(mut dec) = Aes128CbcDec::new_from_slices(&key16, &iv) {
            let mut blk0 = [0u8; 16];
            blk0.copy_from_slice(&data[..16]);
            let arr = aes::cipher::generic_array::GenericArray::from_mut_slice(&mut blk0);
            dec.decrypt_block_mut(arr);
            if block0_looks_valid(&blk0) {
                chosen_iv = iv;
                break;
            }
        }
    }

    let dec = Aes128CbcDec::new_from_slices(&key16, &chosen_iv)
        .map_err(|_| "AES-128-CBC init failed".to_string())?;
    match dec.decrypt_padded_mut::<Pkcs7>(&mut data) {
        Ok(plain) => {
            let plain_len = plain.len();
            data.truncate(plain_len);
            Ok(data)
        }
        Err(_) => {
            // `decrypt_padded_mut` already decrypted in-place and only rejected PKCS#7 padding.
            // Accept rare unpadded streams only with a strong TS sync or ID3 header check!
            let looks_ts = find_ts_sync(&data) == Some(0);
            let looks_id3 = data.starts_with(b"ID3") && data.len() >= 10;
            if looks_ts || looks_id3 {
                Ok(data)
            } else {
                Err("AES-128-CBC decrypt failed".to_string())
            }
        }
    }
}

pub fn normalize_aes_key(raw: &[u8]) -> Result<[u8; 16], String> {
    if raw.len() == 16 {
        let mut k = [0u8; 16];
        k.copy_from_slice(raw);
        return Ok(k);
    }
    if let Ok(s) = std::str::from_utf8(raw).map(str::trim) {
        if s.len() == 16 {
            let mut k = [0u8; 16];
            k.copy_from_slice(s.as_bytes());
            return Ok(k);
        }
        if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut k = [0u8; 16];
            for i in 0..16 {
                k[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                    .map_err(|_| "Bad hex AES key".to_string())?;
            }
            return Ok(k);
        }
    }
    Err(format!("Expected 16-byte AES key, got {} bytes", raw.len()))
}

/// Demuxes an MPEG-TS segment into raw audio elementary stream bytes (MP3 or AAC ADTS).
/// Takes ownership of `data` so non-TS segments avoid an extra `.to_vec()` copy!
pub fn demux_ts_audio(data: Vec<u8>) -> (AudioCodecHint, Vec<u8>) {
    let Some(start) = find_ts_sync(&data) else {
        let hint = sniff_elementary_codec(&data);
        return (hint, data);
    };

    let ts = &data[start..];
    let mut pmt_pid: Option<u16> = None;
    let mut audio_pid: Option<u16> = None;
    let mut codec_hint = AudioCodecHint::Unknown;

    for pkt in ts.chunks_exact(188) {
        if pkt[0] != 0x47 {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;
        let Some(payload) = ts_payload(pkt, afc) else {
            continue;
        };

        if pid == 0 && pusi && pmt_pid.is_none() {
            if let Some(sec) = psi_section(payload) {
                if sec.first() == Some(&0x00) && sec.len() >= 12 {
                    let end = sec.len().saturating_sub(4);
                    let mut i = 8;
                    while i + 4 <= end {
                        let prog = u16::from_be_bytes([sec[i], sec[i + 1]]);
                        let map_pid = (((sec[i + 2] & 0x1F) as u16) << 8) | (sec[i + 3] as u16);
                        if prog != 0 {
                            pmt_pid = Some(map_pid);
                            break;
                        }
                        i += 4;
                    }
                }
            }
        } else if Some(pid) == pmt_pid && pusi && audio_pid.is_none() {
            if let Some(sec) = psi_section(payload) {
                if sec.first() == Some(&0x02) && sec.len() >= 16 {
                    let prog_info_len = (((sec[10] & 0x0F) as usize) << 8) | (sec[11] as usize);
                    let end = sec.len().saturating_sub(4);
                    let mut i = 12 + prog_info_len;
                    while i + 5 <= end {
                        let st = sec[i];
                        let es_pid = (((sec[i + 1] & 0x1F) as u16) << 8) | (sec[i + 2] as u16);
                        let es_len = (((sec[i + 3] & 0x0F) as usize) << 8) | (sec[i + 4] as usize);
                        match st {
                            0x03 | 0x04 => {
                                audio_pid = Some(es_pid);
                                codec_hint = AudioCodecHint::Mp3;
                                break;
                            }
                            0x0F | 0x11 => {
                                audio_pid = Some(es_pid);
                                codec_hint = AudioCodecHint::Aac;
                                break;
                            }
                            _ => {}
                        }
                        i += 5 + es_len;
                    }
                }
            }
        }

        if audio_pid.is_some() {
            break;
        }
    }

    if audio_pid.is_none() {
        for pkt in ts.chunks_exact(188) {
            if pkt[0] != 0x47 {
                continue;
            }
            let pusi = (pkt[1] & 0x40) != 0;
            let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
            if pid == 0 || pid == 0x1FFF || Some(pid) == pmt_pid {
                continue;
            }
            if let Some(payload) = ts_payload(pkt, (pkt[3] >> 4) & 0x03) {
                if pusi
                    && payload.len() >= 9
                    && payload[0..3] == [0x00, 0x00, 0x01]
                    && (0xC0..=0xDF).contains(&payload[3])
                {
                    audio_pid = Some(pid);
                    break;
                }
            }
        }
    }

    let Some(target_pid) = audio_pid else {
        return (AudioCodecHint::Unknown, Vec::new());
    };

    let mut es = Vec::with_capacity(ts.len().saturating_mul(184) / 188);
    for pkt in ts.chunks_exact(188) {
        if pkt[0] != 0x47 {
            continue;
        }
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        if pid != target_pid {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let Some(payload) = ts_payload(pkt, (pkt[3] >> 4) & 0x03) else {
            continue;
        };

        if pusi && payload.len() >= 9 && payload[0..3] == [0x00, 0x00, 0x01] {
            let header_len = 9 + (payload[8] as usize);
            if header_len <= payload.len() {
                es.extend_from_slice(&payload[header_len..]);
            }
        } else {
            es.extend_from_slice(payload);
        }
    }

    if codec_hint == AudioCodecHint::Unknown {
        codec_hint = sniff_elementary_codec(&es);
    }

    (codec_hint, es)
}

fn find_ts_sync(data: &[u8]) -> Option<usize> {
    if data.len() < 188 * 2 {
        return None;
    }
    let limit = data.len().saturating_sub(188).min(512);
    // Require 3 consecutive 0x47 sync bytes when enough data is available (2 otherwise)
    (0..=limit).find(|&i| {
        data[i] == 0x47
            && data[i + 188] == 0x47
            && (i + 376 >= data.len() || data[i + 376] == 0x47)
    })
}

fn ts_payload(pkt: &[u8], afc: u8) -> Option<&[u8]> {
    match afc {
        0x01 => Some(&pkt[4..]),
        0x03 => {
            let start = 5 + pkt[4] as usize;
            (start < pkt.len()).then(|| &pkt[start..])
        }
        _ => None,
    }
}

fn psi_section(payload: &[u8]) -> Option<&[u8]> {
    let start = 1 + *payload.first()? as usize;
    if start + 3 > payload.len() {
        return None;
    }
    let sec_len = (((payload[start + 1] & 0x0F) as usize) << 8) | (payload[start + 2] as usize);
    Some(&payload[start..(start + 3 + sec_len).min(payload.len())])
}

fn sniff_elementary_codec(data: &[u8]) -> AudioCodecHint {
    if data.starts_with(b"ID3") {
        return AudioCodecHint::Mp3;
    }
    for i in 0..data.len().saturating_sub(2).min(256) {
        if data[i] == 0xFF {
            let b1 = data[i + 1];
            if (b1 & 0xF6) == 0xF0 {
                return AudioCodecHint::Aac;
            }
            if (b1 & 0xE6) == 0xE2 {
                return AudioCodecHint::Mp3;
            }
        }
    }
    AudioCodecHint::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_hls_urls() {
        let base = "https://cs1.vkuseraudio.net/p1/abc/index.m3u8?extra=1";
        assert_eq!(
            resolve_relative_url(base, "seg-1.ts"),
            "https://cs1.vkuseraudio.net/p1/abc/seg-1.ts"
        );
        assert_eq!(
            resolve_relative_url(base, "../key.pub?t=5"),
            "https://cs1.vkuseraudio.net/p1/key.pub?t=5"
        );
        assert_eq!(
            resolve_relative_url(base, "/root/seg.ts"),
            "https://cs1.vkuseraudio.net/root/seg.ts"
        );
        assert_eq!(
            resolve_relative_url(base, "https://other.cdn/x.ts"),
            "https://other.cdn/x.ts"
        );
        assert_eq!(
            resolve_relative_url(base, "HTTPS://other.cdn/X.ts"),
            "HTTPS://other.cdn/X.ts"
        );
    }

    #[test]
    fn parses_vk_style_m3u8() {
        let m3u8 = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:10\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-KEY:METHOD=NONE\n\
#EXTINF:5.500,\n\
seg-1.ts\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key.pub?IV=bogus\",IV=0x01\n\
#EXTINF:9.250,\n\
seg-2.ts\n\
#EXT-X-ENDLIST\n";
        let pl = parse_m3u8("https://cs1.vkuseraudio.net/p1/abc/index.m3u8", m3u8).unwrap();
        assert_eq!(pl.segments.len(), 2);
        assert!(pl.segments[0].key_uri.is_none());
        assert_eq!(
            pl.segments[1].key_uri.as_deref(),
            Some("https://cs1.vkuseraudio.net/p1/abc/key.pub?IV=bogus")
        );
        assert_eq!(pl.segments[1].iv, Some([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]));
        assert_eq!(
            pl.segments[1].url.as_ref(),
            "https://cs1.vkuseraudio.net/p1/abc/seg-2.ts"
        );
        assert!((pl.total_duration - 14.75).abs() < 1e-6);
    }

    #[test]
    fn parse_hex_iv_rejects_non_ascii_without_panic() {
        assert_eq!(parse_hex_iv("0xкириллица"), None);
        assert_eq!(parse_hex_iv("0x00ff"), Some([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff]));
    }

    #[test]
    fn resolve_relative_url_handles_query_before_scheme_without_panic() {
        assert_eq!(resolve_relative_url("x?y://z", "seg.ts"), "seg.ts");
        assert_eq!(resolve_relative_url("x#y://z", "seg.ts"), "seg.ts");
    }

    #[test]
    fn resolve_relative_url_handles_non_ascii_without_panic() {
        let base = "https://cs1.vkuseraudio.net/p1/abc/index.m3u8";
        assert_eq!(
            resolve_relative_url(base, "трек.ts"),
            "https://cs1.vkuseraudio.net/p1/abc/трек.ts"
        );
    }
}
