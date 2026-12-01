//! Catena completa senza hardware: frame reali -> decode/trust -> tabella
//! -> evidence log -> outbox -> finestra Wi-Fi simulata -> Telegram (mock)
//! -> snooze -> riavvio.

mod common;

use std::fs;
use std::path::Path;

use common::{captures, BLE_ADDR};
use damn_core::app::{self, Layout, NetService, Pipeline, Platform};
use damn_core::config;
use damn_core::decode::RawFrame;
use damn_core::drone_table::EventKind;
use damn_core::storage;
use damn_core::telegram::{Http, HttpResponse, Telegram};
use serde_json::{json, Value};

const UNIX_BASE_MS: u64 = 1_795_950_000_000; // 2026-11-29T11:00:00Z

/// Piattaforma finta: tempo manuale, Wi-Fi sempre ok, Telegram registrato.
struct Mock {
    now: u64,
    calls: Vec<(String, Value)>,
    /// Risposte a getUpdates, una per chiamata.
    updates: Vec<Value>,
    wifi_ok: bool,
    connects: usize,
    health_pings: usize,
    /// URL dei ping healthcheck, in ordine.
    health_urls: Vec<String>,
    next_msg_id: i64,
    /// Rispondi 429 alla prossima send.
    rate_limit_once: bool,
    /// Corpi JSON ricevuti dal webhook.
    hooks: Vec<Value>,
    /// Stato HTTP risposto dal webhook.
    hook_status: u16,
    /// Telegram irraggiungibile (errore di rete).
    tg_down: bool,
}

impl Mock {
    fn new() -> Self {
        Mock {
            now: 0,
            calls: vec![],
            updates: vec![],
            wifi_ok: true,
            connects: 0,
            health_pings: 0,
            health_urls: vec![],
            next_msg_id: 100,
            rate_limit_once: false,
            hooks: vec![],
            hook_status: 200,
            tg_down: false,
        }
    }
    fn methods(&self) -> Vec<&str> {
        self.calls.iter().map(|(m, _)| m.as_str()).collect()
    }
    fn sends(&self) -> Vec<&(String, Value)> {
        self.calls.iter().filter(|(m, _)| m.starts_with("send")).collect()
    }
}

impl Http for Mock {
    fn post_json(&mut self, url: &str, body: &str) -> Result<HttpResponse, String> {
        if url == HOOK {
            self.hooks.push(serde_json::from_str(body).unwrap());
            return Ok(HttpResponse { status: self.hook_status, body: String::new() });
        }
        assert!(url.starts_with("https://api.telegram.org/botTKN/"), "{url}");
        if self.tg_down {
            return Err("connection reset".into());
        }
        let method = url.rsplit('/').next().unwrap().to_string();
        let body: Value = serde_json::from_str(body).unwrap();
        self.calls.push((method.clone(), body));
        let ok =
            |result: Value| Ok(HttpResponse { status: 200, body: json!({"ok": true, "result": result}).to_string() });
        match method.as_str() {
            "getUpdates" => ok(if self.updates.is_empty() { json!([]) } else { self.updates.remove(0) }),
            "sendMessage" | "sendLocation" => {
                if self.rate_limit_once {
                    self.rate_limit_once = false;
                    return Ok(HttpResponse {
                        status: 429,
                        body: r#"{"ok":false,"error_code":429,"description":"Too Many Requests","parameters":{"retry_after":2}}"#.into(),
                    });
                }
                self.next_msg_id += 1;
                ok(json!({"message_id": self.next_msg_id}))
            }
            _ => ok(json!(true)),
        }
    }
    fn get(&mut self, url: &str) -> Result<HttpResponse, String> {
        assert!(url == "https://hc-ping.com/abc" || url == "https://hc-ping.com/abc/fail", "{url}");
        self.health_pings += 1;
        self.health_urls.push(url.to_string());
        Ok(HttpResponse { status: 200, body: "OK".into() })
    }
}

impl Platform for Mock {
    fn mono_ms(&self) -> u64 {
        self.now
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.now += ms;
    }
    fn wifi_connect(&mut self) -> Result<(), String> {
        self.connects += 1;
        if self.wifi_ok {
            Ok(())
        } else {
            Err("AP non trovato".into())
        }
    }
    fn wifi_disconnect(&mut self) {}
    fn ntp_sync(&mut self) -> Result<u64, String> {
        Ok(UNIX_BASE_MS + self.now)
    }
    fn http(&mut self) -> &mut dyn Http {
        self
    }
}

