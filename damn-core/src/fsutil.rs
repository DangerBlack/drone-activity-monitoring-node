//! Primitive file robuste per FAT su SD (via VFS ESP-IDF) e per il laptop.
//!
//! FAT non ha rename atomico sopra un file esistente: `replace` scrive
//! `<file>.tmp`, fa fsync, rimuove l'originale e rinomina. Se si spegne a
//! meta', `read_recovering` sa recuperare dal `.tmp`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn tmp_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".tmp");
    PathBuf::from(p)
}

/// Appende `data` e forza su disco.
pub fn append_sync(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Sostituisce il contenuto di `path` nel modo piu' sicuro che FAT consente.
pub fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = tmp_path(path);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::rename(&tmp, path)
}

/// Legge `path`; se manca ma c'e' `<path>.tmp` (crash tra remove e rename
/// in [`replace`]) usa quello e lo ripristina. `Ok(None)` se non c'e' nulla.
pub fn read_recovering(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let tmp = tmp_path(path);
    match fs::read(path) {
        Ok(b) => {
            // Il .tmp rimasto e' di una scrittura interrotta prima del
            // remove: l'originale e' ancora valido.
            let _ = fs::remove_file(&tmp);
            Ok(Some(b))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::read(&tmp) {
            Ok(b) => {
                fs::rename(&tmp, path)?;
                Ok(Some(b))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// Stato piccolo "una riga di testo" (es. contatore di boot, offset).
pub fn read_u64(path: &Path) -> io::Result<Option<u64>> {
    Ok(read_recovering(path)?.and_then(|b| String::from_utf8_lossy(&b).trim().parse().ok()))
}

pub fn write_u64(path: &Path, v: u64) -> io::Result<()> {
    replace(path, format!("{v}\n").as_bytes())
}

/// FNV-1a 64 bit in esadecimale: nomi file brevi e validi su FAT per chiavi
/// arbitrarie (gli event_id contengono `@` e `:`).
pub fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_recover() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.txt");
        replace(&p, b"one").unwrap();
        replace(&p, b"two").unwrap();
        assert_eq!(read_recovering(&p).unwrap().unwrap(), b"two");

        // crash simulato tra remove e rename
        fs::write(tmp_path(&p), b"three").unwrap();
        fs::remove_file(&p).unwrap();
        assert_eq!(read_recovering(&p).unwrap().unwrap(), b"three");
        assert!(p.exists() && !tmp_path(&p).exists());

        assert!(read_recovering(&d.path().join("none")).unwrap().is_none());
    }

    #[test]
    fn u64_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("n");
        assert_eq!(read_u64(&p).unwrap(), None);
        write_u64(&p, 42).unwrap();
        assert_eq!(read_u64(&p).unwrap(), Some(42));
    }
}
