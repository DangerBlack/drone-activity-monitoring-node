//! Health of the evidence storage (the SD card, or the internal-flash
//! fallback).
//!
//! Every write to the card reports its outcome here. After
//! [`FAIL_THRESHOLD`] consecutive failures the storage is declared
//! *failing*: the service window then alerts the user on Telegram (directly,
//! not through the on-card outbox), pings the healthcheck `/fail` endpoint,
//! and drone notifications that could not be queued on the card are sent
//! from a small in-memory queue. When writes succeed again a `STORAGE` row
//! records the outage window in the evidence log and the user is told.
//!
//! Real writes are the check: every drone passage and the `CLOCK` row of
//! each NTP sync (every 3 h by default). A [`probe`] (write + read back) is
//! made only after [`PROBE_INTERVAL_MS`] without any successful write, so it
//! adds almost no wear to the card. If the card stays failing for
//! [`RESTART_AFTER_MS`] the firmware restarts, which re-initialises the card
//! (often a loose jumper wire) or falls back to internal flash.

use std::fs;
use std::io;
use std::path::Path;

use crate::clock::human_duration;

/// Consecutive write failures before the storage is declared failing.
pub const FAIL_THRESHOLD: u32 = 3;
/// A probe is made only after this long without a successful write.
pub const PROBE_INTERVAL_MS: u64 = 7 * 24 * 3_600_000;
/// Failing this long -> the firmware restarts to re-initialise the card.
pub const RESTART_AFTER_MS: u64 = 10 * 60_000;

/// A message the service window must deliver to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alert {
    /// Set at boot by the firmware (e.g. running on the internal fallback).
    Boot(String),
    /// The card stopped accepting writes.
    Failing(String),
    /// The card works again after a reported outage.
    Recovered(String),
}

impl Alert {
    pub fn text(&self) -> &str {
        match self {
            Alert::Boot(t) | Alert::Failing(t) | Alert::Recovered(t) => t,
        }
    }
}

#[derive(Debug, Default)]
pub struct StorageHealth {
    consecutive: u32,
    /// Uptime (ms) of the first failure of the current outage.
    first_error_ms: Option<u64>,
    /// Uptime (ms) at which the storage was declared failing.
    failing_since: Option<u64>,
    last_error: Option<String>,
    /// Writes lost during the current outage.
    lost_writes: u64,
    /// The current outage has been reported to the user.
    alerted: bool,
    boot_alert: Option<String>,
    recovered: Option<String>,
    /// Uptime (ms) of the last successful write or probe attempt.
    last_write: Option<u64>,
    /// Running on the internal fallback (no SD): degraded for the whole boot.
    degraded: bool,
    /// Total failed writes since boot (diagnostics).
    pub total_errors: u64,
}

impl StorageHealth {
    pub fn new() -> Self {
        Self::default()
    }

    /// A write succeeded. Returns the note for a `STORAGE` log row when this
    /// ends an outage.
    pub fn ok(&mut self, now_ms: u64) -> Option<String> {
        self.consecutive = 0;
        self.last_write = Some(now_ms);
        let start = self.first_error_ms.take()?;
        let was_failing = self.failing_since.take().is_some();
        let lost = std::mem::take(&mut self.lost_writes);
        let err = self.last_error.take().unwrap_or_default();
        let dur = human_duration(now_ms.saturating_sub(start) / 1000);
        if self.alerted {
            self.alerted = false;
            self.recovered = Some(format!(
                "✅ Scheda SD di nuovo scrivibile dopo {dur}.\nScritture perse durante il guasto: {lost} \
                 (righe di log o notifiche non salvate)."
            ));
        }
        was_failing.then(|| {
            format!("storage recovered: failing from uptime_ms={start} to {now_ms} ({dur}), lost_writes={lost}, last_error={err}")
        })
    }

    /// A write failed. Returns `true` when this failure makes the storage
    /// *failing* (the caller logs it loudly).
    pub fn error(&mut self, now_ms: u64, what: &str, e: &io::Error) -> bool {
        self.total_errors += 1;
        self.consecutive += 1;
        self.lost_writes += 1;
        self.first_error_ms.get_or_insert(now_ms);
        self.last_error = Some(format!("{what}: {e}"));
        if self.failing_since.is_none() && self.consecutive >= FAIL_THRESHOLD {
            self.failing_since = Some(now_ms);
            return true;
        }
        false
    }

    pub fn is_failing(&self) -> bool {
        self.failing_since.is_some()
    }