const HOOK: &str = "https://n8n.example/webhook/s3cr3t";

const CFG: &str = "wifi_ssid=Casa\nwifi_password=x\ntelegram_token=TKN\ntelegram_chat=42\n\
                   healthcheck_url=https://hc-ping.com/abc\ndisappear_timeout_s=120\ntrack_interval_s=3\n";

fn read_logs(dir: &Path) -> Vec<String> {
    let mut files: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    files.iter().flat_map(|p| fs::read_to_string(p).unwrap().lines().map(str::to_string).collect::<Vec<_>>()).collect()
}

/// Il drone BT4 di Mattbusel per `secs` secondi a partire da `start_ms`.
fn fly(pipe: &mut Pipeline, start_ms: u64, secs: u64) -> Vec<EventKind> {
    let mut kinds = vec![];
    for round in 0..(secs * 5) {
        for (i, f) in captures::ADV_FRAMES.iter().enumerate() {
            let t = start_ms + round * 200 + i as u64 * 50;
            let raw = RawFrame::Ble { addr: BLE_ADDR, adv: f.to_vec(), rssi: Some(-68) };
            kinds.extend(pipe.on_frame(&raw, t).into_iter().map(|e| e.kind));
        }
    }
    kinds
}

#[test]
fn full_chain_with_snooze_and_reboot() {
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), CFG).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, warns) = config::load(&layout.config());
    assert!(warns.is_empty(), "{warns:?}");

    // --- boot ---
    let (shared, notes) = app::boot(&layout, &cfg, 0).unwrap();
    assert!(notes[0].contains("boot #1"));
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    let mut p = Mock::new();

    // COLD_START_SYNC: NTP + healthcheck, outbox vuota.
    p.now = 1_000;
    assert!(net.due(p.now));
    let rep = net.run_window(&mut p);
    assert!(rep.ntp.unwrap().first && rep.errors.is_empty(), "{rep:?}");
    assert_eq!(p.health_pings, 1);
    assert!(!net.due(p.now + 1), "niente da fare finche' non c'e' un drone");

    // --- un drone sorvola per 10 s ---
    let kinds = fly(&mut pipe, 10_000, 10);
    assert_eq!(kinds[0], EventKind::Appear);
    assert!(kinds[1..].iter().all(|k| *k == EventKind::Track));
    // 1 APPEAR + 1 TRACK immediato per cambio verdetto + 3 TRACK throttled
    // a 3 s. Il cambio: il frame System di fixture ha timestamp 0 (vietato
    // in F3411-22a); ripetuto, il trust engine passa a SUSPICIOUS
    // (`system_clock_drift`). Il cambio di verdetto si logga subito.
    assert_eq!(kinds.len(), 1 + 1 + 3);

    // Prima log + outbox, poi invio: la prova c'e' gia' prima della rete.
    let logs = read_logs(&layout.logs());
    let appear = logs.iter().find(|l| l.contains(",APPEAR,")).expect("riga APPEAR");
    assert!(appear.contains(",SYNCED,APPEAR,1596F3507452,PLAUSIBLE,"), "{appear}");
    // APPEAR emesso quando il record ha posizione drone + pilota (3° frame
    // BT4): coordinate presenti, non vuote.
    let f: Vec<&str> = appear.split(',').collect();
    assert!(!f[5].is_empty() && !f[8].is_empty(), "drone_lat/pilot_lat: {appear}");
    assert!(logs.iter().any(|l| l.contains(",TRACK,") && l.contains("FIN87astrdge12k8")));
    let change = logs.iter().find(|l| l.contains("trust plausible -> suspicious")).expect("cambio verdetto loggato");
    assert!(change.contains(",TRACK,1596F3507452,SUSPICIOUS,") && change.contains("system_clock_drift"), "{change}");
    assert_eq!(app::lock(&shared.outbox).len(), 1);

    // --- finestra di servizio: invio con un 429 nel mezzo ---
    p.now = 21_000;
    p.rate_limit_once = true;
    assert!(net.due(p.now));
    let rep = net.run_window(&mut p);
    assert_eq!(rep.sent, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "il 429 e' gestito attendendo: {rep:?}");
    assert_eq!(p.now, 23_000, "attesi i 2 s di retry_after");
    let sends = p.sends();
    let kinds: Vec<&str> = sends.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(kinds, ["sendMessage", "sendMessage", "sendLocation", "sendLocation"]); // 1° = 429
    let text = sends[1].1["text"].as_str().unwrap();
    assert!(text.contains("1596F3507452") && text.contains("PLAUSIBLE") && text.contains("Event ID: 1596F3507452@"));
    assert!(text.contains("RSSI: -68 dBm"));
    assert!(sends[1].1.get("reply_markup").is_none());
    assert_eq!(sends[3].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"], "snooze:1596F3507452");
    assert!(app::lock(&shared.outbox).is_empty());

    // --- il drone se ne va -> DEPART dopo 120 s di silenzio ---
    let mut departed = vec![];
    for t in (20_000..=150_000).step_by(1_000) {
        departed.extend(pipe.tick(t));
    }
    assert_eq!(departed.len(), 1);
    assert_eq!(departed[0].kind, EventKind::Depart);

    // --- l'utente preme Snooze; la finestra successiva lo legge PRIMA del flush ---
    p.updates.push(json!([{
        "update_id": 500,
        "callback_query": {"id": "q1", "data": "snooze:1596F3507452",
                           "message": {"message_id": 104, "chat": {"id": 42}}}
    }]));
    p.calls.clear();
    p.now = 151_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.snoozed, vec!["1596F3507452"]);
    assert_eq!(rep.dropped_snoozed, 1, "il DEPART in coda non viene inviato: {rep:?}");
    assert_eq!(p.methods(), ["getUpdates", "editMessageReplyMarkup", "answerCallbackQuery"]);
    assert_eq!(fs::read_to_string(layout.tg_offset()).unwrap().trim(), "501");

    // --- rientro durante lo snooze: loggato, NON notificato ---
    let kinds = fly(&mut pipe, 200_000, 2);
    assert_eq!(kinds[0], EventKind::Appear);
    assert!(app::lock(&shared.outbox).is_empty());
    let logs = read_logs(&layout.logs());
    assert_eq!(logs.iter().filter(|l| l.contains(",APPEAR,")).count(), 2);
    assert_eq!(logs.iter().filter(|l| l.contains(",DEPART,")).count(), 1);

    // --- riavvio: boot id nuovo, snooze e offset persistiti ---
    drop((pipe, net, shared));
    let (shared, notes) = app::boot(&layout, &cfg, 0).unwrap();
    assert!(notes[0].contains("boot #2"));
    let net = NetService::new(&cfg, &layout, shared.clone());
    assert!(net.due(0), "NTP dovuto al boot");
    let mut p2 = Mock::new();
    let mut net = net;
    p2.now = 500;
    net.run_window(&mut p2);
    assert_eq!(p2.calls[0].1["offset"], 501);
    let now = shared.now(1_000);
    assert!(app::lock(&shared.snooze).is_snoozed("1596F3507452", &now));

    // Ogni riga di log ha il campo trust e il flag di sync.
    let logs = read_logs(&layout.logs());
    for l in logs.iter().filter(|l| l.contains(",APPEAR,") || l.contains(",TRACK,") || l.contains(",DEPART,")) {
        assert!(l.contains(",PLAUSIBLE,") || l.contains(",SUSPICIOUS,"), "{l}");
        assert!(l.contains(",SYNCED,"), "{l}");
    }
    assert!(logs.iter().any(|l| l.contains(",BOOT,") && l.contains("UNSYNCED")));
    assert!(logs.iter().any(|l| l.contains(",CLOCK,") && l.contains("ntp first=true")));
}

