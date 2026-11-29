//! Tempo: orologio monotono (uptime) + offset UTC opzionale da NTP.
//!
//! Prima del primo NTP ogni evento e' `UNSYNCED` e porta solo
//! `boot_id + uptime`; dopo e' `SYNCED`. Ogni riga di log porta sempre anche
//! `boot` e `uptime_ms`, cosi' a posteriori le righe UNSYNCED si possono
//! riportare al tempo reale usando la riga `CLOCK` del primo sync.

/// Un istante come lo vede il device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp {
    /// Millisecondi dal boot.
    pub mono_ms: u64,
    /// Millisecondi Unix UTC, se l'orologio e' sincronizzato.
    pub unix_ms: Option<u64>,
    /// Contatore di boot persistito su SD.
    pub boot_id: u32,
}

impl Timestamp {
    pub fn synced(&self) -> bool {
        self.unix_ms.is_some()
    }

    pub fn sync_flag(&self) -> &'static str {
        if self.synced() {
            "SYNCED"
        } else {
            "UNSYNCED"
        }
    }

    /// `2026-11-29T19:33:12.345Z` se sincronizzato, altrimenti
    /// `boot7+123.456s`.
    pub fn display(&self) -> String {
        match self.unix_ms {
            Some(ms) => iso8601_ms(ms),
            None => format!("boot{}+{}.{:03}s", self.boot_id, self.mono_ms / 1000, self.mono_ms % 1000),
        }
    }

    /// Forma compatta per gli event_id: `20261129T193312Z` oppure
    /// `b7u123s`.
    pub fn compact(&self) -> String {
        match self.unix_ms {
            Some(ms) => {
                let (y, mo, d, h, mi, s) = civil(ms / 1000);
                format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
            }
            None => format!("b{}u{}s", self.boot_id, self.mono_ms / 1000),
        }
    }

    /// `HH:MM` UTC (per i messaggi brevi) oppure la forma non sincronizzata.
    pub fn hhmm(&self) -> String {
        match self.unix_ms {
            Some(ms) => {
                let (_, _, _, h, mi, _) = civil(ms / 1000);
                format!("{h:02}:{mi:02} UTC")
            }
            None => self.display(),
        }
    }

    /// `YYYYMMDD` per il nome del file di log giornaliero.
    pub fn yyyymmdd(&self) -> Option<String> {
        self.unix_ms.map(|ms| {
            let (y, mo, d, ..) = civil(ms / 1000);
            format!("{y:04}{mo:02}{d:02}")
        })
    }
}

/// Orologio del device. Non legge nessun clock da solo: il chiamante passa
/// sempre l'uptime (testabile, deterministico).
#[derive(Debug, Clone)]
pub struct Clock {
    boot_id: u32,
    /// unix_ms - mono_ms all'ultimo sync.
    offset_ms: Option<i64>,
    last_sync_mono: Option<u64>,
}

/// Esito di un sync NTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncReport {
    /// Primo sync di questo boot.
    pub first: bool,
    /// Quanto l'orologio era avanti (+) o indietro (-) rispetto a NTP.
    /// `None` al primo sync.
    pub drift_ms: Option<i64>,
    /// Secondi dall'ultimo sync.
    pub since_last_s: Option<u64>,
}

impl Clock {
    pub fn new(boot_id: u32) -> Self {
        Clock { boot_id, offset_ms: None, last_sync_mono: None }
    }

    pub fn boot_id(&self) -> u32 {
        self.boot_id
    }

    pub fn is_synced(&self) -> bool {
        self.offset_ms.is_some()
    }

    pub fn now(&self, mono_ms: u64) -> Timestamp {
        Timestamp {
            mono_ms,
            unix_ms: self.offset_ms.map(|o| (mono_ms as i64 + o).max(0) as u64),
            boot_id: self.boot_id,
        }
    }

    /// Unix secondi, se sincronizzato.
    pub fn unix_s(&self, mono_ms: u64) -> Option<u64> {
        self.now(mono_ms).unix_ms.map(|ms| ms / 1000)
    }

    /// Registra un sync NTP: all'istante `mono_ms` l'ora vera era `unix_ms`.
    pub fn sync(&mut self, mono_ms: u64, unix_ms: u64) -> SyncReport {
        let new_offset = unix_ms as i64 - mono_ms as i64;
        let report = SyncReport {
            first: self.offset_ms.is_none(),
            drift_ms: self.offset_ms.map(|old| old - new_offset),
            since_last_s: self.last_sync_mono.map(|t| mono_ms.saturating_sub(t) / 1000),
        };
        self.offset_ms = Some(new_offset);
        self.last_sync_mono = Some(mono_ms);
        report
    }
}

/// Unix secondi -> (anno, mese, giorno, ora, minuti, secondi) UTC.
/// Algoritmo "days from civil" di Howard Hinnant (dominio pubblico).
pub fn civil(unix_s: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (unix_s / 86_400) as i64;
    let rem = unix_s % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32)
}

pub fn iso8601_ms(unix_ms: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(unix_ms / 1000);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{:03}Z", unix_ms % 1000)
}

/// Durata leggibile: `45s`, `3m 05s`, `1h 02m`.
pub fn human_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_known_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        // 2024-02-29T12:34:56Z (bisestile)
        assert_eq!(civil(1_709_210_096), (2024, 2, 29, 12, 34, 56));
        // 2026-11-29T00:00:00Z
        assert_eq!(civil(1_795_910_400), (2026, 11, 29, 0, 0, 0));
        assert_eq!(iso8601_ms(1_709_210_096_007), "2024-02-29T12:34:56.007Z");
    }

    #[test]
    fn unsynced_then_synced_with_drift() {
        let mut c = Clock::new(7);
        let t = c.now(123_456);
        assert!(!t.synced());
        assert_eq!(t.display(), "boot7+123.456s");
        assert_eq!(t.compact(), "b7u123s");
        assert_eq!(t.yyyymmdd(), None);

        let r = c.sync(10_000, 1_795_910_400_000);
        assert!(r.first && r.drift_ms.is_none());
        let t = c.now(11_000);
        assert_eq!(t.display(), "2026-11-29T00:00:01.000Z");
        assert_eq!(t.yyyymmdd().as_deref(), Some("20261129"));
        assert_eq!(t.compact(), "20261129T000001Z");

        // Un'ora dopo il nostro orologio e' 250 ms avanti rispetto a NTP.
        let r = c.sync(3_610_000, 1_795_910_400_000 + 3_600_000 - 250);
        assert_eq!(r.drift_ms, Some(250));
        assert_eq!(r.since_last_s, Some(3600));
    }

    #[test]
    fn durations() {
        assert_eq!(human_duration(45), "45s");
        assert_eq!(human_duration(185), "3m 05s");
        assert_eq!(human_duration(3720), "1h 02m");
    }
}
