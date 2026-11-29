//! Outbox persistente at-least-once (CLAUDE.md §10).
//!
//! `/outbox/pending.ndjson`: un record JSON per riga. Flusso di un record:
//! `Pending` -> `Sending` (persistito) -> invio -> sent-marker
//! `/outbox/sent/<hash>` -> rimozione dal pending -> rimozione marker.
//!
//! Recovery al boot ([`Outbox::open`]):
//! - `Sending` + marker presente -> era gia' inviato: rimozione (no-op);
//! - `Sending` senza marker -> ritenta (possibile duplicato, accettato:
//!   l'`event_id` nel testo lo rende riconoscibile);
//! - marker orfano (crash dopo la rimozione del record) -> cancellato.
//!
//! Un record per evento **e per canale** ([`Channel`]): Telegram e webhook
//! sono indipendenti (uno giu' non blocca l'altro, niente doppioni sul
//! canale che ha gia' consegnato).
//!
//! In piu' rispetto alla §10: `progress` = quanti sotto-messaggi Telegram
//! (testo, posizione drone, posizione pilota) sono gia' andati a buon fine,
//! persistito dopo ciascuno. Un crash a meta' rimanda solo il resto.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::drone_table::{DroneEvent, EventKind};
use crate::fsutil;

/// Dopo quanti errori *permanenti* (4xx diversi da 429) un record smette di
/// essere ritentato. Resta nel file come `Failed`, visibile; l'evento e'
/// comunque nell'evidence log. Errori di rete non contano.
pub const MAX_PERMANENT_FAILURES: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotifyKind {
    Appear,
    Depart,
}

/// Canale di notifica.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Telegram,
    Webhook,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::Telegram, Channel::Webhook];

    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Telegram => "telegram",
            Channel::Webhook => "webhook",
        }
    }

    /// Bit per maschere di canali.
    pub fn bit(&self) -> u8 {
        match self {
            Channel::Telegram => 1,
            Channel::Webhook => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Pending,
    Sending,
    Failed,
}

/// Tutto cio' che serve a comporre i messaggi, congelato al momento
/// dell'evento (il testo si genera all'invio).
///
/// Solo `f64`, niente `f32`: la deserializzazione serde_json di un `f32`
/// manda in crash il backend LLVM Xtensa (toolchain esp 1.97, "Cannot
/// select XtensaISD::PCREL_WRAPPER" su un constant pool `[2 x float]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub serial: String,
    pub id_known: bool,
    pub trust: String,
    pub trust_worst: String,
    pub score: f64,
    #[serde(default)]
    pub reasons: String,
    pub spoofer: Option<String>,
    /// Ora dell'evento (rilevazione).
    pub time: String,
    pub time_hhmm: String,
    pub synced: bool,
    pub first_seen: String,
    pub last_seen: String,
    pub duration_s: u64,
    pub drone_lat: Option<f64>,
    pub drone_lon: Option<f64>,
    pub alt_m: Option<f64>,
    pub height_m: Option<f64>,
    pub speed_mps: Option<f64>,
    pub pilot_lat: Option<f64>,
    pub pilot_lon: Option<f64>,
    pub pilot_kind: Option<String>,
    pub rssi: Option<i8>,
    pub transport: String,
    pub model: Option<String>,
    pub operator_id: Option<String>,
}

