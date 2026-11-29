//! Orchestrazione della macchina a stati (CLAUDE.md §6), senza hardware.
//!
//! - [`boot`]: LOAD_STATE (contatore boot, outbox + recovery, snooze, riga
//!   `BOOT` nel log).
//! - [`Pipeline`]: LISTENING. Frame -> decode/trust -> tabella droni ->
//!   **prima** riga di log, **poi** outbox (se non in snooze).
//! - [`NetService`]: WIFI_SERVICE. connect -> NTP/healthcheck se dovuti ->
//!   getUpdates (snooze) -> flush outbox -> disconnect.
//!
//! Sul firmware Pipeline e NetService girano su due thread (cosi' la
//! cattura BLE continua durante le finestre Wi-Fi, §5) e condividono lo
//! stato persistente tramite [`Shared`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::clock::{Clock, SyncReport, Timestamp};
use crate::config::Config;
use crate::decode::{Decoder, DecoderConfig, RawFrame};
use crate::drone_table::{DroneEvent, DroneTable};
use crate::evidence::{EvidenceLog, LogRow};
use crate::fsutil;
use crate::notify::{self, Part};
use crate::outbox::{Outbox, Record};
use crate::snooze::{SnoozeTable, CALLBACK_PREFIX};
use crate::telegram::{self, Http, Telegram, TgError};

pub const FW_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Lock che sopravvive a un panic in un altro thread: lo stato su disco e'
/// la verita', meglio continuare che fermarsi.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Percorsi sulla SD (root = mount point, es. `/sd`).
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn new(root: &Path) -> Self {
        Layout { root: root.to_path_buf() }
    }
    pub fn config(&self) -> PathBuf {
        self.root.join("config.txt")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn outbox(&self) -> PathBuf {
        self.root.join("outbox")
    }
    pub fn state(&self) -> PathBuf {
        self.root.join("state")
    }
    pub fn boot_counter(&self) -> PathBuf {
        self.state().join("boot.txt")
    }
    pub fn snooze(&self) -> PathBuf {
        self.state().join("snooze.txt")
    }
    pub fn tg_offset(&self) -> PathBuf {
        self.state().join("tg_offset.txt")
    }
}

/// Stato persistente condiviso tra i thread.
pub struct Shared {
    pub clock: Mutex<Clock>,
    pub evidence: Mutex<EvidenceLog>,
    pub outbox: Mutex<Outbox>,
    pub snooze: Mutex<SnoozeTable>,
    /// Droni attualmente presenti (per diagnostica/heartbeat).
    pub drones_present: AtomicUsize,
}

impl Shared {
    pub fn now(&self, mono_ms: u64) -> Timestamp {
        lock(&self.clock).now(mono_ms)
    }

    /// Scrive una riga di sistema nel log (errori solo su seriale).
    pub fn log_system(&self, at: Timestamp, kind: &str, note: &str) {
        if let Err(e) = lock(&self.evidence).append(&LogRow::system(at, kind, note)) {
            log::error!("evidence log: scrittura {kind} fallita: {e}");
        }
    }
}

/// LOAD_STATE. Ritorna lo stato condiviso e le note da stampare.
pub fn boot(layout: &Layout, cfg: &Config, mono_ms: u64) -> io::Result<(Arc<Shared>, Vec<String>)> {
    std::fs::create_dir_all(layout.state())?;
    let boot_id = fsutil::read_u64(&layout.boot_counter())?.unwrap_or(0) + 1;
    fsutil::write_u64(&layout.boot_counter(), boot_id)?;
    let boot_id = boot_id.min(u32::MAX as u64) as u32;

    let evidence = EvidenceLog::open(&layout.logs(), cfg.log_max_bytes)?;
    let (outbox, mut notes) = Outbox::open(&layout.outbox())?;
    let snooze = SnoozeTable::load(&layout.snooze())?;
    notes.insert(0, format!("boot #{boot_id}, firmware {FW_VERSION}"));

    let shared = Arc::new(Shared {
        clock: Mutex::new(Clock::new(boot_id)),
        evidence: Mutex::new(evidence),
        outbox: Mutex::new(outbox),
        snooze: Mutex::new(snooze),
        drones_present: AtomicUsize::new(0),
    });
    let pending = lock(&shared.outbox).len();
    shared.log_system(
        shared.now(mono_ms),
        "BOOT",
        &format!("fw={FW_VERSION} mode={:?} outbox_pending={pending}", cfg.mode()),
    );
    Ok((shared, notes))
}

