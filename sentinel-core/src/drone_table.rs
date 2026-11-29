//! Droni presenti, chiave = UAS serial / Basic ID (CLAUDE.md §6).
//!
//! - primo sighting di una chiave assente -> `Appear`, appena il record e'
//!   completo (posizione drone + pilota) o al massimo dopo `APPEAR_GRACE_MS`:
//!   BT4 trasmette un tipo di messaggio per volta e al primo frame c'e' solo
//!   il serial. `first_seen` resta comunque il primo frame;
//! - sighting successivi -> aggiornano `last_seen`, `Track` throttled a
//!   `track_interval` (ma immediato se il verdetto di trust cambia: e' un
//!   fatto da documentare subito);
//! - muto da piu' di `disappear_timeout` -> `Depart` + rimozione.
//!
//! Nessun debounce oltre all'isteresi del timeout: ogni rientro reale e' un
//! nuovo `Appear`.

use std::collections::HashMap;

use remoteid::Verdict;

use crate::clock::Timestamp;
use crate::decode::Sighting;

/// Attesa massima tra il primo frame e l'APPEAR se il record e' incompleto.
pub const APPEAR_GRACE_MS: u64 = 3_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Appear,
    Track,
    Depart,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Appear => "APPEAR",
            EventKind::Track => "TRACK",
            EventKind::Depart => "DEPART",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DroneEvent {
    pub kind: EventKind,
    /// `<key>@<first_seen compatto>`: identifica la presenza; condiviso da
    /// APPEAR, TRACK e DEPART della stessa presenza.
    pub event_id: String,
    /// Quando l'evento e' stato rilevato.
    pub at: Timestamp,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
    /// Dati piu' recenti del drone.
    pub sighting: Sighting,
    /// Verdetto peggiore visto durante la presenza.
    pub worst_verdict: Verdict,
    pub note: Option<String>,
}

impl DroneEvent {
    /// Durata della presenza (first_seen -> last_seen), secondi.
    pub fn duration_s(&self) -> u64 {
        self.last_seen.mono_ms.saturating_sub(self.first_seen.mono_ms) / 1000
    }
}

#[derive(Debug, Clone)]
struct Entry {
    event_id: String,
    first_seen: Timestamp,
    last_seen: Timestamp,
    last_track_mono: u64,
    last: Sighting,
    worst: Verdict,
    /// APPEAR gia' emesso.
    announced: bool,
}

impl Entry {
    fn ready(&self, at: &Timestamp) -> bool {
        (self.last.drone_pos.is_some() && self.last.pilot_pos.is_some())
            || at.mono_ms.saturating_sub(self.first_seen.mono_ms) >= APPEAR_GRACE_MS
    }

    fn event(&self, kind: EventKind, at: Timestamp, note: Option<String>) -> DroneEvent {
        DroneEvent {
            kind,
            event_id: self.event_id.clone(),
            at,
            first_seen: self.first_seen,
            last_seen: self.last_seen,
            sighting: self.last.clone(),
            worst_verdict: self.worst,
            note,
        }
    }
}

pub struct DroneTable {
    entries: HashMap<String, Entry>,
    disappear_ms: u64,
    track_ms: u64,
    max_entries: usize,
}

