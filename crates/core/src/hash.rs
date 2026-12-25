//! 哈希计算与校验；支持 SHA-1 / SHA-256 / SHA-512。

use crate::error::{CoreError, Result};
use sha1::{Digest as _, Sha1};
use sha2::{Sha256, Sha512};
use std::io::Read;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgorithm {
    Sha1,
    Sha256,
    Sha512,
}

impl HashAlgorithm {
    pub fn hex_len(self) -> usize {
        match self {
            HashAlgorithm::Sha1 => 40,
            HashAlgorithm::Sha256 => 64,
            HashAlgorithm::Sha512 => 128,
        }
    }
}

pub fn is_valid_hex_digest(algorithm: HashAlgorithm, s: &str) -> bool {
    s.len() == algorithm.hex_len() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 大小写不敏感地比较十六进制哈希；期望值必须长度/字符合法。
pub fn verify_digest(algorithm: HashAlgorithm, expected_hex: &str, actual_hex: &str) -> Result<()> {
    if !is_valid_hex_digest(algorithm, expected_hex) {
        return Err(CoreError::Http(format!(
            "期望 {} 哈希格式非法",
            algorithm.hex_len()
        )));
    }
    if !expected_hex.eq_ignore_ascii_case(actual_hex) {
        return Err(CoreError::HashMismatch {
            expected: expected_hex.to_ascii_lowercase(),
            actual: actual_hex.to_ascii_lowercase(),
        });
    }
    Ok(())
}

pub fn digest_bytes(algorithm: HashAlgorithm, data: &[u8]) -> String {
    match algorithm {
        HashAlgorithm::Sha1 => hex::encode(Sha1::digest(data)),
        HashAlgorithm::Sha256 => hex::encode(Sha256::digest(data)),
        HashAlgorithm::Sha512 => hex::encode(Sha512::digest(data)),
    }
}

/// 流式计算哈希，可配合限流 Reader 使用。
pub fn digest_reader(algorithm: HashAlgorithm, mut reader: impl Read) -> Result<String> {
    let mut buf = [0u8; 64 * 1024];
    match algorithm {
        HashAlgorithm::Sha1 => {
            let mut h = Sha1::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex::encode(h.finalize()))
        }
        HashAlgorithm::Sha256 => {
            let mut h = Sha256::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex::encode(h.finalize()))
        }
        HashAlgorithm::Sha512 => {
            let mut h = Sha512::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex::encode(h.finalize()))
        }
    }
}

pub fn digest_file(path: &std::path::Path, algorithm: HashAlgorithm) -> Result<String> {
    let f = std::fs::File::open(path)?;
    digest_reader(algorithm, f)
}

pub fn sha1_bytes(data: &[u8]) -> String {
    digest_bytes(HashAlgorithm::Sha1, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(
            sha1_bytes(b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            digest_bytes(HashAlgorithm::Sha256, b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest_bytes(HashAlgorithm::Sha512, b"abc").len(),
            128
        );
    }

    #[test]
    fn digest_validation() {
        assert!(is_valid_hex_digest(HashAlgorithm::Sha1, "A9993E364706816ABA3E25717850C26C9CD0D89D"));
        assert!(!is_valid_hex_digest(HashAlgorithm::Sha1, "a999"));
        assert!(verify_digest(HashAlgorithm::Sha1, "A9993E364706816ABA3E25717850C26C9CD0D89D", "a9993e364706816aba3e25717850c26c9cd0d89d").is_ok());
        assert!(matches!(
            verify_digest(HashAlgorithm::Sha1, "a9993e364706816aba3e25717850c26c9cd0d89d", "0000000000000000000000000000000000000000"),
            Err(CoreError::HashMismatch { .. })
        ));
        assert!(verify_digest(HashAlgorithm::Sha1, "zzzz", "zzzz").is_err());
    }

    #[test]
    fn reader_matches_bytes() {
        let data = vec![7u8; 200_000];
        assert_eq!(
            digest_reader(HashAlgorithm::Sha256, data.as_slice()).unwrap(),
            digest_bytes(HashAlgorithm::Sha256, &data)
        );
    }
}
