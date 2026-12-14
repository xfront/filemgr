//! 文件内容摘要：右键菜单按需计算 MD5 / SHA-256。
//!
//! 按 1 MiB 分块流式读取，大文件不会整份载入内存。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use md5::Digest as Md5Digest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashKind {
    Md5,
    Sha256,
}

impl HashKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha256 => "SHA-256",
        }
    }
}

/// 计算单个文件的摘要，返回小写十六进制字符串。
pub fn hash_file(path: &Path, kind: HashKind) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut hex = String::new();
    match kind {
        HashKind::Md5 => {
            let mut digest = md5::Md5::new();
            loop {
                let n = file.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                md5::Digest::update(&mut digest, &buf[..n]);
            }
            for b in md5::Digest::finalize(digest) {
                hex.push_str(&format!("{b:02x}"));
            }
        }
        HashKind::Sha256 => {
            let mut digest = sha2::Sha256::new();
            loop {
                let n = file.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                sha2::Digest::update(&mut digest, &buf[..n]);
            }
            for b in sha2::Digest::finalize(digest) {
                hex.push_str(&format!("{b:02x}"));
            }
        }
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_known_vectors() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-hash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("abc.txt");
        std::fs::write(&file, b"abc").unwrap();

        assert_eq!(
            hash_file(&file, HashKind::Md5).unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hash_file(&file, HashKind::Sha256).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(HashKind::Md5.label(), "MD5");
        assert_eq!(HashKind::Sha256.label(), "SHA-256");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
