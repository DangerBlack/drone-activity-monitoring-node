//! Orchestrazione della macchina a stati (CLAUDE.md §6), senza hardware.
//!
//! - [`boot`]: LOAD_STATE (contatore boot, outbox + recovery, snooze, riga
//!   `BOOT` nel log).
//! - [`Pipeline`]: LISTENING. Frame -> decode/trust -> tabella droni ->
//!   **prima** riga di log, **poi** outbox (se non in snooze).
//! - [`NetService`]: WIFI_SERVICE. connect -> NTP/healthcheck se dovuti ->
//!   getUpdates (snooze) -> flush outbox -> disconnect.
//!
//! - [`StorageHealth`]: ogni scrittura su SD riporta l'esito; SD guasta ->
//!   avviso Telegram diretto, healthcheck `/fail`, notifiche da memoria
//!   (vedi `storage`).
//!
//! Sul firmware Pipeline e NetService girano su due thread (cosi' la
//! cattura BLE continua durante le finestre Wi-Fi, §5) e condividono lo
//! stato persistente tramite [`Shared`].

use std::collections::VecDeque;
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
use crate::outbox::{Channel, Outbox, Record};
use crate::snooze::{SnoozeTable, CALLBACK_PREFIX};
use crate::storage::StorageHealth;
use crate::telegram::{self, Http, Telegram, TgError};
use crate::webhook::{self, WebhookError};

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
    /// Fingerprint of the last configuration announced as "online".
    pub fn config_id(&self) -> PathBuf {
        self.state().join("config-id.txt")
    }
    pub fn snooze(&self) -> PathBuf {
        self.state().join("snooze.txt")
    }
    pub fn tg_offset(&self) -> PathBuf {
        self.state().join("tg_offset.txt")
    }
}

/// Notifiche tenute in RAM quando l'outbox su SD non e' scrivibile.
pub const MAX_FALLBACK: usize = 32;

/// Stato persistente condiviso tra i thread.
pub struct Shared {
    pub clock: Mutex<Clock>,
    pub evidence: Mutex<EvidenceLog>,
    pub outbox: Mutex<Outbox>,
    pub snooze: Mutex<SnoozeTable>,
    /// Droni attualmente presenti (per diagnostica/heartbeat).
    pub drones_present: AtomicUsize,
    pub storage: Mutex<StorageHealth>,
    /// Notifiche che non e' stato possibile accodare su SD (non persistenti).
    pub fallback: Mutex<VecDeque<Record>>,
}

impl Shared {
    pub fn now(&self, mono_ms: u64) -> Timestamp {
        lock(&self.clock).now(mono_ms)
    }

    /// Riporta a [`StorageHealth`] l'esito di una scrittura su SD.
    pub fn check<T>(&self, mono_ms: u64, what: &str, r: io::Result<T>) -> Option<T> {
        match r {
            Ok(v) => {
                let recovered = lock(&self.storage).ok(mono_ms);
                if let Some(note) = recovered {
                    log::warn!("{note}");
                    let row = LogRow::system(self.now(mono_ms), "STORAGE", &note);
                    if let Err(e) = lock(&self.evidence).append(&row) {
                        log::error!("evidence log: STORAGE row not written: {e}");
                    }
                }
                Some(v)
            }
            Err(e) => {
                log::error!("SD: {what} failed: {e}");
                if lock(&self.storage).error(mono_ms, what, &e) {
                    log::error!("SD: declared FAILING, evidence is not being saved");
                }
                None
            }
        }
    }

    /// A range test spot is complete: `RANGE` log row + notification.
    pub fn range_report(&self, at: Timestamp, r: &crate::range::RangeReport) {
        self.log_system(at, "RANGE", &r.log_note());
        lock(&self.storage).push_range(r.text());
    }

    /// Scrive una riga di sistema nel log.
    pub fn log_system(&self, at: Timestamp, kind: &str, note: &str) {
        let r = lock(&self.evidence).append(&LogRow::system(at, kind, note));
        self.check(at.mono_ms, &format!("log {kind}"), r);
    }