/// LISTENING.
pub struct Pipeline {
    decoder: Decoder,
    table: DroneTable,
    shared: Arc<Shared>,
}

impl Pipeline {
    pub fn new(cfg: &Config, shared: Arc<Shared>) -> Self {
        let dcfg = DecoderConfig { timeout_ms: cfg.disappear_timeout_s * 1000, ..DecoderConfig::default() };
        Pipeline {
            decoder: Decoder::new(dcfg),
            table: DroneTable::new(cfg.disappear_timeout_s, cfg.track_interval_s),
            shared,
        }
    }

    pub fn decoder(&self) -> &Decoder {
        &self.decoder
    }

    /// Un frame dalla radio. Ritorna gli eventi generati (gia' registrati).
    pub fn on_frame(&mut self, raw: &RawFrame, mono_ms: u64) -> Vec<DroneEvent> {
        let at = self.shared.now(mono_ms);
        let Some(s) = self.decoder.ingest(raw, mono_ms, at.unix_ms) else {
            return Vec::new();
        };
        let events = self.table.on_sighting(s, at);
        self.record(&events);
        events
    }

    /// Da chiamare periodicamente (es. 1 Hz): rileva i DEPART.
    pub fn tick(&mut self, mono_ms: u64) -> Vec<DroneEvent> {
        let at = self.shared.now(mono_ms);
        self.decoder.expire(mono_ms);
        let events = self.table.expire(at);
        self.record(&events);
        events
    }

    fn record(&mut self, events: &[DroneEvent]) {
        self.shared.drones_present.store(self.table.len(), Ordering::Relaxed);
        for e in events {
            // 1) Prova: sempre, qualunque verdetto, snooze o no.
            if let Err(err) = lock(&self.shared.evidence).append(&LogRow::from_event(e)) {
                log::error!("evidence log: {} {} non scritto: {err}", e.kind.as_str(), e.event_id);
            }
            log::info!(
                "{} {} trust={} rssi={:?}",
                e.kind.as_str(),
                e.sighting.key,
                e.sighting.verdict,
                e.sighting.rssi
            );
            // 2) Notifica, salvo snooze.
            let Some(rec) = Record::from_event(e) else { continue };
            if lock(&self.shared.snooze).is_snoozed(&e.sighting.key, &e.at) {
                log::info!("{} in snooze: notifica {} saltata (evento loggato)", e.sighting.key, rec.id);
                continue;
            }
            if let Err(err) = lock(&self.shared.outbox).enqueue(rec) {
                log::error!("outbox: enqueue {} fallito: {err}", e.event_id);
            }
        }
    }
}

/// Servizi della piattaforma necessari a una finestra Wi-Fi.
pub trait Platform {
    fn mono_ms(&self) -> u64;
    fn sleep_ms(&mut self, ms: u64);
    /// Ferma il promiscuous, connette in station mode.
    fn wifi_connect(&mut self) -> Result<(), String>;
    /// Disconnette e torna in ascolto promiscuous.
    fn wifi_disconnect(&mut self);
    /// Sync SNTP; ritorna l'ora Unix in ms.
    fn ntp_sync(&mut self) -> Result<u64, String>;
    fn http(&mut self) -> &mut dyn Http;
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct WindowReport {
    pub connected: bool,
    pub ntp: Option<SyncReport>,
    pub health_ok: Option<bool>,
    pub callbacks: usize,
    pub snoozed: Vec<String>,
    pub sent: usize,
    pub dropped_snoozed: usize,
    pub errors: Vec<String>,
}

const RETRY_SHORT_MS: u64 = 300_000;
const MAX_RETRY_AFTER_S: u64 = 60;

/// WIFI_SERVICE + scheduling delle finestre.
pub struct NetService {
    cfg: Config,
    tg: Option<Telegram>,
    shared: Arc<Shared>,
    offset_path: PathBuf,
    offset: u64,
    ntp_next: u64,
    health_next: u64,
    next_try: u64,
    fail_streak: u32,
}

impl NetService {
    pub fn new(cfg: &Config, layout: &Layout, shared: Arc<Shared>) -> Self {
        let tg = match (&cfg.telegram_token, &cfg.telegram_chat) {
            (Some(t), Some(c)) => Some(Telegram::new(t, c)),
            _ => None,
        };
        Self::with_telegram(cfg, layout, shared, tg)
    }