#[test]
fn spoofed_drone_is_logged_and_notified_with_verdict() {
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), CFG).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config());
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());

    // Il pcap ha l'orologio della cattura (2023): sincronizziamo il device
    // su quell'epoca, come se NTP l'avesse detto.
    let frames = common::pcap_frames("spoof/jjshoots_esp8266_beacon_1drone.pcap");
    let t0 = frames[0].0;
    app::lock(&shared.clock).sync(0, t0);
    for (ms, raw) in &frames {
        pipe.on_frame(raw, ms - t0);
    }

    let logs = read_logs(&layout.logs());
    let spoof_rows: Vec<_> = logs.iter().filter(|l| l.contains(",SPOOFED,")).collect();
    assert!(!spoof_rows.is_empty(), "uno spoof sopra casa e' un fatto da documentare");
    assert!(spoof_rows.iter().any(|l| l.contains("jjshoots/RemoteIDSpoofer")));

    // Il verdetto non cambia la decisione di notificare.
    let ob = app::lock(&shared.outbox);
    assert_eq!(ob.len(), 1);
    let id = ob.sendable_ids().remove(0);
    let rec = ob.get(&id).unwrap().clone();
    drop(ob);
    let msgs = damn_core::notify::render(&rec);
    let damn_core::notify::Part::Text(text) = &msgs[0].part else { panic!() };
    assert!(text.contains("🚨") && text.contains("Known spoofer signature: jjshoots/RemoteIDSpoofer"), "{text}");
    assert!(text.contains("no Basic ID"));
}