    fn push_fallback(&self, rec: Record) {
        let mut q = lock(&self.fallback);
        if q.iter().any(|r| r.id == rec.id) {
            return;
        }
        if q.len() >= MAX_FALLBACK {
            if let Some(old) = q.pop_front() {
                log::error!("in-memory queue full: notification {} lost", old.id);
            }
        }
        q.push_back(rec);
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
        storage: Mutex::new(StorageHealth::new()),
        fallback: Mutex::new(VecDeque::new()),
    });
    let pending = lock(&shared.outbox).len();
    shared.log_system(
        shared.now(mono_ms),
        "BOOT",
        &format!("fw={FW_VERSION} mode={:?} outbox_pending={pending}", cfg.mode()),
    );
    Ok((shared, notes))
}

/// Copia nella memoria di riserva (flash interna) cio' che serve per
/// avviarsi senza SD: `config.txt` e il contatore di boot. Da chiamare dopo
/// [`boot`] su SD.
pub fn mirror_to_fallback(primary: &Layout, fallback: &Layout) -> io::Result<()> {
    std::fs::create_dir_all(fallback.state())?;
    if let Some(cfg) = fsutil::read_recovering(&primary.config())? {
        if fsutil::read_recovering(&fallback.config())?.as_deref() != Some(&cfg[..]) {
            fsutil::replace(&fallback.config(), &cfg)?;
        }
    }
    if let Some(n) = fsutil::read_u64(&primary.boot_counter())? {
        fsutil::write_u64(&fallback.boot_counter(), n)?;
    }
    Ok(())
}

/// Cosa [`adopt_fallback`] ha riportato sulla SD.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub log_files: usize,
    pub notifications: usize,
}

/// Sottocartella di `logs/` con le prove scritte in memoria interna.
pub const ADOPTED_LOGS: &str = "internal";

/// Al boot con la SD, prima di [`boot`]: sposta sulla SD le prove scritte
/// nella memoria di riserva (in `logs/internal/`, mai sovrascrivendo),
/// riaccoda le notifiche non inviate e allinea il contatore di boot (gli
/// event_id restano unici). Ogni file viene rimosso dalla riserva solo dopo
/// la copia con fsync.
pub fn adopt_fallback(fallback: &Layout, primary: &Layout) -> io::Result<Adopted> {
    let mut out = Adopted::default();
    let fb_boot = fsutil::read_u64(&fallback.boot_counter())?.unwrap_or(0);
    if fb_boot > fsutil::read_u64(&primary.boot_counter())?.unwrap_or(0) {
        std::fs::create_dir_all(primary.state())?;
        fsutil::write_u64(&primary.boot_counter(), fb_boot)?;
    }

    if fallback.logs().is_dir() {
        let dest_dir = primary.logs().join(ADOPTED_LOGS);
        std::fs::create_dir_all(&dest_dir)?;
        let mut files: Vec<PathBuf> = std::fs::read_dir(fallback.logs())?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        for src in files {
            let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("log.csv").to_string();
            let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, "csv"));
            let mut dest = dest_dir.join(&name);
            let mut k = 1;
            while dest.exists() {
                dest = dest_dir.join(format!("{stem}-{k}.{ext}"));
                k += 1;
            }
            fsutil::replace(&dest, &std::fs::read(&src)?)?;
            std::fs::remove_file(&src)?;
            out.log_files += 1;
        }
    }

    if fallback.outbox().is_dir() {
        let (fb, _) = Outbox::open(&fallback.outbox())?;
        let (mut pr, _) = Outbox::open(&primary.outbox())?;
        for id in fb.sendable_ids() {
            if let Some(r) = fb.get(&id) {
                let mut r = r.clone();
                r.state = crate::outbox::State::Pending;
                pr.enqueue(r)?;
                out.notifications += 1;
            }
        }
        drop(fb);
        std::fs::remove_dir_all(fallback.outbox())?;
    }
    Ok(out)
}

/// LISTENING.
pub struct Pipeline {
    decoder: Decoder,
    table: DroneTable,
    shared: Arc<Shared>,
    channels: Vec<Channel>,
}

