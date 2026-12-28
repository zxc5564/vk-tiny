//! Native HLS (.m3u8) parser, AES-128-CBC decryptor, and MPEG-TS audio elementary stream demuxer.
//! Zero `url` / `idna` dependency: uses a compact RFC-3986 relative URL resolver.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub url: String,
    pub duration: f64,
    pub start_sec: f64,
    pub seq: u64,
    pub key_uri: Option<String>,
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
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    let Some(scheme_end) = base.find("://") else {
        return rel.to_string();
    };
    let scheme = &base[..scheme_end];
    if rel.starts_with("//") {
        return format!("{scheme}:{rel}");
    }

    let base_no_q = base.split(['?', '#']).next().unwrap_or(base);
    let after_scheme = &base_no_q[scheme_end + 3..];
    let (authority, base_path) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, "/"),
    };

    if rel.starts_with('/') {
        return format!("{scheme}://{authority}{rel}");
    }
    if rel.starts_with('?') {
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
    let mut current_key_uri: Option<String> = None;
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
                    current_key_uri = Some(resolve_relative_url(base_url, &uri_raw));
                }
                current_iv = extract_attr(rest, "IV").and_then(|iv| parse_hex_iv(&iv));
            }
            continue;
        }

        if line.starts_with("#EXT-X-STREAM-INF:") {
            expect_variant = true;
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            next_duration = rest.split(',').next().unwrap_or("0").trim().parse().ok();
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
        let seq = media_seq + segments.len() as u64;
        segments.push(HlsSegment {
            url: resolved,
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

fn extract_attr(attrs: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let pos = attrs.find(&needle)?;
    let rest = &attrs[pos + needle.len()..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_string())
    } else {
        let end = rest.find(',').unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

fn parse_hex_iv(raw: &str) -> Option<[u8; 16]> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || hex.len() > 32 {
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

/// Smart AES-128-CBC decryptor for VK HLS segments:
/// tries explicit IV -> RFC-8216 sequence IV -> zero IV, verifying MPEG-TS sync byte `0x47`.
pub fn decrypt_aes128_cbc_smart(
    key: &[u8],
    explicit_iv: Option<[u8; 16]>,
    seq: u64,
    data: &[u8],
) -> Result<Vec<u8>, String> {
    let key16 = normalize_aes_key(key)?;
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(format!("Invalid AES-128-CBC length: {}", data.len()));
    }

    let mut candidates = Vec::with_capacity(3);
    if let Some(iv) = explicit_iv {
        candidates.push(iv);
    }
    let seq_iv = default_seq_iv(seq);
    if !candidates.contains(&seq_iv) {
        candidates.push(seq_iv);
    }
    let zero_iv = [0u8; 16];
    if !candidates.contains(&zero_iv) {
        candidates.push(zero_iv);
    }

    let mut first_valid_pkcs7: Option<Vec<u8>> = None;
    for iv in &candidates {
        if let Ok(dec) = Aes128CbcDec::new_from_slices(&key16, iv) {
            if let Ok(plain) = dec.decrypt_padded_vec_mut::<Pkcs7>(data) {
                if find_ts_sync(&plain).is_some() {
                    return Ok(plain);
                }
                if first_valid_pkcs7.is_none() {
                    first_valid_pkcs7 = Some(plain);
                }
            }
        }
    }

    if let Some(plain) = first_valid_pkcs7 {
        return Ok(plain);
    }

    for iv in &candidates {
        if let Ok(mut dec) = Aes128CbcDec::new_from_slices(&key16, iv) {
            let mut buf = data.to_vec();
            for blk in buf.chunks_exact_mut(16) {
                let arr = aes::cipher::generic_array::GenericArray::from_mut_slice(blk);
                dec.decrypt_block_mut(arr);
            }
            if find_ts_sync(&buf).is_some() {
                return Ok(buf);
            }
        }
    }

    Err("AES-128-CBC decrypt failed for all candidate IVs".to_string())
}

fn normalize_aes_key(raw: &[u8]) -> Result<[u8; 16], String> {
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
        if s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit()) {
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
pub fn demux_ts_audio(data: &[u8]) -> (AudioCodecHint, Vec<u8>) {
    let Some(start) = find_ts_sync(data) else {
        return (sniff_elementary_codec(data), data.to_vec());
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

    let mut es = Vec::with_capacity(ts.len() * 3 / 4);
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
    if data.len() < 188 {
        return None;
    }
    let limit = data.len().saturating_sub(188).min(512);
    (0..=limit).find(|&i| data[i] == 0x47 && (i + 188 >= data.len() || data[i + 188] == 0x47))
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
#EXT-X-KEY:METHOD=AES-128,URI=\"key.pub\"\n\
#EXTINF:9.250,\n\
seg-2.ts\n\
#EXT-X-ENDLIST\n";
        let pl = parse_m3u8("https://cs1.vkuseraudio.net/p1/abc/index.m3u8", m3u8).unwrap();
        assert_eq!(pl.segments.len(), 2);
        assert!(pl.segments[0].key_uri.is_none());
        assert_eq!(
            pl.segments[1].key_uri.as_deref(),
            Some("https://cs1.vkuseraudio.net/p1/abc/key.pub")
        );
        assert_eq!(
            pl.segments[1].url,
            "https://cs1.vkuseraudio.net/p1/abc/seg-2.ts"
        );
        assert!((pl.total_duration - 14.75).abs() < 1e-6);
    }
}