#[test]
fn offline_mode_logs_but_never_connects_and_wifi_failure_backs_off() {
    let sd = tempfile::tempdir().unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config()); // nessun config.txt
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let net = NetService::new(&cfg, &layout, shared.clone());
    fly(&mut pipe, 0, 1);
    assert!(!net.due(10_000), "offline: mai connettersi");
    assert!(read_logs(&layout.logs()).iter().any(|l| l.contains(",UNSYNCED,APPEAR,")));

    // Con Wi-Fi configurato ma AP irraggiungibile: backoff, non martellare.
    let cfg2 = config::parse(CFG).0;
    let mut net = NetService::with_telegram(&cfg2, &layout, shared, Some(Telegram::new("TKN", "42")));
    let mut p = Mock::new();
    p.wifi_ok = false;
    p.now = 5_000;
    let rep = net.run_window(&mut p);
    assert!(!rep.connected);
    assert!(!net.due(5_000 + 29_000));
    assert!(net.due(5_000 + 30_000));
}

/// La SD smette di funzionare a meta' di un sorvolo e poi torna.
#[test]
fn sd_failure_is_detected_alerted_and_recovered() {
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), CFG).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config());
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    let mut p = Mock::new();
    p.now = 1_000;
    net.run_window(&mut p);
    assert_eq!(p.health_urls, ["https://hc-ping.com/abc"]);

    // --- la scheda "sparisce": nessuna cartella e' piu' scrivibile ---
    for d in [layout.logs(), layout.outbox(), layout.state()] {
        fs::remove_dir_all(d).unwrap();
    }
    let kinds = fly(&mut pipe, 10_000, 10);
    assert_eq!(kinds[0], EventKind::Appear, "la cattura continua");
    assert!(app::lock(&shared.storage).is_failing());
    assert_eq!(app::lock(&shared.fallback).len(), 1, "APPEAR tenuto in memoria");
    assert!(app::lock(&shared.outbox).is_empty());

    // --- finestra: avviso diretto, /fail, notifica da memoria ---
    p.now = 21_000;
    p.calls.clear();
    assert!(net.due(p.now));
    let rep = net.run_window(&mut p);
    assert_eq!((rep.alerts, rep.sent), (1, 1), "{rep:?}");
    assert_eq!(p.health_urls.last().unwrap(), "https://hc-ping.com/abc/fail", "segnalato subito, fuori intervallo");
    let sends = p.sends();
    let first = sends[0].1["text"].as_str().unwrap();
    assert!(first.contains("SD card failing"), "avviso per primo: {first}");
    let appear = sends[1].1["text"].as_str().unwrap();
    assert!(appear.contains("1596F3507452") && appear.contains("NOT saved on the SD card"), "{appear}");
    assert_eq!(sends.len(), 4, "avviso + testo + 2 posizioni");
    assert!(app::lock(&shared.fallback).is_empty());
    p.calls.clear();
    net.run_window(&mut p);
    assert!(p.sends().is_empty(), "un solo avviso per guasto");

    // Guasto lungo -> il firmware riavvia per reinizializzare la scheda.
    assert!(app::lock(&shared.storage).restart_due(10_000 + storage::RESTART_AFTER_MS + 1_000));

    // --- la scheda torna: la prossima scrittura vera (TRACK) se ne accorge ---
    for d in [layout.logs(), layout.outbox(), layout.state()] {
        fs::create_dir_all(d).unwrap();
    }
    fly(&mut pipe, 199_000, 1);
    assert!(!app::lock(&shared.storage).is_failing());
    let logs = read_logs(&layout.logs());
    let row = logs.iter().find(|l| l.contains(",STORAGE,")).expect("guasto documentato nel log");
    assert!(row.contains("storage recovered") && row.contains("lost_writes="), "{row}");

    p.now = 200_500;
    p.calls.clear();
    assert!(net.due(p.now), "avviso di ripristino + healthcheck di nuovo ok");
    let rep = net.run_window(&mut p);
    assert_eq!(rep.alerts, 1);
    assert!(p.sends()[0].1["text"].as_str().unwrap().contains("writable again"));
    assert_eq!(p.health_urls.last().unwrap(), "https://hc-ping.com/abc");
}

