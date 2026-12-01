//! TOTP (RFC 6238, HMAC-SHA1, 6 цифр, шаг 30 с) — совместим с Google Authenticator, Яндекс Ключом, 1Password и др.
use hmac::{Hmac, Mac};
use sha1::Sha1;

const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn new_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; 20];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b32_encode(&b)
}

fn b32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &byte in data {
        buf = (buf << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            out.push(ALPHA[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(ALPHA[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn b32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| *c != b' ' && *c != b'=') {
        let v = ALPHA.iter().position(|a| *a == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

fn code_at(key: &[u8], counter: u64) -> u32 {
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let bin = ((h[off] as u32 & 0x7f) << 24) | ((h[off + 1] as u32) << 16) | ((h[off + 2] as u32) << 8) | h[off + 3] as u32;
    bin % 1_000_000
}

/// Проверка кода с допуском ±1 шаг (расхождение часов).
pub fn verify(secret_b32: &str, code: &str, now_secs: u64) -> bool {
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        return false;
    }
    let Some(key) = b32_decode(secret_b32) else { return false };
    let Ok(want) = code.parse::<u32>() else { return false };
    let step = now_secs / 30;
    (step.saturating_sub(1)..=step + 1).any(|c| code_at(&key, c) == want)
}

pub fn uri(secret: &str, account: &str, issuer: &str) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    format!("otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits=6&period=30", enc(issuer), enc(account), secret, enc(issuer))
}

pub fn qr_svg(data: &str) -> String {
    match qrcode::QrCode::new(data.as_bytes()) {
        Ok(c) => c.render::<qrcode::render::svg::Color>().min_dimensions(180, 180).quiet_zone(true).build(),
        Err(_) => String::new(),
    }
}

/// Одноразовые резервные коды: «xxxx-xxxx».
pub fn recovery_codes(n: usize) -> Vec<String> {
    use rand::RngCore;
    (0..n)
        .map(|_| {
            let mut b = [0u8; 4];
            rand::rngs::OsRng.fill_bytes(&mut b);
            let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
            format!("{}-{}", &h[..4], &h[4..])
        })
        .collect()
}

pub fn hash_code(code: &str) -> String {
    use sha2::{Digest, Sha256};
    let norm: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
    Sha256::digest(norm.as_bytes()).iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc6238_vectors() {
        // секрет из RFC 6238: "12345678901234567890", T=59 → 94287082 (8 цифр) → 6 цифр: 287082
        let secret = b32_encode(b"12345678901234567890");
        assert!(verify(&secret, "287082", 59));
        assert!(!verify(&secret, "000000", 59));
        assert!(verify(&secret, "081804", 1111111109)); // 07081804
    }
    #[test]
    fn b32_roundtrip() {
        let s = new_secret();
        assert_eq!(b32_encode(&b32_decode(&s).unwrap()), s);
    }
}