impl Payload {
    pub fn from_event(e: &DroneEvent) -> Self {
        let s = &e.sighting;
        Payload {
            serial: s.key.clone(),
            id_known: s.id_known,
            trust: s.verdict.name().to_ascii_uppercase(),
            trust_worst: e.worst_verdict.name().to_ascii_uppercase(),
            score: (s.score as f64 * 1000.0).round() / 1000.0, // niente residui f32 (0.4499999...)
            reasons: s.reasons.clone(),
            spoofer: s.spoofer.map(str::to_string),
            time: e.at.display(),
            time_hhmm: e.at.hhmm(),
            synced: e.at.synced(),
            first_seen: e.first_seen.display(),
            last_seen: e.last_seen.display(),
            duration_s: e.duration_s(),
            drone_lat: s.drone_pos.map(|p| p.0),
            drone_lon: s.drone_pos.map(|p| p.1),
            alt_m: s.drone_alt_m.map(f64::from),
            height_m: s.height_m.map(f64::from),
            speed_mps: s.speed_mps.map(f64::from),
            pilot_lat: s.pilot_pos.map(|p| p.0),
            pilot_lon: s.pilot_pos.map(|p| p.1),
            pilot_kind: s.pilot_kind.map(str::to_string),
            rssi: s.rssi,
            transport: s.transport.name().to_string(),
            model: s.model.clone(),
            operator_id: s.operator_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// `<event_id>/<type>/<channel>`: unico per notifica.
    pub id: String,
    #[serde(default)]
    pub channel: Channel,
    #[serde(rename = "type")]
    pub kind: NotifyKind,
    pub event_id: String,
    pub payload: Payload,
    pub state: State,
    pub attempts: u32,
    #[serde(default)]
    pub permanent_failures: u32,
    /// Sotto-messaggi gia' inviati.
    #[serde(default)]
    pub progress: u8,
}

impl Record {
    /// Record per un evento su `channel`; `None` per i TRACK (non notificati).
    pub fn from_event(e: &DroneEvent, channel: Channel) -> Option<Self> {
        let kind = match e.kind {
            EventKind::Appear => NotifyKind::Appear,
            EventKind::Depart => NotifyKind::Depart,
            EventKind::Track => return None,
        };
        let tag = match kind {
            NotifyKind::Appear => "APPEAR",
            NotifyKind::Depart => "DEPART",
        };
        Some(Record {
            id: format!("{}/{tag}/{}", e.event_id, channel.as_str()),
            channel,
            kind,
            event_id: e.event_id.clone(),
            payload: Payload::from_event(e),
            state: State::Pending,
            attempts: 0,
            permanent_failures: 0,
            progress: 0,
        })
    }
}

pub struct Outbox {
    file: PathBuf,
    sent_dir: PathBuf,
    records: Vec<Record>,
}

impl Outbox {
    /// Apre `/outbox` (creandolo) e fa la recovery. Ritorna anche le note
    /// di recovery da stampare su seriale.
    pub fn open(dir: &Path) -> io::Result<(Self, Vec<String>)> {
        let sent_dir = dir.join("sent");
        fs::create_dir_all(&sent_dir)?;
        let file = dir.join("pending.ndjson");
        let mut notes = Vec::new();
        let mut records: Vec<Record> = Vec::new();
        if let Some(bytes) = fsutil::read_recovering(&file)? {
            for (i, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Record>(line) {
                    Ok(r) if !records.iter().any(|x| x.id == r.id) => records.push(r),
                    Ok(_) => {}
                    // Tipicamente l'ultima riga troncata da uno spegnimento
                    // durante l'append: l'evento e' gia' nell'evidence log.
                    Err(e) => notes.push(format!("outbox line {} unreadable, skipped: {e}", i + 1)),
                }
            }
        }
        let mut ob = Outbox { file, sent_dir, records };
        let mut changed = !notes.is_empty();

        let ids: HashSet<String> = ob.records.iter().map(|r| fsutil::short_hash(&r.id)).collect();
        let mut done = Vec::new();
        for r in &ob.records {
            if r.state == State::Sending && ob.marker(&r.id).exists() {
                notes.push(format!("outbox: {} already sent before the restart, closed", r.id));
                done.push(r.id.clone());
            }
        }
        if !done.is_empty() {
            ob.records.retain(|r| !done.contains(&r.id));
            changed = true;
        }
        if changed {
            ob.persist()?;
        }
        for id in &done {
            let _ = fs::remove_file(ob.marker(id));
        }
        for entry in fs::read_dir(&ob.sent_dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !ids.contains(&name) || done.iter().any(|id| fsutil::short_hash(id) == name) {
                let _ = fs::remove_file(entry.path());
            }
        }
        let pending = ob.records.iter().filter(|r| r.state != State::Failed).count();
        if pending > 0 {
            notes.push(format!("outbox: {pending} notifications pending from the previous boot"));
        }
        Ok((ob, notes))
    }

    fn marker(&self, id: &str) -> PathBuf {
        self.sent_dir.join(fsutil::short_hash(id))
    }

    fn persist(&self) -> io::Result<()> {
        let mut out = String::new();
        for r in &self.records {
            out.push_str(&serde_json::to_string(r).map_err(io::Error::other)?);
            out.push('\n');
        }
        fsutil::replace(&self.file, out.as_bytes())
    }

    /// Accoda e persiste (append + fsync). Idempotente sull'`id`.
    pub fn enqueue(&mut self, r: Record) -> io::Result<()> {
        if self.records.iter().any(|x| x.id == r.id) {
            return Ok(());
        }
        let mut line = serde_json::to_string(&r).map_err(io::Error::other)?;
        line.push('\n');
        fsutil::append_sync(&self.file, line.as_bytes())?;
        self.records.push(r);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Ci sono record da (ri)tentare?
    pub fn has_sendable(&self) -> bool {
        self.records.iter().any(|r| r.state != State::Failed)
    }

    /// Id dei record da tentare, in ordine di arrivo.
    pub fn sendable_ids(&self) -> Vec<String> {
        self.records.iter().filter(|r| r.state != State::Failed).map(|r| r.id.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.id == id)
    }

    fn update(&mut self, id: &str, f: impl FnOnce(&mut Record)) -> io::Result<()> {
        if let Some(r) = self.records.iter_mut().find(|r| r.id == id) {
            f(r);
            self.persist()?;
        }
        Ok(())
    }

    pub fn mark_sending(&mut self, id: &str) -> io::Result<()> {
        self.update(id, |r| {
            r.state = State::Sending;
            r.attempts += 1;
        })
    }

    pub fn set_progress(&mut self, id: &str, progress: u8) -> io::Result<()> {
        self.update(id, |r| r.progress = progress)
    }

    /// Invio riuscito: marker -> rimozione record -> rimozione marker.
    pub fn complete(&mut self, id: &str) -> io::Result<()> {
        let marker = self.marker(id);
        fsutil::append_sync(&marker, id.as_bytes())?;
        self.records.retain(|r| r.id != id);
        self.persist()?;
        let _ = fs::remove_file(marker);
        Ok(())
    }

    /// Invio fallito. `permanent` = errore che non si risolve ritentando
    /// (4xx). Torna `Pending` (o `Failed` oltre la soglia).
    pub fn failed(&mut self, id: &str, permanent: bool) -> io::Result<()> {
        self.update(id, |r| {
            if permanent {
                r.permanent_failures += 1;
            }
            r.state = if r.permanent_failures >= MAX_PERMANENT_FAILURES { State::Failed } else { State::Pending };
        })
    }

    /// Rimuove i record dei canali per cui `keep` e' falso (canale tolto dalla
    /// configurazione). Ritorna quanti ne ha rimossi.
    pub fn retain_channels(&mut self, keep: impl Fn(Channel) -> bool) -> io::Result<usize> {
        let before = self.records.len();
        self.records.retain(|r| keep(r.channel));
        let removed = before - self.records.len();
        if removed > 0 {
            self.persist()?;
        }
        Ok(removed)
    }

    /// Rimuove senza inviare (drone in snooze).
    pub fn drop_record(&mut self, id: &str) -> io::Result<()> {
        self.records.retain(|r| r.id != id);
        self.persist()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str) -> Record {
        Record {
            id: format!("{id}/APPEAR"),
            channel: Channel::Telegram,
            kind: NotifyKind::Appear,
            event_id: id.into(),
            payload: Payload {
                serial: "SN".into(),
                id_known: true,
                trust: "PLAUSIBLE".into(),
                trust_worst: "PLAUSIBLE".into(),
                score: 0.5,
                reasons: String::new(),
                spoofer: None,
                time: "t".into(),
                time_hhmm: "t".into(),
                synced: false,
                first_seen: "t".into(),
                last_seen: "t".into(),
                duration_s: 0,
                drone_lat: None,
                drone_lon: None,
                alt_m: None,
                height_m: None,
                speed_mps: None,
                pilot_lat: None,
                pilot_lon: None,
                pilot_kind: None,
                rssi: None,
                transport: "bt4".into(),
                model: None,
                operator_id: None,
            },
            state: State::Pending,
            attempts: 0,
            permanent_failures: 0,
            progress: 0,
        }
    }

    #[test]
    fn survives_reboot_and_completes() {
        let d = tempfile::tempdir().unwrap();
        {
            let (mut ob, _) = Outbox::open(d.path()).unwrap();
            ob.enqueue(rec("A")).unwrap();
            ob.enqueue(rec("A")).unwrap(); // idempotente
            ob.enqueue(rec("B")).unwrap();
            assert_eq!(ob.len(), 2);
        }
        let (mut ob, notes) = Outbox::open(d.path()).unwrap();
        assert_eq!(ob.sendable_ids(), vec!["A/APPEAR", "B/APPEAR"]);
        assert!(notes.iter().any(|n| n.contains("2 notifications")));
        ob.mark_sending("A/APPEAR").unwrap();
        ob.set_progress("A/APPEAR", 2).unwrap();
        ob.complete("A/APPEAR").unwrap();
        assert_eq!(ob.sendable_ids(), vec!["B/APPEAR"]);
        assert_eq!(fs::read_dir(d.path().join("sent")).unwrap().count(), 0);
    }

    #[test]
    fn sending_without_marker_is_retried_with_progress() {
        let d = tempfile::tempdir().unwrap();
        {
            let (mut ob, _) = Outbox::open(d.path()).unwrap();
            ob.enqueue(rec("A")).unwrap();
            ob.mark_sending("A/APPEAR").unwrap();
            ob.set_progress("A/APPEAR", 1).unwrap();
            // crash qui: niente marker
        }
        let (ob, _) = Outbox::open(d.path()).unwrap();
        let r = ob.get("A/APPEAR").unwrap();
        assert_eq!((r.state, r.progress, r.attempts), (State::Sending, 1, 1));
    }

    #[test]
    fn sending_with_marker_is_closed_on_boot() {
        let d = tempfile::tempdir().unwrap();
        {
            let (mut ob, _) = Outbox::open(d.path()).unwrap();
            ob.enqueue(rec("A")).unwrap();
            ob.mark_sending("A/APPEAR").unwrap();
            // crash dopo l'OK e dopo il marker, prima della rimozione
            fsutil::append_sync(&ob.marker("A/APPEAR"), b"A").unwrap();
        }
        let (ob, notes) = Outbox::open(d.path()).unwrap();
        assert!(ob.is_empty());
        assert!(notes.iter().any(|n| n.contains("already sent")));
        assert_eq!(fs::read_dir(d.path().join("sent")).unwrap().count(), 0);
    }

    #[test]
    fn orphan_marker_and_torn_line_are_cleaned() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("sent")).unwrap();
        fs::write(d.path().join("sent").join("deadbeefdeadbeef"), b"x").unwrap();
        let good = serde_json::to_string(&rec("A")).unwrap();
        fs::write(d.path().join("pending.ndjson"), format!("{good}\n{{\"id\":\"B/APP")).unwrap();
        let (ob, notes) = Outbox::open(d.path()).unwrap();
        assert_eq!(ob.len(), 1);
        assert!(notes.iter().any(|n| n.contains("unreadable")));
        assert_eq!(fs::read_dir(d.path().join("sent")).unwrap().count(), 0);
        // il file e' stato riscritto pulito
        let (ob2, notes2) = Outbox::open(d.path()).unwrap();
        assert_eq!(ob2.len(), 1);
        assert!(!notes2.iter().any(|n| n.contains("unreadable")));
    }

    #[test]
    fn permanent_failures_cap() {
        let d = tempfile::tempdir().unwrap();
        let (mut ob, _) = Outbox::open(d.path()).unwrap();
        ob.enqueue(rec("A")).unwrap();
        for _ in 0..5 {
            ob.failed("A/APPEAR", false).unwrap(); // rete giu': senza limite
        }
        assert!(ob.has_sendable());
        for _ in 0..MAX_PERMANENT_FAILURES {
            ob.failed("A/APPEAR", true).unwrap();
        }
        assert!(!ob.has_sendable());
        assert_eq!(ob.len(), 1, "un Failed resta visibile nel file");
    }
}
