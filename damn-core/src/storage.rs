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
//! There are no extra test writes (they would only wear the card): real
//! writes are the check, i.e. every drone passage and the `CLOCK` row of
//! each NTP sync (every 3 h by default). Without network there is no NTP
//! row, but then no alert could be delivered anyway. If the card stays failing for
//! [`RESTART_AFTER_MS`] the firmware restarts, which re-initialises the card
//! (often a loose jumper wire) or falls back to internal flash.

use std::io;

use crate::clock::human_duration;
use crate::outbox::Channel;

/// Range test reports kept until delivered.
const MAX_RANGE: usize = 16;

/// Consecutive write failures before the storage is declared failing.
pub const FAIL_THRESHOLD: u32 = 3;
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
    /// First boot with a new configuration: "online, all good".
    Online(String),
    /// Range test report (one per spot of the range tester).
    Range(String),
}

impl Alert {
    pub fn text(&self) -> &str {
        match self {
            Alert::Boot(t) | Alert::Failing(t) | Alert::Recovered(t) | Alert::Online(t) | Alert::Range(t) => t,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Alert::Boot(_) => "boot",
            Alert::Failing(_) => "failing",
            Alert::Recovered(_) => "recovered",
            Alert::Online(_) => "online",
            Alert::Range(_) => "range",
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
    /// Channels ([`Channel::bit`]) the current outage was reported on.
    alerted: u8,
    /// Alert text + channels it was delivered on.
    boot_alert: Option<(String, u8)>,
    recovered: Option<(String, u8)>,
    /// "Online" notice for a new configuration + channels it was delivered on.
    online: Option<(String, u8)>,
    /// Range test reports + channels each was delivered on.
    range: Vec<(String, u8)>,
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
        let start = self.first_error_ms.take()?;
        let was_failing = self.failing_since.take().is_some();
        let lost = std::mem::take(&mut self.lost_writes);
        let err = self.last_error.take().unwrap_or_default();
        let dur = human_duration(now_ms.saturating_sub(start) / 1000);
        if self.alerted != 0 {
            self.alerted = 0;
            self.recovered = Some((
                format!(
                    "✅ SD card writable again after {dur}.\nWrites lost during the outage: {lost} \
                     (log rows or notifications not saved)."
                ),
                0,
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
        self.boot_alert = Some((text.into(), 0));
    }

    /// Announce a new configuration ("online, all good") on every channel.
    pub fn set_online(&mut self, text: impl Into<String>) {
        self.online = Some((text.into(), 0));
    }

    /// The online notice was delivered on all of `channels` (`false` when
    /// there is none).
    pub fn online_delivered(&self, channels: &[Channel]) -> bool {
        matches!(&self.online, Some((_, m)) if channels.iter().all(|c| m & c.bit() != 0))
    }

    /// Queues a range test report for every channel (oldest dropped past 16).
    pub fn push_range(&mut self, text: impl Into<String>) {
        if self.range.len() >= MAX_RANGE {
            self.range.remove(0);
        }
        self.range.push((text.into(), 0));
    }

    /// Forgets the range reports already delivered on all of `channels`.
    pub fn prune_range(&mut self, channels: &[Channel]) {
        self.range.retain(|(_, m)| !channels.iter().all(|c| m & c.bit() != 0));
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

    /// Alerts not yet delivered on `ch`, in sending order.
    pub fn pending_alerts(&self, ch: Channel) -> Vec<Alert> {
        let todo = |mask: u8| mask & ch.bit() == 0;
        let mut out = Vec::new();
        if let Some((t, m)) = &self.boot_alert {
            if todo(*m) {
                out.push(Alert::Boot(t.clone()));
            }
        }
        if self.is_failing() && todo(self.alerted) {
            let err = self.last_error.as_deref().unwrap_or("?");
            out.push(Alert::Failing(format!(
                "⚠️ SD card failing: evidence is NOT being saved.\nLast error: {err}\n\
                 Drone notifications still arrive (from memory, while there is room). \
                 Check the card and the wires; if the failure persists the device restarts \
                 by itself in {} min.",
                RESTART_AFTER_MS / 60_000
            )));
        }
        if let Some((t, m)) = &self.recovered {
            if todo(*m) {
                out.push(Alert::Recovered(t.clone()));
            }
        }
        if let Some((t, m)) = &self.online {
            if todo(*m) {
                out.push(Alert::Online(t.clone()));
            }
        }
        out.extend(self.range.iter().filter(|(_, m)| todo(*m)).map(|(t, _)| Alert::Range(t.clone())));
        out
    }

    pub fn alert_delivered(&mut self, a: &Alert, ch: Channel) {
        let b = ch.bit();
        match a {
            Alert::Boot(_) => {
                if let Some((_, m)) = &mut self.boot_alert {
                    *m |= b;
                }
            }
            Alert::Failing(_) => self.alerted |= b,
            Alert::Recovered(_) => {
                if let Some((_, m)) = &mut self.recovered {
                    *m |= b;
                }
            }
            Alert::Online(_) => {
                if let Some((_, m)) = &mut self.online {
                    *m |= b;
                }
            }
            Alert::Range(t) => {
                if let Some((_, m)) = self.range.iter_mut().find(|(x, _)| x == t) {
                    *m |= b;
                }
            }
        }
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
        assert!(h.pending_alerts(Channel::Telegram).is_empty());

        assert!(!h.error(10_000, "log", &err()));
        assert!(!h.error(11_000, "log", &err()));
        assert!(h.error(12_000, "outbox", &err()));
        assert!(h.is_failing());
        let alerts = h.pending_alerts(Channel::Telegram);
        assert!(matches!(&alerts[..], [Alert::Failing(t)] if t.contains("outbox: I/O error")));
        h.alert_delivered(&alerts[0], Channel::Telegram);
        assert!(h.pending_alerts(Channel::Telegram).is_empty(), "alerted once per outage");
        assert_eq!(h.pending_alerts(Channel::Webhook).len(), 1, "channels are independent");
        assert!(!h.restart_due(12_000 + RESTART_AFTER_MS - 1));
        assert!(h.restart_due(12_000 + RESTART_AFTER_MS));

        let note = h.ok(70_000).unwrap();
        assert!(note.contains("uptime_ms=10000 to 70000") && note.contains("lost_writes=3"), "{note}");
        assert!(!h.is_failing());
        let alerts = h.pending_alerts(Channel::Telegram);
        assert!(matches!(&alerts[..], [Alert::Recovered(t)] if t.contains("1m 00s") && t.contains(": 3")));
        h.alert_delivered(&alerts[0], Channel::Telegram);
        assert!(h.pending_alerts(Channel::Telegram).is_empty());
    }

    #[test]
    fn unreported_outage_needs_no_recovery_message() {
        let mut h = StorageHealth::new();
        for t in 0..3 {
            h.error(t, "log", &err());
        }
        assert!(h.ok(5).is_some(), "still logged");
        assert!(h.pending_alerts(Channel::Telegram).is_empty());
    }
}
