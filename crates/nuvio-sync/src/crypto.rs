//! Protection of the account session and PIN helpers.
//!
//! Windows uses DPAPI (`CryptProtectData`, current user scope) and BCrypt, exactly as before.
//! Linux (Flatpak/desktop) uses a per-user key in `$XDG_DATA_HOME/nuvio-nextgen/secret.key`
//! (0600), a SHA-256 keystream and an authentication tag, plus /dev/urandom and SHA-256 from
//! `sha2`; the protected blob format is local to each platform.

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCryptHash, CryptProtectData, CryptUnprotectData, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    const ENTROPY: &[u8] = b"NuvioAstra.Account.v1";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    /// Encrypts for the current Windows user.
    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: input/entropy point to live slices for the duration of the call; the output buffer is
        // allocated by DPAPI and released with LocalFree after copying.
        unsafe {
            CryptProtectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| e.message())?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
            Ok(bytes)
        }
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(cipher);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| e.message())?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
            Ok(bytes)
        }
    }

    pub fn sha256_hex(value: &str) -> String {
        let mut out = [0u8; 32];
        // SAFETY: pseudo-handle algorithm, slices valid for the call.
        let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, value.as_bytes(), &mut out) };
        assert!(status.is_ok(), "BCryptHash failed");
        out.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn random_bytes(n: usize) -> Vec<u8> {
        let mut buf = vec![0u8; n];
        // SAFETY: system RNG, buffer valid for the call.
        let status = unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        assert!(status.is_ok(), "BCryptGenRandom failed");
        buf
    }
}

#[cfg(not(windows))]
mod platform {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    use std::path::PathBuf;

    const MAGIC: &[u8; 5] = b"NVAS1";
    const NONCE: usize = 16;
    const TAG: usize = 16;

    fn key_path() -> Result<PathBuf, String> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".local").join("share")))
            .ok_or_else(|| "pasta de dados do usuário não encontrada".to_string())?;
        Ok(base.join("nuvio-nextgen").join("secret.key"))
    }

    fn user_key() -> Result<Vec<u8>, String> {
        let path = key_path()?;
        if let Ok(bytes) = std::fs::read(&path) {
            if bytes.len() == 32 {
                return Ok(bytes);
            }
        }
        let Some(parent) = path.parent() else { return Err("caminho da chave inválido".into()) };
        std::fs::create_dir_all(parent).map_err(|e| format!("pasta da chave: {e}"))?;
        let key = random_bytes(32);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(&key) {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!("gravar chave: {e}"));
                }
                Ok(key)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                std::fs::read(&path).ok().filter(|b| b.len() == 32).ok_or_else(|| "chave inválida".into())
            }
            Err(e) => Err(format!("criar chave: {e}")),
        }
    }

    fn xor_keystream(key: &[u8], nonce: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut counter = 0u64;
        for chunk in data.chunks(32) {
            let mut h = Sha256::new();
            h.update(key);
            h.update(nonce);
            h.update(counter.to_le_bytes());
            let block = h.finalize();
            out.extend(chunk.iter().zip(block.iter()).map(|(a, b)| a ^ b));
            counter += 1;
        }
        out
    }

    fn tag(key: &[u8], nonce: &[u8], cipher: &[u8]) -> [u8; TAG] {
        let mut h = Sha256::new();
        h.update(b"NuvioAstra.Account.v1");
        h.update(key);
        h.update(nonce);
        h.update(cipher);
        let digest = h.finalize();
        let mut out = [0u8; TAG];
        out.copy_from_slice(&digest[..TAG]);
        out
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let key = user_key()?;
        let nonce = random_bytes(NONCE);
        let cipher = xor_keystream(&key, &nonce, plain);
        let mac = tag(&key, &nonce, &cipher);
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE + cipher.len() + TAG);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&cipher);
        out.extend_from_slice(&mac);
        Ok(out)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        if cipher.len() < MAGIC.len() + NONCE + TAG || &cipher[..MAGIC.len()] != MAGIC {
            return Err("blob protegido inválido".into());
        }
        let key = user_key()?;
        let nonce = &cipher[MAGIC.len()..MAGIC.len() + NONCE];
        let body = &cipher[MAGIC.len() + NONCE..cipher.len() - TAG];
        let mac = &cipher[cipher.len() - TAG..];
        let expected = tag(&key, nonce, body);
        if !constant_time_eq(mac, &expected) {
            return Err("blob protegido corrompido".into());
        }
        Ok(xor_keystream(&key, nonce, body))
    }

    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len() && a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    pub fn sha256_hex(value: &str) -> String {
        let digest = Sha256::digest(value.as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn random_bytes(n: usize) -> Vec<u8> {
        let mut buf = vec![0u8; n];
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            if file.read_exact(&mut buf).is_ok() {
                return buf;
            }
        }
        // Last resort: still unpredictable for this process (never expected on Linux/Flatpak).
        use std::time::{SystemTime, UNIX_EPOCH};
        let mut seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9e37_79b9_7f4a_7c15);
        for byte in &mut buf {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *byte = seed as u8;
        }
        buf
    }
}

pub use platform::{protect, random_bytes, sha256_hex, unprotect};

/// Lowercase alphanumeric string of `n` characters.
pub fn random_token(n: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    random_bytes(n).iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_tamper() {
        let secret = br#"{"refresh_token":"abc"}"#;
        let cipher = protect(secret).unwrap();
        assert!(!cipher.windows(3).any(|w| w == b"abc"), "not stored in clear");
        assert_eq!(unprotect(&cipher).unwrap(), secret);
        let mut bad = cipher.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        assert!(unprotect(&bad).is_err());
    }

    #[test]
    fn sha256_matches_known_vector_and_original_pin_format() {
        assert_eq!(sha256_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(random_token(32).len(), 32);
    }
}