/// Avvio senza SD sulla memoria interna, poi la SD torna: le prove e le
/// notifiche pendenti vengono riportate sulla SD.
#[test]
fn internal_fallback_is_adopted_when_the_card_returns() {
    let sd = tempfile::tempdir().unwrap();
    let flash = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), CFG).unwrap();
    let primary = Layout::new(sd.path());
    let fallback = Layout::new(flash.path());

    let (cfg, _) = config::load(&primary.config());
    let (shared, _) = app::boot(&primary, &cfg, 0).unwrap();
    app::mirror_to_fallback(&primary, &fallback).unwrap();
    drop(shared);
    assert_eq!(fs::read_to_string(fallback.config()).unwrap(), CFG);

    // --- riavvio senza SD: config e boot id dalla memoria interna ---
    let (cfg2, _) = config::load(&fallback.config());
    assert!(cfg2.has_telegram());
    let (shared, notes) = app::boot(&fallback, &cfg2, 0).unwrap();
    assert!(notes[0].contains("boot #2"));
    app::lock(&shared.storage).set_degraded("No SD card");
    let net = NetService::new(&cfg2, &fallback, shared.clone());
    let mut pipe = Pipeline::new(&cfg2, shared.clone());
    fly(&mut pipe, 1_000, 5);
    assert_eq!(app::lock(&shared.outbox).len(), 1, "prove e coda sulla memoria interna");
    let mut p = Mock::new();
    p.now = 2_000;
    let mut net = net;
    p.wifi_ok = false; // rete giu': la notifica resta in coda
    net.run_window(&mut p);
    // Rete di nuovo su: avviso inviato, ma senza SD l'healthcheck resta /fail.
    p.wifi_ok = true;
    p.now = 200_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.alerts, 1);
    assert!(p.sends()[0].1["text"].as_str().unwrap().contains("No SD card"));
    assert!(p.health_urls.iter().all(|u| u.ends_with("/fail")), "{:?}", p.health_urls);
    assert_eq!(app::lock(&shared.outbox).len(), 0, "inviata dalla memoria interna");
    pipe.tick(200_000); // DEPART: accodato sulla memoria interna
    drop((pipe, net, shared));

    // --- la SD torna ---
    let got = app::adopt_fallback(&fallback, &primary).unwrap();
    assert_eq!(got.notifications, 1);
    assert!(got.log_files >= 1);
    assert_eq!(fs::read_dir(fallback.logs()).unwrap().count(), 0);
    assert!(!fallback.outbox().exists());
    let adopted = read_logs(&primary.logs().join(app::ADOPTED_LOGS));
    assert!(adopted.iter().any(|l| l.contains(",APPEAR,1596F3507452,")));
    let (shared, notes) = app::boot(&primary, &cfg, 0).unwrap();
    assert!(notes[0].contains("boot #3"), "event_id unici: {notes:?}");
    assert_eq!(app::lock(&shared.outbox).len(), 1, "notifica riaccodata sulla SD");

    // Una seconda adozione non sovrascrive i file gia' adottati.
    fs::create_dir_all(fallback.logs()).unwrap();
    let before = fs::read_dir(primary.logs().join(app::ADOPTED_LOGS)).unwrap().count();
    let name = fs::read_dir(primary.logs().join(app::ADOPTED_LOGS)).unwrap().next().unwrap().unwrap().file_name();
    fs::write(fallback.logs().join(&name), "x\n").unwrap();
    app::adopt_fallback(&fallback, &primary).unwrap();
    assert_eq!(fs::read_dir(primary.logs().join(app::ADOPTED_LOGS)).unwrap().count(), before + 1);
}