impl Pipeline {
    pub fn new(cfg: &Config, shared: Arc<Shared>) -> Self {
        let dcfg = DecoderConfig { timeout_ms: cfg.disappear_timeout_s * 1000, ..DecoderConfig::default() };
        Pipeline {
            decoder: Decoder::new(dcfg),
            table: DroneTable::new(cfg.disappear_timeout_s, cfg.track_interval_s),
            shared,
            channels: cfg.channels(),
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
        self.record(&events, mono_ms);
        events
    }

    /// Da chiamare periodicamente (es. 1 Hz): rileva i DEPART.
    pub fn tick(&mut self, mono_ms: u64) -> Vec<DroneEvent> {
        let at = self.shared.now(mono_ms);
        self.decoder.expire(mono_ms);
        let events = self.table.expire(at);
        self.record(&events, mono_ms);
        events
    }

    fn record(&mut self, events: &[DroneEvent], mono_ms: u64) {
        self.shared.drones_present.store(self.table.len(), Ordering::Relaxed);
        for e in events {
            // 1) Prova: sempre, qualunque verdetto, snooze o no.
            let r = lock(&self.shared.evidence).append(&LogRow::from_event(e));
            self.shared.check(mono_ms, &format!("log {}", e.kind.as_str()), r);
            log::info!(
                "{} {} trust={} rssi={:?}",
                e.kind.as_str(),
                e.sighting.key,
                e.sighting.verdict,
                e.sighting.rssi
            );
            // 2) Notifica, un record per canale. Lo snooze vale solo per
            //    Telegram; il webhook riceve tutto (filtra chi lo riceve).
            for &ch in &self.channels {
                let Some(rec) = Record::from_event(e, ch) else { continue };
                if ch == Channel::Telegram && lock(&self.shared.snooze).is_snoozed(&e.sighting.key, &e.at) {
                    log::info!("{} snoozed: notification {} skipped (event logged)", e.sighting.key, rec.id);
                    continue;
                }
                let r = lock(&self.shared.outbox).enqueue(rec.clone());
                if self.shared.check(mono_ms, "outbox", r).is_none() {
                    // SD giu': la notifica parte lo stesso, da memoria.
                    self.shared.push_fallback(rec);
                }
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
    /// Avvisi sullo stato della SD consegnati.
    pub alerts: usize,
    pub errors: Vec<String>,
}

const RETRY_SHORT_MS: u64 = 300_000;
const MAX_RETRY_AFTER_S: u64 = 60;

/// WIFI_SERVICE + scheduling delle finestre.
pub struct NetService {
    cfg: Config,
    tg: Option<Telegram>,
    /// Telegram configurato (`tg` viene preso in prestito durante la finestra).
    has_tg: bool,
    webhook: Option<String>,
    shared: Arc<Shared>,
    offset_path: PathBuf,
    offset: u64,
    ntp_next: u64,
    health_next: u64,
    /// Stato SD comunicato all'ultimo ping riuscito (`true` = `/fail`).
    health_reported_failing: bool,
    next_try: u64,
    fail_streak: u32,
    config_id_path: PathBuf,
    config_fp: String,
    /// The current configuration has been announced (or needs no announcement).
    config_announced: bool,
}

/// URL healthchecks.io per segnalare "vivo ma guasto".
pub fn health_fail_url(url: &str) -> String {
    format!("{}/fail", url.trim_end_matches('/'))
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
        // Record di canali tolti dalla configurazione: non partirebbero mai.
        let has_tg = tg.is_some();
        let has_wh = cfg.webhook_url.is_some();
        let r = lock(&shared.outbox).retain_channels(|c| match c {
            Channel::Telegram => has_tg,
            Channel::Webhook => has_wh,
        });
        match r {
            Ok(0) => {}
            Ok(n) => log::warn!("outbox: {n} notifications dropped (their channel is no longer configured)"),
            Err(e) => log::error!("outbox: cannot drop records of unconfigured channels: {e}"),
        }
        NetService {
            cfg: cfg.clone(),
            tg,
            has_tg,
            webhook: cfg.webhook_url.clone(),
            shared,
            offset_path: layout.tg_offset(),
            offset,
            ntp_next: 0,
            health_next: 0,
            health_reported_failing: false,
            next_try: 0,
            fail_streak: 0,
            config_id_path: layout.config_id(),
            config_fp: cfg.fingerprint(),
            config_announced: true,
        }
    }

    /// The configuration differs from the last one announced as online (or
    /// none was ever announced).
    pub fn config_is_new(&self) -> bool {
        match std::fs::read_to_string(&self.config_id_path) {
            Ok(s) => s.trim() != self.config_fp,
            Err(_) => true,
        }
    }

    /// Short form of the configuration fingerprint, for messages.
    pub fn config_id(&self) -> &str {
        &self.config_fp[..8]
    }

    /// Sends `text` once on every channel; when all have it, the fingerprint
    /// is saved so the same configuration is not announced again (a boot
    /// loop does not flood the chat).
    pub fn announce_online(&mut self, text: impl Into<String>) {
        lock(&self.shared.storage).set_online(text);
        self.config_announced = false;
    }

    /// Canali configurati.
    fn channels(&self) -> Vec<Channel> {
        let mut v = Vec::new();
        if self.has_tg {
            v.push(Channel::Telegram);
        }
        if self.webhook.is_some() {
            v.push(Channel::Webhook);
        }
        v
    }

    /// Da segnalare all'healthcheck come guasto: SD in errore, avvio senza
    /// SD, o nessun canale di notifica configurato.
    fn storage_bad(&self) -> bool {
        lock(&self.shared.storage).is_degraded() || self.channels().is_empty()
    }

    /// Serve una finestra adesso?
    pub fn due(&self, now: u64) -> bool {
        if !self.cfg.has_wifi() || now < self.next_try {
            return false;
        }
        let ntp = now >= self.ntp_next;
        let health = self.cfg.healthcheck_url.is_some()
            && (now >= self.health_next || self.storage_bad() != self.health_reported_failing);
        let chans = self.channels();
        let alerts = chans.iter().any(|&c| !lock(&self.shared.storage).pending_alerts(c).is_empty());
        let outbox = !chans.is_empty()
            && (lock(&self.shared.outbox).has_sendable() || !lock(&self.shared.fallback).is_empty() || alerts);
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
                    let purged = lock(&self.shared.snooze).purge(&self.shared.now(mono));
                    self.shared.check(mono, "snooze purge", purged);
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
            let bad = self.storage_bad();
            if now >= self.health_next || bad != self.health_reported_failing {
                // SD guasta: "vivo ma guasto" -> healthchecks.io avvisa anche
                // se Telegram non funziona.
                let target = if bad { health_fail_url(&url) } else { url };
                let ok = matches!(p.http().get(&target), Ok(r) if (200..300).contains(&r.status));
                rep.health_ok = Some(ok);
                self.health_next = now + if ok { self.cfg.healthcheck_every_s() * 1000 } else { RETRY_SHORT_MS };
                if ok {
                    self.health_reported_failing = bad;
                } else {
                    rep.errors.push("healthcheck failed".into());
                }
            }
        }

        // Avvisi SD per primi; 3) getUpdates -> snooze (solo Telegram);
        // 4) flush outbox, canali indipendenti.
        let tg = self.tg.take();
        self.send_alerts(tg.as_ref(), p, &mut rep);
        lock(&self.shared.storage).prune_range(&self.channels());
        if !self.config_announced && lock(&self.shared.storage).online_delivered(&self.channels()) {
            match fsutil::replace(&self.config_id_path, format!("{}\n", self.config_fp).as_bytes()) {
                Ok(()) => self.config_announced = true,
                Err(e) => rep.errors.push(format!("config id not saved: {e}")),
            }
        }
        if let Some(tg) = &tg {
            self.poll_updates(tg, p, &mut rep);
        }
        self.flush(tg.as_ref(), p, &mut rep);
        self.flush_fallback(tg.as_ref(), p, &mut rep);
        self.tg = tg;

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

    fn send_alerts(&mut self, tg: Option<&Telegram>, p: &mut dyn Platform, rep: &mut WindowReport) {
        for ch in self.channels() {
            let alerts = lock(&self.shared.storage).pending_alerts(ch);
            for a in alerts {
                let r = match ch {
                    Channel::Telegram => match tg {
                        Some(tg) => tg.send_message(p.http(), a.text(), None).map(|_| ()).map_err(|e| e.to_string()),
                        None => continue,
                    },
                    Channel::Webhook => match &self.webhook {
                        Some(url) => webhook::post(p.http(), url, &webhook::alert_body(a.kind(), a.text()))
                            .map_err(|e| e.to_string()),
                        None => continue,
                    },
                };
                match r {
                    Ok(()) => {
                        lock(&self.shared.storage).alert_delivered(&a, ch);
                        rep.alerts += 1;
                    }
                    Err(e) => {
                        rep.errors.push(format!("alert {} ({}): {e}", a.kind(), ch.as_str()));
                        break; // questo canale e' giu': gli altri continuano
                    }
                }
            }
        }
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
                    let mono = p.mono_ms();
                    let now = self.shared.now(mono);
                    let r = lock(&self.shared.snooze).snooze(serial, &now, self.cfg.snooze_duration_s);
                    match self.shared.check(mono, "snooze", r) {
                        Some(until) => {
                            rep.snoozed.push(serial.to_string());
                            if let (Some(c), Some(m)) = (cb.chat_id, cb.message_id) {
                                let _ = tg.edit_reply_markup(p.http(), c, m, &telegram::snoozed_keyboard(&until));
                            }
                            format!("Notifications for {serial} snoozed {until}")
                        }
                        None => {
                            rep.errors.push("snooze: SD failing".into());
                            "SD error: snooze not saved".to_string()
                        }
                    }
                }
                _ => String::new(),
            };
            let _ = tg.answer_callback(p.http(), &cb.query_id, &answer);
        }
        if !cbs.is_empty() {
            let r = fsutil::write_u64(&self.offset_path, self.offset);
            if self.shared.check(p.mono_ms(), "offset", r).is_none() {
                rep.errors.push("offset: SD failing".into());
            }
        }
    }

