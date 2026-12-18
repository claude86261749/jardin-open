//! The sealed archive: a `.tar.gz` of one folder, encrypted as
//! `openssl enc -aes-256-ctr -pbkdf2 -pass pass:<key>` does it.
//!
//! The encrypted form is `Salted__`, an 8-byte salt, then AES-256-CTR (a 128-bit big-endian
//! counter) with the key and IV from PBKDF2-HMAC-SHA256 (10 000 rounds, 48 bytes) over the key
//! text. Decrypt one by hand with
//! `openssl enc -d -aes-256-ctr -pbkdf2 -pass pass:<key> -in x.tar.gz.enc | tar -xz`.
//!
//! The tar is written as Python's `tarfile` wrote it in PAX format: the folders first, then the
//! files, sorted, with ustar headers (and a PAX record for a name ustar can't hold).

use std::collections::BTreeMap;
use std::io::{Read, Write};

use aes::cipher::{KeyIvInit, StreamCipher};
use sha2::Sha256;

use super::BatchError;
use crate::util::py::normpath;

const MAGIC: &[u8] = b"Salted__";
const ROUNDS: u32 = 10_000;

type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;

fn cipher(key: &str, salt: &[u8]) -> Aes256Ctr {
    let mut derived = [0u8; 48];
    pbkdf2::pbkdf2_hmac::<Sha256>(key.as_bytes(), salt, ROUNDS, &mut derived);
    Aes256Ctr::new(derived[..32].into(), derived[32..].into())
}

/// Opens a sealed archive. A wrong key gives garbage, which the tar reading then refuses.
pub fn decrypt(data: &[u8], key: &str) -> Result<Vec<u8>, BatchError> {
    if !data.starts_with(MAGIC) || data.len() < 16 {
        return Err(BatchError(
            "This isn't an encrypted batch archive (it doesn't start with 'Salted__')".into(),
        ));
    }
    let mut out = data[16..].to_vec();
    cipher(key, &data[8..16]).apply_keystream(&mut out);
    Ok(out)
}

/// Seals `plain` with `key` and this salt.
pub fn encrypt_with_salt(plain: &[u8], key: &str, salt: [u8; 8]) -> Vec<u8> {
    let mut body = plain.to_vec();
    cipher(key, &salt).apply_keystream(&mut body);
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&body);
    out
}

/// Seals `plain` with `key` and a random salt.
pub fn encrypt(plain: &[u8], key: &str) -> Vec<u8> {
    encrypt_with_salt(plain, key, rand::random())
}

/// The folder's name and `{path inside it: bytes}` of every regular file.
pub type Folder = (String, BTreeMap<String, Vec<u8>>);

fn unpack_error() -> BatchError {
    BatchError("Couldn't unpack the archive. Is the key right?".into())
}

/// Reads a `.tar.gz` of exactly one folder. Paths that would leave it are refused.
pub fn read_tar(gz: &[u8]) -> Result<Folder, BatchError> {
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut plain)
        .map_err(|_| unpack_error())?;
    let mut archive = tar::Archive::new(plain.as_slice());
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut roots: std::collections::BTreeSet<String> = Default::default();
    let mut seen_any = false;
    for entry in archive.entries().map_err(|_| unpack_error())? {
        let mut entry = entry.map_err(|_| unpack_error())?;
        seen_any = true;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        let raw_bytes = entry.path_bytes().into_owned();
        let mut raw = String::from_utf8_lossy(&raw_bytes).into_owned();
        while let Some(rest) = raw.strip_prefix("./") {
            raw = rest.to_string();
        }
        let name = normpath(if raw.is_empty() { "." } else { &raw });
        if raw.starts_with('/') || name == ".." || name.starts_with("../") {
            return Err(BatchError(format!(
                "Unsafe path in archive: {}",
                String::from_utf8_lossy(&raw_bytes)
            )));
        }
        if name == "." {
            continue;
        }
        roots.insert(name.split('/').next().unwrap_or("").to_string());
        if kind.is_file() || kind.is_contiguous() {
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(|_| unpack_error())?;
            files.insert(name, data);
        }
    }
    if !seen_any && plain.iter().any(|&b| b != 0) {
        // Not a tar at all (a tar of nothing is all zeros).
        return Err(unpack_error());
    }
    if roots.len() != 1 {
        let list: Vec<String> = roots.iter().map(|r| format!("'{r}'")).collect();
        return Err(BatchError(format!(
            "The archive must hold exactly one folder, found: [{}]",
            list.join(", ")
        )));
    }
    let root = roots.into_iter().next().unwrap_or_default();
    let prefix = format!("{root}/");
    let files = files
        .into_iter()
        .filter_map(|(k, v)| k.strip_prefix(&prefix).map(|k| (k.to_string(), v)))
        .collect();
    Ok((root, files))
}