    /// Failing for at least [`RESTART_AFTER_MS`].
    pub fn restart_due(&self, now_ms: u64) -> bool {
        matches!(self.failing_since, Some(s) if now_ms.saturating_sub(s) >= RESTART_AFTER_MS)
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Set by the firmware right after boot.
    pub fn set_boot_alert(&mut self, text: impl Into<String>) {
        self.boot_alert = Some(text.into());
    }

    /// Booted without the SD card (evidence on the internal fallback): the
    /// healthcheck reports failure for the whole boot.
    pub fn set_degraded(&mut self, text: impl Into<String>) {
        self.degraded = true;
        self.set_boot_alert(text);
    }

    /// Something the user must fix: failing writes or no SD card.
    pub fn is_degraded(&self) -> bool {
        self.degraded || self.is_failing()
    }

    /// Alerts not yet delivered, in sending order.
    pub fn pending_alerts(&self) -> Vec<Alert> {
        let mut out = Vec::new();
        if let Some(t) = &self.boot_alert {
            out.push(Alert::Boot(t.clone()));
        }
        if self.is_failing() && !self.alerted {
            let err = self.last_error.as_deref().unwrap_or("?");
            out.push(Alert::Failing(format!(
                "⚠️ Scheda SD in errore: le prove NON vengono salvate.\nUltimo errore: {err}\n\
                 Le notifiche dei droni arrivano lo stesso (da memoria, finché c'è spazio). \
                 Controlla la scheda e i cavetti; se il guasto continua il dispositivo si riavvia \
                 da solo tra {} min.",
                RESTART_AFTER_MS / 60_000
            )));
        }
        if let Some(t) = &self.recovered {
            out.push(Alert::Recovered(t.clone()));
        }
        out
    }

    pub fn alert_delivered(&mut self, a: &Alert) {
        match a {
            Alert::Boot(_) => self.boot_alert = None,
            Alert::Failing(_) => self.alerted = true,
            Alert::Recovered(_) => self.recovered = None,
        }
    }

    /// Is a probe due (no successful write for [`PROBE_INTERVAL_MS`])?
    /// Also records the attempt, so a failing probe is retried a week later
    /// at most (real writes keep counting failures meanwhile).
    pub fn probe_due(&mut self, now_ms: u64) -> bool {
        let last = *self.last_write.get_or_insert(now_ms);
        if now_ms.saturating_sub(last) < PROBE_INTERVAL_MS {
            return false;
        }
        self.last_write = Some(now_ms);
        true
    }
}

/// Writes `token` to `<dir>/probe.txt` with fsync and reads it back.
pub fn probe(dir: &Path, token: u64) -> io::Result<()> {
    let path = dir.join("probe.txt");
    let want = format!("{token}\n");
    crate::fsutil::replace(&path, want.as_bytes())?;
    let got = fs::read(&path)?;
    if got == want.as_bytes() {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidData, "probe read-back mismatch"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err() -> io::Error {
        io::Error::other("I/O error")
    }

    #[test]
    fn failing_after_threshold_and_recovery() {
        let mut h = StorageHealth::new();
        assert!(!h.error(1_000, "log", &err()));
        assert_eq!(h.ok(2_000), None, "a single glitch is not an outage");
        assert!(h.pending_alerts().is_empty());

        assert!(!h.error(10_000, "log", &err()));
        assert!(!h.error(11_000, "log", &err()));
        assert!(h.error(12_000, "outbox", &err()));
        assert!(h.is_failing());
        let alerts = h.pending_alerts();
        assert!(matches!(&alerts[..], [Alert::Failing(t)] if t.contains("outbox: I/O error")));
        h.alert_delivered(&alerts[0]);
        assert!(h.pending_alerts().is_empty(), "alerted once per outage");
        assert!(!h.restart_due(12_000 + RESTART_AFTER_MS - 1));
        assert!(h.restart_due(12_000 + RESTART_AFTER_MS));

        let note = h.ok(70_000).unwrap();
        assert!(note.contains("uptime_ms=10000 to 70000") && note.contains("lost_writes=3"), "{note}");
        assert!(!h.is_failing());
        let alerts = h.pending_alerts();
        assert!(matches!(&alerts[..], [Alert::Recovered(t)] if t.contains("1m 00s") && t.contains(": 3")));
        h.alert_delivered(&alerts[0]);
        assert!(h.pending_alerts().is_empty());
    }

    #[test]
    fn unreported_outage_needs_no_recovery_message() {
        let mut h = StorageHealth::new();
        for t in 0..3 {
            h.error(t, "log", &err());
        }
        assert!(h.ok(5).is_some(), "still logged");
        assert!(h.pending_alerts().is_empty());
    }

    #[test]
    fn probe_detects_missing_dir() {
        let d = tempfile::tempdir().unwrap();
        probe(d.path(), 7).unwrap();
        assert!(probe(&d.path().join("gone"), 8).is_err());
        let mut h = StorageHealth::new();
        assert!(!h.probe_due(0), "never right after boot");
        assert!(!h.probe_due(PROBE_INTERVAL_MS - 1));
        assert!(h.probe_due(PROBE_INTERVAL_MS));
        // Real writes postpone the probe.
        h.ok(PROBE_INTERVAL_MS + 1_000);
        assert!(!h.probe_due(2 * PROBE_INTERVAL_MS));
        assert!(h.probe_due(2 * PROBE_INTERVAL_MS + 1_000));
    }
}
