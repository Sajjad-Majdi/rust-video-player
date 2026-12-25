//! Update signatures: ECDSA P-256 with SHA-256, checked with Windows CNG. The signed text is
//! "wintools-update-v1\n<name>\n<version>\n<size>\n<sha256 hex, lower case>", `sig` is base64 of r||s.
use std::ffi::c_void;
use windows::Win32::Security::Cryptography::*;
use windows::core::PCWSTR;

/// Our public key, x then y.
const PUBLIC_KEY: &str = "a8a7da010fb5fe0e1bdbdd7fbbe97fdb90416c33805a7afd04abc1dbfc9cdaad38d6c4334150a1155e78bde05847f72d714de0d10ae6b6a4a6c2c2d523b44634";

/// True when `sig` is our signature over exactly these values.
pub fn verify(name: &str, version: &str, size: u64, sha256: &str, sig: &str) -> bool {
    let Some(sig) = base64(sig).filter(|s| s.len() == 64) else { return false };
    let text = format!("wintools-update-v1\n{name}\n{version}\n{size}\n{}", sha256.to_ascii_lowercase());
    // BCRYPT_ECCKEY_BLOB: magic (ECDSA P-256 public, "ECS1"), length of x, then x and y
    let mut blob = 0x3153_4345u32.to_le_bytes().to_vec();
    blob.extend_from_slice(&32u32.to_le_bytes());
    blob.extend((0..PUBLIC_KEY.len()).step_by(2).filter_map(|i| u8::from_str_radix(&PUBLIC_KEY[i..i + 2], 16).ok()));
    let mut hash = [0u8; 32];
    unsafe {
        let mut sha = BCRYPT_ALG_HANDLE::default();
        if !BCryptOpenAlgorithmProvider(&mut sha, BCRYPT_SHA256_ALGORITHM, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).is_ok() {
            return false;
        }
        let hashed = BCryptHash(sha, None, text.as_bytes(), &mut hash).is_ok();
        let _ = BCryptCloseAlgorithmProvider(sha, 0);
        let mut ec = BCRYPT_ALG_HANDLE::default();
        if !hashed || !BCryptOpenAlgorithmProvider(&mut ec, BCRYPT_ECDSA_P256_ALGORITHM, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).is_ok() {
            return false;
        }
        let mut key = BCRYPT_KEY_HANDLE::default();
        let mut good = false;
        if BCryptImportKeyPair(ec, None, BCRYPT_ECCPUBLIC_BLOB, &mut key, &blob, 0).is_ok() {
            good = BCryptVerifySignature(key, None::<*const c_void>, &hash, &sig, BCRYPT_FLAGS(0)).is_ok();
            let _ = BCryptDestroyKey(key);
        }
        let _ = BCryptCloseAlgorithmProvider(ec, 0);
        good
    }
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entries signed with our key (name, version, size, sha256, sig).
    const SIGNED: [(&str, &str, u64, &str, &str); 3] = [
        ("es", "0.2.4", 3305040, "3881f9d70444b4f283cb7ca3852c1a05ca6737926659ee7d2642310e32e265f7",
            "QdHY6zClMlhvFKSeYDMLpBTEOFbAx1i4jUiKhcE89Jfkwhv8H6C/MYNIuyFFfOJgQxXxPz6KcQVvlbLkZDaEuw=="),
        ("vp.small", "1.3.2+2026121705", 903342, "e650202f08442248110eaa0c9e221f7fa4d11b5dce2a2664e232fcb3b8e6efbe",
            "uiyOulGE+XtBJxVPjgGeS9QBeOsFp+5+t/iHihMkqiKup3cGWC7r1OXUkJxTFyJkzZUO/I2B8GDCvTWcG3e4Sg=="),
        ("vp.full", "1.3.2+2026121705", 903342, "e650202f08442248110eaa0c9e221f7fa4d11b5dce2a2664e232fcb3b8e6efbe",
            "Q1pZ7KM2saGTg418H8/HVxBtzqXAsDwOBl04+18qgfAKCLdzZPDgM7f1tBmK3tO4bV/nXIiCxns28ebRII9H6A=="),
    ];

    #[test]
    fn signed_entries_pass_and_changed_ones_fail() {
        for (name, ver, size, sha, sig) in SIGNED {
            assert!(verify(name, ver, size, sha, sig), "{name}");
            assert!(!verify(name, ver, size + 1, sha, sig));
            assert!(!verify(name, &ver.replacen('1', "9", 1).replacen('0', "9", 1), size, sha, sig));
            // the last digit: the build where there is one
            let other = format!("{}{}", &ver[..ver.len() - 1], if ver.ends_with('9') { '8' } else { '9' });
            assert!(!verify(name, &other, size, sha, sig));
            assert!(!verify(name, ver, size, &format!("0{}", &sha[1..]), sig));
            assert!(!verify("other", ver, size, sha, sig));
            assert!(!verify(name, ver, size, sha, ""));
        }
    }
}