    pub fn with_telegram(cfg: &Config, layout: &Layout, shared: Arc<Shared>, tg: Option<Telegram>) -> Self {
        let offset = fsutil::read_u64(&layout.tg_offset()).ok().flatten().unwrap_or(0);
        NetService {
            cfg: cfg.clone(),
            tg,
            shared,
            offset_path: layout.tg_offset(),
            offset,
            ntp_next: 0,
            health_next: 0,
            next_try: 0,
            fail_streak: 0,
        }
    }

    /// Serve una finestra adesso?
    pub fn due(&self, now: u64) -> bool {
        if !self.cfg.has_wifi() || now < self.next_try {
            return false;
        }
        let ntp = now >= self.ntp_next;
        let health = self.cfg.healthcheck_url.is_some() && now >= self.health_next;
        let outbox = self.tg.is_some() && lock(&self.shared.outbox).has_sendable();
        ntp || health || outbox
    }

    fn backoff_ms(streak: u32) -> u64 {
        (30_000u64 << streak.saturating_sub(1).min(5)).min(900_000)
    }

    pub fn run_window(&mut self, p: &mut dyn Platform) -> WindowReport {
        let mut rep = WindowReport::default();
        let start = p.mono_ms();
        if let Err(e) = p.wifi_connect() {
            rep.errors.push(format!("wifi: {e}"));
            self.fail_streak += 1;
            self.next_try = start + Self::backoff_ms(self.fail_streak);
            return rep;
        }
        rep.connected = true;

        // 2) NTP + healthcheck se dovuti.
        let now = p.mono_ms();
        if now >= self.ntp_next {
            match p.ntp_sync() {
                Ok(unix_ms) => {
                    let mono = p.mono_ms();
                    let r = lock(&self.shared.clock).sync(mono, unix_ms);
                    let note = format!(
                        "ntp first={} drift_ms={} since_last_s={} mono_ms={mono} unix_ms={unix_ms}",
                        r.first,
                        r.drift_ms.map(|d| d.to_string()).unwrap_or_default(),
                        r.since_last_s.map(|d| d.to_string()).unwrap_or_default(),
                    );
                    self.shared.log_system(self.shared.now(mono), "CLOCK", &note);
                    let _ = lock(&self.shared.snooze).purge(&self.shared.now(mono));
                    rep.ntp = Some(r);
                    self.ntp_next = mono + self.cfg.ntp_interval_s * 1000;
                }
                Err(e) => {
                    rep.errors.push(format!("ntp: {e}"));
                    self.ntp_next = now + RETRY_SHORT_MS;
                }
            }
        }
        if let Some(url) = self.cfg.healthcheck_url.clone() {
            if now >= self.health_next {
                let ok = matches!(p.http().get(&url), Ok(r) if (200..300).contains(&r.status));
                rep.health_ok = Some(ok);
                self.health_next = now + if ok { self.cfg.healthcheck_every_s() * 1000 } else { RETRY_SHORT_MS };
                if !ok {
                    rep.errors.push("healthcheck fallito".into());
                }
            }
        }

        if let Some(tg) = self.tg.take() {
            // 3) getUpdates -> snooze. 4) flush outbox.
            self.poll_updates(&tg, p, &mut rep);
            self.flush(&tg, p, &mut rep);
            self.tg = Some(tg);
        }

        p.wifi_disconnect();
        if rep.errors.is_empty() {
            self.fail_streak = 0;
            self.next_try = 0;
        } else {
            self.fail_streak += 1;
            self.next_try = p.mono_ms() + Self::backoff_ms(self.fail_streak);
        }
        rep
    }

