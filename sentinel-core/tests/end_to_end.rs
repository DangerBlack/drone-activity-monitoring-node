//! Catena completa senza hardware: frame reali -> decode/trust -> tabella
//! -> evidence log -> outbox -> finestra Wi-Fi simulata -> Telegram (mock)
//! -> snooze -> riavvio.

mod common;

use std::fs;
use std::path::Path;

use common::{captures, BLE_ADDR};
use sentinel_core::app::{self, Layout, NetService, Pipeline, Platform};
use sentinel_core::config;
use sentinel_core::decode::RawFrame;
use sentinel_core::drone_table::EventKind;
use sentinel_core::telegram::{Http, HttpResponse, Telegram};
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
    next_msg_id: i64,
    /// Rispondi 429 alla prossima send.
    rate_limit_once: bool,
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
            next_msg_id: 100,
            rate_limit_once: false,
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
        assert!(url.starts_with("https://api.telegram.org/botTKN/"));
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
        assert_eq!(url, "https://hc-ping.com/abc");
        self.health_pings += 1;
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
    assert!(text.contains("1596F3507452") && text.contains("PLAUSIBLE") && text.contains("ID evento: 1596F3507452@"));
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
    let msgs = sentinel_core::notify::render(&rec);
    let sentinel_core::notify::Part::Text(text) = &msgs[0].part else { panic!() };
    assert!(text.contains("🚨") && text.contains("Firma spoofer nota: jjshoots/RemoteIDSpoofer"), "{text}");
    assert!(text.contains("nessun Basic ID"));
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