/// Telegram e webhook: canali indipendenti; lo snooze vale solo per Telegram.
#[test]
fn webhook_and_telegram_are_independent() {
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), format!("{CFG}webhook_url={HOOK}\n")).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, warns) = config::load(&layout.config());
    assert!(warns.is_empty(), "{warns:?}");
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    let mut p = Mock::new();
    p.now = 1_000;
    net.run_window(&mut p);

    fly(&mut pipe, 10_000, 10);
    assert_eq!(app::lock(&shared.outbox).len(), 2, "un APPEAR per canale");

    // --- webhook giu' (500): Telegram consegna lo stesso ---
    p.hook_status = 500;
    p.now = 21_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.sent, 1, "{rep:?}");
    assert!(rep.errors.iter().any(|e| e.contains("webhook HTTP 500")), "{rep:?}");
    assert!(rep.errors.iter().all(|e| !e.contains("s3cr3t")), "URL mai negli errori");
    assert_eq!(p.sends().len(), 3, "testo + 2 posizioni");
    assert_eq!(app::lock(&shared.outbox).sendable_ids().len(), 1);

    // --- webhook di nuovo su: consegna solo il webhook, niente doppioni ---
    p.hook_status = 200;
    p.calls.clear();
    p.now = 200_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.sent, 1, "{rep:?}");
    assert!(p.sends().is_empty(), "Telegram aveva gia' consegnato");
    let h = p.hooks.last().unwrap();
    assert_eq!(h["source"], "damn");
    assert_eq!(h["type"], "APPEAR");
    assert_eq!(h["payload"]["serial"], "1596F3507452");
    assert!(h["event_id"].as_str().unwrap().starts_with("1596F3507452@"));
    let text = h["text"].as_str().unwrap();
    assert_eq!(h["content"], h["text"], "Slack (text) e Discord (content)");
    assert!(text.contains("Drone position:") && text.contains("openstreetmap.org"), "{text}");
    assert!(!text.contains("Next:"), "nessun riferimento a messaggi Telegram successivi: {text}");
    assert!(h["maps"]["drone"].as_str().unwrap().starts_with("https://www.openstreetmap.org/"));
    assert!(app::lock(&shared.outbox).is_empty());

    // --- snooze su Telegram: il DEPART va comunque al webhook ---
    p.updates.push(json!([{
        "update_id": 7,
        "callback_query": {"id": "q", "data": "snooze:1596F3507452", "message": {"message_id": 1, "chat": {"id": 42}}}
    }]));
    p.now = 201_000;
    net.run_window(&mut p);
    for t in (202_000..=330_000).step_by(1_000) {
        pipe.tick(t);
    }
    p.calls.clear();
    p.now = 331_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.dropped_snoozed, 0, "il record Telegram del DEPART non e' mai stato creato: {rep:?}");
    assert!(p.sends().is_empty());
    assert_eq!(p.hooks.last().unwrap()["type"], "DEPART");

    // --- e al contrario: Telegram giu', il webhook consegna ---
    let hooks_before = p.hooks.len();
    p.tg_down = true;
    fly(&mut pipe, 400_000, 4); // nuovo APPEAR (ancora in snooze su Telegram)
    p.now = 410_000;
    let rep = net.run_window(&mut p);
    assert!(rep.errors.iter().any(|e| e.starts_with("getUpdates")), "{rep:?}");
    assert!(p.hooks.len() > hooks_before, "webhook consegnato con Telegram giu'");
}

#[test]
fn webhook_only_and_no_channel_at_all() {
    // Solo webhook: Telegram mai chiamato (neanche getUpdates).
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), format!("wifi_ssid=Casa\nwebhook_url={HOOK}\n")).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config());
    assert_eq!(cfg.mode(), config::Mode::Full);
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    let mut p = Mock::new();
    fly(&mut pipe, 10_000, 5);
    p.now = 20_000;
    let rep = net.run_window(&mut p);
    assert_eq!(rep.sent, 1, "{rep:?}");
    assert!(p.calls.is_empty(), "nessuna chiamata Telegram: {:?}", p.methods());
    assert_eq!(p.hooks[0]["type"], "APPEAR");

    // Nessun canale: errore di configurazione, si logga, healthcheck /fail.
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), "wifi_ssid=Casa\nhealthcheck_url=https://hc-ping.com/abc\n").unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, warns) = config::load(&layout.config());
    assert_eq!(cfg.mode(), config::Mode::NoNotifier);
    assert!(warns.iter().any(|w| w.message.starts_with("ERROR:")));
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut pipe = Pipeline::new(&cfg, shared.clone());
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    fly(&mut pipe, 10_000, 5);
    assert!(read_logs(&layout.logs()).iter().any(|l| l.contains(",APPEAR,")), "la prova si scrive comunque");
    assert!(app::lock(&shared.outbox).is_empty());
    let mut p = Mock::new();
    p.now = 20_000;
    net.run_window(&mut p);
    assert_eq!(p.health_urls, ["https://hc-ping.com/abc/fail"]);
}