    fn poll_updates(&mut self, tg: &Telegram, p: &mut dyn Platform, rep: &mut WindowReport) {
        let cbs = match tg.get_updates(p.http(), self.offset as i64) {
            Ok(c) => c,
            Err(e) => {
                rep.errors.push(format!("getUpdates: {e}"));
                return;
            }
        };
        rep.callbacks = cbs.len();
        for cb in &cbs {
            self.offset = self.offset.max(cb.update_id as u64 + 1);
            if cb.query_id.is_empty() {
                continue;
            }
            let answer = match cb.data.strip_prefix(CALLBACK_PREFIX) {
                Some(serial) if !serial.is_empty() && tg.is_our_chat(cb.chat_id) => {
                    let now = self.shared.now(p.mono_ms());
                    match lock(&self.shared.snooze).snooze(serial, &now, self.cfg.snooze_duration_s) {
                        Ok(until) => {
                            rep.snoozed.push(serial.to_string());
                            if let (Some(c), Some(m)) = (cb.chat_id, cb.message_id) {
                                let _ = tg.edit_reply_markup(p.http(), c, m, &telegram::snoozed_keyboard(&until));
                            }
                            format!("Notifiche per {serial} silenziate fino a {until}")
                        }
                        Err(e) => {
                            rep.errors.push(format!("snooze: {e}"));
                            "Errore SD: snooze non salvato".to_string()
                        }
                    }
                }
                _ => String::new(),
            };
            let _ = tg.answer_callback(p.http(), &cb.query_id, &answer);
        }
        if !cbs.is_empty() {
            if let Err(e) = fsutil::write_u64(&self.offset_path, self.offset) {
                rep.errors.push(format!("offset: {e}"));
            }
        }
    }

    fn flush(&mut self, tg: &Telegram, p: &mut dyn Platform, rep: &mut WindowReport) {
        let ids = lock(&self.shared.outbox).sendable_ids();
        for id in ids {
            let Some(rec) = lock(&self.shared.outbox).get(&id).cloned() else { continue };
            let now = self.shared.now(p.mono_ms());
            if lock(&self.shared.snooze).is_snoozed(&rec.payload.serial, &now) {
                let _ = lock(&self.shared.outbox).drop_record(&id);
                rep.dropped_snoozed += 1;
                continue;
            }
            if let Err(e) = lock(&self.shared.outbox).mark_sending(&id) {
                rep.errors.push(format!("outbox: {e}"));
                return; // SD in errore: inutile proseguire
            }
            let msgs = notify::render(&rec);
            let mut i = rec.progress as usize;
            let mut waited = 0;
            let mut result = Ok(());
            while i < msgs.len() {
                let m = &msgs[i];
                let kb = m.snooze_button.then(|| telegram::snooze_keyboard(&rec.payload.serial));
                let r = match &m.part {
                    Part::Text(t) => tg.send_message(p.http(), t, kb.as_ref()),
                    Part::Location(la, lo) => tg.send_location(p.http(), *la, *lo, kb.as_ref()),
                };
                match r {
                    Ok(_) => {
                        i += 1;
                        let _ = lock(&self.shared.outbox).set_progress(&id, i as u8);
                    }
                    Err(TgError::RetryAfter(s)) if s <= MAX_RETRY_AFTER_S && waited < 3 => {
                        waited += 1;
                        p.sleep_ms(s * 1000);
                    }
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
            match result {
                Ok(()) => {
                    if let Err(e) = lock(&self.shared.outbox).complete(&id) {
                        rep.errors.push(format!("outbox: {e}"));
                    }
                    rep.sent += 1;
                }
                Err(e) => {
                    let permanent = e.is_permanent();
                    let _ = lock(&self.shared.outbox).failed(&id, permanent);
                    rep.errors.push(format!("invio {id}: {e}"));
                    if !permanent {
                        return; // rete giu' o rate limit lungo: prossima finestra
                    }
                }
            }
        }
    }
}