    /// Invia i sotto-messaggi di `rec` da `rec.progress` in poi; `progress`
    /// e' chiamato dopo ogni messaggio riuscito. Gestisce i 429 brevi.
    fn send_record(
        tg: &Telegram,
        p: &mut dyn Platform,
        rec: &Record,
        note: Option<&str>,
        mut progress: impl FnMut(u8),
    ) -> Result<(), TgError> {
        let mut msgs = notify::render(rec);
        if let (Some(n), Some(Part::Text(t))) = (note, msgs.first_mut().map(|m| &mut m.part)) {
            t.push_str("\n\n");
            t.push_str(n);
        }
        let mut i = rec.progress as usize;
        let mut waited = 0;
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
                    progress(i as u8);
                }
                Err(TgError::RetryAfter(s)) if s <= MAX_RETRY_AFTER_S && waited < 3 => {
                    waited += 1;
                    p.sleep_ms(s * 1000);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Consegna un record sul suo canale.
    fn deliver(
        &self,
        tg: Option<&Telegram>,
        p: &mut dyn Platform,
        rec: &Record,
        note: Option<&str>,
        progress: impl FnMut(u8),
    ) -> Result<(), SendError> {
        match rec.channel {
            Channel::Telegram => {
                let tg = tg.ok_or(SendError { permanent: false, message: "Telegram not configured".into() })?;
                Self::send_record(tg, p, rec, note, progress).map_err(SendError::from)
            }
            Channel::Webhook => {
                let url = self
                    .webhook
                    .as_deref()
                    .ok_or(SendError { permanent: false, message: "webhook not configured".into() })?;
                let mut body = webhook::event_body(rec);
                if let Some(n) = note {
                    for k in ["text", "content"] {
                        if let Some(t) = body[k].as_str() {
                            body[k] = format!("{t}\n\n{n}").into();
                        }
                    }
                    body["saved_on_sd"] = false.into();
                }
                webhook::post(p.http(), url, &body).map_err(SendError::from)
            }
        }
    }

    fn flush(&mut self, tg: Option<&Telegram>, p: &mut dyn Platform, rep: &mut WindowReport) {
        // Canali con errore di rete in questa finestra: si salta il resto
        // dei loro record, gli altri canali continuano.
        let mut blocked: u8 = 0;
        let ids = lock(&self.shared.outbox).sendable_ids();
        for id in ids {
            let Some(rec) = lock(&self.shared.outbox).get(&id).cloned() else { continue };
            if blocked & rec.channel.bit() != 0 {
                continue;
            }
            let mono = p.mono_ms();
            let now = self.shared.now(mono);
            if rec.channel == Channel::Telegram && lock(&self.shared.snooze).is_snoozed(&rec.payload.serial, &now) {
                let r = lock(&self.shared.outbox).drop_record(&id);
                self.shared.check(mono, "outbox", r);
                rep.dropped_snoozed += 1;
                continue;
            }
            let r = lock(&self.shared.outbox).mark_sending(&id);
            if self.shared.check(mono, "outbox", r).is_none() {
                rep.errors.push("outbox: SD failing".into());
                return; // SD in errore: inutile proseguire
            }
            let shared = self.shared.clone();
            let result = self.deliver(tg, p, &rec, None, |n| {
                let _ = lock(&shared.outbox).set_progress(&id, n);
            });
            let mono = p.mono_ms();
            match result {
                Ok(()) => {
                    let r = lock(&self.shared.outbox).complete(&id);
                    if self.shared.check(mono, "outbox", r).is_none() {
                        rep.errors.push("outbox: SD failing".into());
                    }
                    rep.sent += 1;
                }
                Err(e) => {
                    let r = lock(&self.shared.outbox).failed(&id, e.permanent);
                    self.shared.check(mono, "outbox", r);
                    rep.errors.push(format!("send {id}: {}", e.message));
                    if !e.permanent {
                        blocked |= rec.channel.bit(); // rete giu' o rate limit lungo: prossima finestra
                    }
                }
            }
        }
    }

    /// Notifiche tenute in RAM perche' l'outbox su SD non era scrivibile.
    fn flush_fallback(&mut self, tg: Option<&Telegram>, p: &mut dyn Platform, rep: &mut WindowReport) {
        const NOTE: &str = "⚠️ Event NOT saved on the SD card (card failing): this notification is the only record.";
        let mut blocked: u8 = 0;
        let queued: Vec<Record> = lock(&self.shared.fallback).iter().cloned().collect();
        for mut rec in queued {
            if blocked & rec.channel.bit() != 0 {
                continue;
            }
            let now = self.shared.now(p.mono_ms());
            if rec.channel == Channel::Telegram && lock(&self.shared.snooze).is_snoozed(&rec.payload.serial, &now) {
                lock(&self.shared.fallback).retain(|r| r.id != rec.id);
                rep.dropped_snoozed += 1;
                continue;
            }
            let mut done = rec.progress;
            let result = self.deliver(tg, p, &rec, Some(NOTE), |n| done = n);
            rec.progress = done;
            let mut q = lock(&self.shared.fallback);
            match result {
                Ok(()) => {
                    q.retain(|r| r.id != rec.id);
                    rep.sent += 1;
                }
                Err(e) => {
                    rep.errors.push(format!("send {} (memory): {}", rec.id, e.message));
                    if e.permanent {
                        rec.permanent_failures += 1;
                    } else {
                        blocked |= rec.channel.bit();
                    }
                    if rec.permanent_failures >= crate::outbox::MAX_PERMANENT_FAILURES {
                        q.retain(|r| r.id != rec.id);
                    } else if let Some(slot) = q.iter_mut().find(|r| r.id == rec.id) {
                        *slot = rec;
                    }
                }
            }
        }
    }
}

/// Errore d'invio su un canale qualsiasi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError {
    /// Ritentare non serve (4xx): conta verso il `FAILED`.
    pub permanent: bool,
    pub message: String,
}

impl From<TgError> for SendError {
    fn from(e: TgError) -> Self {
        SendError { permanent: e.is_permanent(), message: format!("telegram {e}") }
    }
}

impl From<WebhookError> for SendError {
    fn from(e: WebhookError) -> Self {
        SendError { permanent: e.is_permanent(), message: format!("webhook {e}") }
    }
}