impl DroneTable {
    pub fn new(disappear_timeout_s: u64, track_interval_s: u64) -> Self {
        DroneTable {
            entries: HashMap::new(),
            disappear_ms: disappear_timeout_s * 1000,
            track_ms: track_interval_s * 1000,
            max_entries: 256,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Aggiorna la tabella con un sighting. Ritorna l'eventuale evento
    /// (`Appear` o `Track`) e, se la tabella era piena, i `Depart` forzati.
    pub fn on_sighting(&mut self, s: Sighting, at: Timestamp) -> Vec<DroneEvent> {
        let mut out = Vec::new();
        if let Some(e) = self.entries.get_mut(&s.key) {
            let prev_verdict = e.last.verdict;
            e.last_seen = at;
            e.worst = e.worst.min(s.verdict);
            e.last = s;
            if !e.announced {
                if e.ready(&at) {
                    e.announced = true;
                    e.last_track_mono = at.mono_ms;
                    out.push(e.event(EventKind::Appear, at, None));
                }
                return out;
            }
            let verdict_changed = prev_verdict != e.last.verdict;
            if verdict_changed || at.mono_ms.saturating_sub(e.last_track_mono) >= self.track_ms {
                e.last_track_mono = at.mono_ms;
                let note = verdict_changed.then(|| format!("trust {} -> {}", prev_verdict, e.last.verdict));
                out.push(e.event(EventKind::Track, at, note));
            }
            return out;
        }

        if self.entries.len() >= self.max_entries {
            if let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.last_seen.mono_ms).map(|(k, _)| k.clone()) {
                if let Some(e) = self.entries.remove(&oldest) {
                    out.push(e.event(EventKind::Depart, at, Some("tabella piena: uscita forzata".into())));
                }
            }
        }

        let mut e = Entry {
            event_id: format!("{}@{}", s.key, at.compact()),
            first_seen: at,
            last_seen: at,
            last_track_mono: at.mono_ms,
            worst: s.verdict,
            last: s,
            announced: false,
        };
        if e.ready(&at) {
            e.announced = true;
            out.push(e.event(EventKind::Appear, at, None));
        }
        self.entries.insert(e.last.key.clone(), e);
        out
    }

    /// `Appear` ritardati scaduti e `Depart` per ogni drone muto da piu' di
    /// `disappear_timeout`.
    pub fn expire(&mut self, at: Timestamp) -> Vec<DroneEvent> {
        let mut out = Vec::new();
        for e in self.entries.values_mut().filter(|e| !e.announced) {
            if e.ready(&at) {
                e.announced = true;
                e.last_track_mono = at.mono_ms;
                out.push(e.event(EventKind::Appear, at, None));
            }
        }
        let gone: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| at.mono_ms.saturating_sub(e.last_seen.mono_ms) > self.disappear_ms)
            .map(|(k, _)| k.clone())
            .collect();
        let mut departs: Vec<DroneEvent> =
            gone.iter().filter_map(|k| self.entries.remove(k)).map(|e| e.event(EventKind::Depart, at, None)).collect();
        departs.sort_by_key(|e| e.last_seen.mono_ms);
        out.extend(departs);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remoteid::{Transmitter, Transport};

    fn s(key: &str, v: Verdict) -> Sighting {
        Sighting {
            key: key.into(),
            id_known: true,
            transmitter: Transmitter::Ble([1, 2, 3, 4, 5, 6]),
            transport: Transport::Bluetooth4,
            verdict: v,
            score: 0.5,
            reasons: String::new(),
            spoofer: None,
            drone_pos: Some((45.0, 11.0)),
            drone_alt_m: Some(100.0),
            height_m: None,
            speed_mps: Some(3.0),
            pilot_pos: Some((45.001, 11.001)),
            pilot_kind: Some("live"),
            operator_id: None,
            rssi: Some(-70),
            model: None,
        }
    }

    fn t(ms: u64) -> Timestamp {
        Timestamp { mono_ms: ms, unix_ms: None, boot_id: 1 }
    }

    #[test]
    fn appear_track_depart_cycle() {
        let mut tb = DroneTable::new(120, 3);
        let ev = tb.on_sighting(s("SN1", Verdict::Plausible), t(1_000));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, EventKind::Appear);
        assert_eq!(ev[0].event_id, "SN1@b1u1s");

        // throttle: niente TRACK prima di 3 s
        assert!(tb.on_sighting(s("SN1", Verdict::Plausible), t(2_000)).is_empty());
        let ev = tb.on_sighting(s("SN1", Verdict::Plausible), t(4_000));
        assert_eq!(ev[0].kind, EventKind::Track);

        // micro-dropout di 100 s: assorbito dall'isteresi
        assert!(tb.expire(t(104_000)).is_empty());
        assert!(tb.on_sighting(s("SN1", Verdict::Plausible), t(104_000)).len() == 1);

        // muto per > 120 s -> DEPART
        assert!(tb.expire(t(224_000)).is_empty());
        let ev = tb.expire(t(224_001));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, EventKind::Depart);
        assert_eq!(ev[0].duration_s(), 103);
        assert!(tb.is_empty());

        // rientro reale -> nuovo APPEAR con nuovo event_id
        let ev = tb.on_sighting(s("SN1", Verdict::Plausible), t(300_000));
        assert_eq!(ev[0].kind, EventKind::Appear);
        assert_eq!(ev[0].event_id, "SN1@b1u300s");
    }

    #[test]
    fn verdict_change_is_logged_immediately_and_worst_kept() {
        let mut tb = DroneTable::new(120, 3);
        tb.on_sighting(s("SN1", Verdict::Plausible), t(1_000));
        let ev = tb.on_sighting(s("SN1", Verdict::Spoofed), t(1_100));
        assert_eq!(ev[0].kind, EventKind::Track);
        assert_eq!(ev[0].note.as_deref(), Some("trust plausible -> spoofed"));
        tb.on_sighting(s("SN1", Verdict::Plausible), t(1_200));
        let ev = tb.expire(t(500_000));
        assert_eq!(ev[0].worst_verdict, Verdict::Spoofed);
    }

    #[test]
    fn appear_waits_for_positions_up_to_grace() {
        let mut tb = DroneTable::new(120, 3);
        let mut only_id = s("SN1", Verdict::Plausible);
        only_id.drone_pos = None;
        only_id.pilot_pos = None;
        assert!(tb.on_sighting(only_id.clone(), t(1_000)).is_empty());
        let mut with_loc = only_id.clone();
        with_loc.drone_pos = Some((45.0, 11.0));
        assert!(tb.on_sighting(with_loc, t(1_100)).is_empty());
        // arriva il System: record completo -> APPEAR con first_seen = 1° frame
        let ev = tb.on_sighting(s("SN1", Verdict::Plausible), t(1_200));
        assert_eq!(ev[0].kind, EventKind::Appear);
        assert_eq!(ev[0].first_seen.mono_ms, 1_000);
        assert_eq!(ev[0].event_id, "SN1@b1u1s");

        // un trasmettitore che manda solo il serial: APPEAR dal tick dopo 3 s
        assert!(tb.on_sighting(only_id_key("SN2"), t(10_000)).is_empty());
        assert!(tb.expire(t(12_999)).is_empty());
        let ev = tb.expire(t(13_000));
        assert_eq!((ev[0].kind, ev[0].sighting.key.as_str()), (EventKind::Appear, "SN2"));
    }

    fn only_id_key(k: &str) -> Sighting {
        let mut x = s(k, Verdict::Plausible);
        x.drone_pos = None;
        x.pilot_pos = None;
        x
    }

    #[test]
    fn full_table_forces_depart_of_oldest() {
        let mut tb = DroneTable::new(120, 3);
        tb.max_entries = 2;
        tb.on_sighting(s("A", Verdict::Plausible), t(1));
        tb.on_sighting(s("B", Verdict::Plausible), t(2));
        let ev = tb.on_sighting(s("C", Verdict::Plausible), t(3));
        assert_eq!(ev.len(), 2);
        assert_eq!((ev[0].kind, ev[0].sighting.key.as_str()), (EventKind::Depart, "A"));
        assert_eq!(ev[1].kind, EventKind::Appear);
    }
}
