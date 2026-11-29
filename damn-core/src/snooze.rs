//! Tabella snooze persistente (`/state/snooze.txt`, CLAUDE.md §9).
//!
//! Una riga per drone: `<serial>\tunix\t<expiry_s>` (orologio sincronizzato)
//! oppure `<serial>\tboot\t<boot_id>\t<expiry_uptime_ms>` (snooze ricevuto
//! senza NTP: vale solo per quel boot).
//!
//! Lo snooze silenzia solo le notifiche: il log su SD non e' mai soggetto
//! a snooze. Nel dubbio (scadenza non valutabile perche' l'orologio non e'
//! sincronizzato) si notifica: meglio un messaggio in piu' che uno in meno.

use std::io;
use std::path::{Path, PathBuf};

use crate::clock::Timestamp;
use crate::fsutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expiry {
    Unix(u64),
    Boot { boot_id: u32, mono_ms: u64 },
}

pub struct SnoozeTable {
    path: PathBuf,
    entries: Vec<(String, Expiry)>,
}

/// Prefisso del `callback_data` del bottone.
pub const CALLBACK_PREFIX: &str = "snooze:";

impl SnoozeTable {
    pub fn load(path: &Path) -> io::Result<Self> {
        let mut entries = Vec::new();
        if let Some(b) = fsutil::read_recovering(path)? {
            for line in String::from_utf8_lossy(&b).lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                let e = match parts.as_slice() {
                    [s, "unix", t] => t.parse().ok().map(|t| (s.to_string(), Expiry::Unix(t))),
                    [s, "boot", b, t] => match (b.parse(), t.parse()) {
                        (Ok(b), Ok(t)) => Some((s.to_string(), Expiry::Boot { boot_id: b, mono_ms: t })),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(e) = e {
                    entries.push(e);
                }
            }
        }
        Ok(SnoozeTable { path: path.to_path_buf(), entries })
    }

    fn persist(&self) -> io::Result<()> {
        let mut out = String::new();
        for (s, e) in &self.entries {
            match e {
                Expiry::Unix(t) => out.push_str(&format!("{s}\tunix\t{t}\n")),
                Expiry::Boot { boot_id, mono_ms } => out.push_str(&format!("{s}\tboot\t{boot_id}\t{mono_ms}\n")),
            }
        }
        fsutil::replace(&self.path, out.as_bytes())
    }

    fn active(e: &Expiry, now: &Timestamp) -> Option<bool> {
        match *e {
            Expiry::Unix(t) => now.unix_ms.map(|ms| ms / 1000 < t),
            Expiry::Boot { boot_id, mono_ms } => {
                if boot_id == now.boot_id {
                    Some(now.mono_ms < mono_ms)
                } else {
                    Some(false) // altro boot: non valutabile, scaduto
                }
            }
        }
    }

    pub fn is_snoozed(&self, serial: &str, now: &Timestamp) -> bool {
        self.entries.iter().any(|(s, e)| s == serial && Self::active(e, now) == Some(true))
    }

    /// Silenzia `serial` per `duration_s` da `now`. Ritorna la scadenza
    /// leggibile ("until 14:30" / "for 3h 00m").
    pub fn snooze(&mut self, serial: &str, now: &Timestamp, duration_s: u64) -> io::Result<String> {
        let (exp, shown) = match now.unix_ms {
            Some(ms) => {
                let t = ms / 1000 + duration_s;
                (
                    Expiry::Unix(t),
                    format!("until {}", Timestamp { mono_ms: 0, unix_ms: Some(t * 1000), boot_id: now.boot_id }.hhmm()),
                )
            }
            None => (
                Expiry::Boot { boot_id: now.boot_id, mono_ms: now.mono_ms + duration_s * 1000 },
                format!("for {}", crate::clock::human_duration(duration_s)),
            ),
        };
        self.entries.retain(|(s, _)| s != serial);
        self.entries.push((serial.to_string(), exp));
        self.persist()?;
        Ok(shown)
    }

    /// Toglie le entry scadute (o non piu' valutabili). Persiste se cambia.
    pub fn purge(&mut self, now: &Timestamp) -> io::Result<()> {
        let before = self.entries.len();
        // Le entry Unix non valutabili (orologio non sincronizzato) restano.
        self.entries.retain(|(_, e)| Self::active(e, now) != Some(false));
        if self.entries.len() != before {
            self.persist()?;
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(mono: u64, unix_s: Option<u64>, boot: u32) -> Timestamp {
        Timestamp { mono_ms: mono, unix_ms: unix_s.map(|s| s * 1000), boot_id: boot }
    }

    #[test]
    fn synced_snooze_persists_across_reboot_and_expires() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("snooze.txt");
        let base = 1_795_910_400;
        let mut tb = SnoozeTable::load(&p).unwrap();
        assert_eq!(tb.snooze("SN1", &t(0, Some(base), 1), 10_800).unwrap(), "until 03:00 UTC");
        assert!(tb.is_snoozed("SN1", &t(0, Some(base + 100), 1)));
        assert!(!tb.is_snoozed("SN2", &t(0, Some(base + 100), 1)));

        let mut tb = SnoozeTable::load(&p).unwrap(); // riavvio
        assert!(tb.is_snoozed("SN1", &t(5, Some(base + 10_799), 2)));
        // non sincronizzato dopo il riavvio: si notifica, ma l'entry resta
        assert!(!tb.is_snoozed("SN1", &t(5, None, 2)));
        tb.purge(&t(5, None, 2)).unwrap();
        assert_eq!(tb.len(), 1);
        assert!(!tb.is_snoozed("SN1", &t(5, Some(base + 10_800), 2)));
        tb.purge(&t(5, Some(base + 10_800), 2)).unwrap();
        assert!(SnoozeTable::load(&p).unwrap().is_empty());
    }

    #[test]
    fn unsynced_snooze_is_per_boot() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("snooze.txt");
        let mut tb = SnoozeTable::load(&p).unwrap();
        tb.snooze("SN1", &t(1_000, None, 4), 60).unwrap();
        assert!(tb.is_snoozed("SN1", &t(60_999, None, 4)));
        assert!(!tb.is_snoozed("SN1", &t(61_000, None, 4)));
        let tb = SnoozeTable::load(&p).unwrap();
        assert!(!tb.is_snoozed("SN1", &t(2_000, None, 5)));
    }
}
