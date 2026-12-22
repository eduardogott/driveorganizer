//! File fingerprints: BLAKE3 (fast, used for duplicates) and SHA-256 (the
//! standard checksum, e.g. for a future S3 upload or verifying a copy).

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashes {
    pub blake3: String,
    pub sha256: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn hash_bytes(b: &[u8]) -> Hashes {
    Hashes {
        blake3: blake3::hash(b).to_hex().to_string(),
        sha256: hex(&Sha256::digest(b)),
    }
}

/// Both hashes in one pass over the file.
pub fn hash_file(path: &Path) -> std::io::Result<Hashes> {
    let mut f = std::fs::File::open(path)?;
    let mut b3 = blake3::Hasher::new();
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        b3.update(&buf[..n]);
        sha.update(&buf[..n]);
    }
    Ok(Hashes {
        blake3: b3.finalize().to_hex().to_string(),
        sha256: hex(&sha.finalize()),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_sha256() {
        assert_eq!(
            super::hash_bytes(b"abc").sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