fn header(
    path: &str,
    kind: tar::EntryType,
    mode: u32,
    size: u64,
    mtime: u64,
) -> (tar::Header, Option<String>) {
    let mut h = tar::Header::new_ustar();
    h.set_entry_type(kind);
    h.set_mode(mode);
    h.set_size(size);
    h.set_mtime(mtime);
    h.set_uid(0);
    h.set_gid(0);
    // A name ustar can't hold goes in a PAX record (as Python's tarfile does); the header gets
    // what fits.
    let long = path.len() > 100 || !path.is_ascii() || h.set_path(path).is_err();
    if long {
        let short: String = path.chars().filter(char::is_ascii).take(99).collect();
        let _ = h.set_path(if short.is_empty() { "x" } else { &short });
    }
    h.set_cksum();
    (h, long.then(|| path.to_string()))
}

/// Packs a folder as `.tar.gz`: the folders first, then the files, by path.
pub fn write_tar(
    root: &str,
    files: &BTreeMap<String, Vec<u8>>,
    mtime: u64,
) -> Result<Vec<u8>, BatchError> {
    let io = |e: std::io::Error| BatchError(format!("Couldn't pack the archive: {e}"));
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    let mut dirs: std::collections::BTreeSet<String> = [root.to_string()].into();
    for path in files.keys() {
        let parts: Vec<&str> = path.split('/').collect();
        for i in 1..parts.len() {
            dirs.insert(format!("{root}/{}", parts[..i].join("/")));
        }
    }
    let mut add =
        |path: &str, kind: tar::EntryType, mode: u32, data: &[u8]| -> Result<(), BatchError> {
            let (h, long) = header(path, kind, mode, data.len() as u64, mtime);
            if let Some(long) = long {
                b.append_pax_extensions([("path", long.as_bytes())])
                    .map_err(io)?;
            }
            b.append(&h, data).map_err(io)
        };
    for d in &dirs {
        add(d, tar::EntryType::Directory, 0o755, &[])?;
    }
    for (path, data) in files {
        add(
            &format!("{root}/{path}"),
            tar::EntryType::Regular,
            0o644,
            data,
        )?;
    }
    let gz = b.into_inner().map_err(io)?;
    let mut gz = gz;
    gz.flush().map_err(io)?;
    gz.finish().map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_what_openssl_sealed() {
        // `openssl enc -aes-256-ctr -pbkdf2 -pass pass:abab -S 0102030405060708` of "hello batch\n",
        // with the "Salted__" header OpenSSL 3 leaves out when the salt is given (it writes it
        // with a random salt, as batches are sealed); `openssl enc -d` opens it.
        let sealed = hex::decode(KNOWN_VECTOR).unwrap();
        assert_eq!(decrypt(&sealed, "abab").unwrap(), b"hello batch\n");
        assert_eq!(
            encrypt_with_salt(b"hello batch\n", "abab", [1, 2, 3, 4, 5, 6, 7, 8]),
            sealed
        );
        assert_ne!(decrypt(&sealed, "wrong").unwrap(), b"hello batch\n");
        assert!(
            decrypt(b"not sealed at all", "k")
                .unwrap_err()
                .0
                .contains("Salted__")
        );
    }

    pub(crate) const KNOWN_VECTOR: &str =
        "53616c7465645f5f0102030405060708aa950c624507ea8cd15f90c8";

    #[test]
    fn tar_round_trip() {
        let mut files = BTreeMap::new();
        files.insert("batch.json".to_string(), b"{}".to_vec());
        files.insert("prompts/0001/prompt.md".to_string(), b"text".to_vec());
        let long = format!("prompts/{}/é.md", "x".repeat(120));
        files.insert(long.clone(), b"long".to_vec());
        let gz = write_tar("root", &files, 1_700_000_000).unwrap();
        let (root, back) = read_tar(&gz).unwrap();
        assert_eq!(root, "root");
        assert_eq!(back, files);
        assert!(read_tar(b"not gzip").is_err());
    }
}