#[test]
fn online_notice_once_per_configuration() {
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), format!("{CFG}webhook_url={HOOK}\n")).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config());
    let boot = |p: &mut Mock| {
        let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
        let mut net = NetService::new(&cfg, &layout, shared);
        let new = net.config_is_new();
        if new {
            let text = damn_core::notify::online_text(&cfg, "0.1.0", 1, "SD card", net.config_id());
            net.announce_online(text);
        }
        let rep = net.run_window(p);
        (new, rep)
    };

    // First boot, Telegram down: the webhook gets it, the id is NOT saved.
    let mut p = Mock::new();
    p.tg_down = true;
    p.now = 1_000;
    let (new, _) = boot(&mut p);
    assert!(new);
    assert_eq!(p.hooks.iter().filter(|h| h["alert"] == "online").count(), 1);
    assert!(!layout.config_id().exists(), "not all channels had it");

    // Reboot with Telegram up: announced again, now on both, id saved.
    p.tg_down = false;
    p.now = 2_000;
    let (new, _) = boot(&mut p);
    assert!(new, "previous announcement was incomplete");
    let tg = p.sends();
    assert!(tg.iter().any(|(_, b)| b["text"].as_str().unwrap_or("").contains("D.A.M.N. online")), "{tg:?}");
    assert!(layout.config_id().exists());

    // Boot loop with the same configuration: silence.
    for i in 0..5 {
        p.calls.clear();
        let hooks = p.hooks.len();
        p.now = 3_000 + i;
        let (new, _) = boot(&mut p);
        assert!(!new);
        assert!(p.sends().is_empty());
        assert_eq!(p.hooks.len(), hooks);
    }

    // Changed setting -> new fingerprint -> announced again.
    let mut cfg2 = cfg.clone();
    cfg2.disappear_timeout_s = 90;
    assert_ne!(cfg.fingerprint(), cfg2.fingerprint());
    let (shared, _) = app::boot(&layout, &cfg2, 0).unwrap();
    assert!(NetService::new(&cfg2, &layout, shared).config_is_new());
}

#[test]
fn range_test_spot_is_logged_and_notified_once() {
    use damn_core::range::{Radio, RangeMonitor};
    let sd = tempfile::tempdir().unwrap();
    fs::write(sd.path().join("config.txt"), format!("{CFG}webhook_url={HOOK}\n")).unwrap();
    let layout = Layout::new(sd.path());
    let (cfg, _) = config::load(&layout.config());
    let (shared, _) = app::boot(&layout, &cfg, 0).unwrap();
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    let mut p = Mock::new();
    p.now = 1_000;
    net.run_window(&mut p);
    p.calls.clear();

    let mut m = RangeMonitor::new();
    m.on_probe(4, Radio::Ble, Some(-83), 5_000);
    m.on_probe(4, Radio::LongRange, Some(-77), 6_000);
    for r in m.tick(15_000) {
        shared.range_report(shared.now(15_000), &r);
    }
    assert!(net.due(16_000), "a pending report opens a service window");
    p.now = 16_000;
    let rep = net.run_window(&mut p);
    assert!(rep.errors.is_empty(), "{rep:?}");
    let tg: Vec<_> = p.sends().into_iter().filter(|(_, b)| b["text"].as_str().unwrap_or("").contains("Range test - spot 4")).collect();
    assert_eq!(tg.len(), 1);
    assert_eq!(p.hooks.iter().filter(|h| h["alert"] == "range").count(), 1);
    assert!(read_logs(&layout.logs()).iter().any(|l| l.contains("RANGE") && l.contains("spot=4 ble=-83dBm/1 coded=-77dBm/1 wifi=none")));

    // next window: nothing sent again
    p.calls.clear();
    let hooks = p.hooks.len();
    p.now = 200_000;
    net.run_window(&mut p);
    assert!(p.sends().is_empty());
    assert_eq!(p.hooks.len(), hooks);
}
