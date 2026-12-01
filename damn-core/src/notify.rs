//! Record dell'outbox -> sequenza di messaggi Telegram (CLAUDE.md §9).
//!
//! APPEAR: 1) testo (serial, trust, quota, velocita', ora+sync, RSSI,
//! event_id), 2) posizione drone, 3) posizione pilota/decollo. Il bottone
//! Snooze va sull'ultimo messaggio della sequenza, cosi' resta in fondo alla
//! chat. Posizioni assenti nel pacchetto -> messaggio saltato (e il testo lo
//! dice), mai inventate.
//!
//! DEPART: un testo con durata della presenza e ora di uscita.

use crate::clock::human_duration;
use crate::outbox::{NotifyKind, Payload, Record};

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Location(f64, f64),
}

/// Messaggio + se porta la tastiera snooze.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub part: Part,
    pub snooze_button: bool,
}

fn trust_badge(v: &str) -> &'static str {
    match v {
        "AUTHENTICATED" => "✅",
        "PLAUSIBLE" => "ℹ️",
        "SUSPICIOUS" => "⚠️",
        "SPOOFED" => "🚨",
        _ => "❔",
    }
}

fn trust_line(p: &Payload) -> String {
    let mut s = format!("Trust: {} {} (score {:.2})", trust_badge(&p.trust), p.trust, p.score);
    if !p.reasons.is_empty() {
        s.push_str(&format!("\nReasons: {}", p.reasons.replace('|', ", ")));
    }
    if let Some(sp) = &p.spoofer {
        s.push_str(&format!("\nKnown spoofer signature: {sp}"));
    }
    s
}

fn serial_line(p: &Payload) -> String {
    if p.id_known {
        format!("Serial: {}", p.serial)
    } else {
        format!("Serial: (no Basic ID transmitted) {}", p.serial)
    }
}

fn opt_f(v: Option<f64>, unit: &str) -> String {
    v.map(|x| format!("{x:.1} {unit}")).unwrap_or_else(|| "n/a".into())
}

fn pilot_label(kind: Option<&str>) -> &'static str {
    match kind {
        Some("live") => "pilot (live position)",
        Some("takeoff") => "take-off point",
        Some("fixed") => "pilot (declared position)",
        _ => "pilot",
    }
}

/// Link a una mappa per una posizione.
pub fn map_link(lat: f64, lon: f64) -> String {
    format!("https://www.openstreetmap.org/?mlat={lat:.6}&mlon={lon:.6}#map=17/{lat:.6}/{lon:.6}")
}

/// Testo d'ingresso. `inline_positions`: posizioni come coordinate + link
/// nel testo (webhook) invece di "Next: ..." seguiti da sendLocation
/// (Telegram).
pub fn appear_text(p: &Payload, event_id: &str, inline_positions: bool) -> String {
    let mut t = String::from("🚁 DRONE DETECTED\n");
    t.push_str(&serial_line(p));
    t.push('\n');
    t.push_str(&trust_line(p));
    t.push('\n');
    let height = p.height_m.map(|h| format!(" (h {h:.1} m)")).unwrap_or_default();
    t.push_str(&format!("Altitude: {}{height}\n", opt_f(p.alt_m, "m")));
    t.push_str(&format!("Speed: {}\n", opt_f(p.speed_mps, "m/s")));
    t.push_str(&format!("Time: {} [{}]\n", p.time, if p.synced { "SYNCED" } else { "UNSYNCED" }));
    let rssi = p.rssi.map(|r| format!("{r} dBm")).unwrap_or_else(|| "n/a".into());
    t.push_str(&format!("RSSI: {rssi} · via {}\n", p.transport));
    if let Some(m) = &p.model {
        t.push_str(&format!("Model: {m}\n"));
    }
    if let Some(o) = &p.operator_id {
        t.push_str(&format!("Operator: {o}\n"));
    }
    match (p.drone_lat, p.drone_lon) {
        (Some(la), Some(lo)) if inline_positions => {
            t.push_str(&format!("Drone position: {la:.6}, {lo:.6} {}\n", map_link(la, lo)))
        }
        (Some(_), Some(_)) => t.push_str("Next: drone position\n"),
        _ => t.push_str("Drone position: not transmitted\n"),
    }
    let pilot = pilot_label(p.pilot_kind.as_deref());
    match (p.pilot_lat, p.pilot_lon) {
        (Some(la), Some(lo)) if inline_positions => {
            let mut label = pilot.to_string();
            if let Some(c) = label.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            t.push_str(&format!("{label}: {la:.6}, {lo:.6} {}\n", map_link(la, lo)))
        }
        (Some(_), Some(_)) => t.push_str(&format!("Next: {pilot}\n")),
        _ => t.push_str("Pilot/take-off position: not transmitted\n"),
    }
    t.push_str(&format!("Event ID: {event_id}"));
    t
}

pub fn depart_text(p: &Payload, event_id: &str) -> String {
    let mut t = String::from("🛫 DRONE LEFT\n");
    t.push_str(&serial_line(p));
    t.push('\n');
    t.push_str(&format!("Last signal: {}\n", p.last_seen));
    t.push_str(&format!("Time present: {}\n", human_duration(p.duration_s)));
    t.push_str(&format!("Final trust: {} {}", trust_badge(&p.trust), p.trust));
    if p.trust_worst != p.trust {
        t.push_str(&format!(" (worst while present: {} {})", trust_badge(&p.trust_worst), p.trust_worst));
    }
    t.push('\n');
    t.push_str(&format!("Event ID: {event_id}"));
    t
}

/// Testo unico di un record, posizioni comprese (webhook).
pub fn plain_text(r: &Record) -> String {
    match r.kind {
        NotifyKind::Appear => appear_text(&r.payload, &r.event_id, true),
        NotifyKind::Depart => depart_text(&r.payload, &r.event_id),
    }
}

/// Sequenza completa dei messaggi di un record (Telegram).
pub fn render(r: &Record) -> Vec<Message> {
    let p = &r.payload;
    match r.kind {
        NotifyKind::Depart => vec![Message { part: Part::Text(depart_text(p, &r.event_id)), snooze_button: false }],
        NotifyKind::Appear => {
            let mut parts = vec![Part::Text(appear_text(p, &r.event_id, false))];
            if let (Some(la), Some(lo)) = (p.drone_lat, p.drone_lon) {
                parts.push(Part::Location(la, lo));
            }
            if let (Some(la), Some(lo)) = (p.pilot_lat, p.pilot_lon) {
                parts.push(Part::Location(la, lo));
            }
            let n = parts.len();
            parts.into_iter().enumerate().map(|(i, part)| Message { part, snooze_button: i + 1 == n }).collect()
        }
    }
}

/// "Online" notice sent once per configuration (see
/// [`crate::app::NetService::announce_online`]).
pub fn online_text(cfg: &crate::config::Config, firmware: &str, boot: u64, storage: &str, config_id: &str) -> String {
    let mut chans = Vec::new();
    if cfg.has_telegram() {
        chans.push("Telegram");
    }
    if cfg.has_webhook() {
        chans.push("webhook");
    }
    format!(
        "✅ D.A.M.N. online: new configuration applied.\n\
         Firmware {firmware}, boot #{boot}\n\
         Wi-Fi: {}\n\
         Notifications: {}\n\
         Healthcheck: {}\n\
         Storage: {storage}\n\
         Config id: {config_id}\n\
         Listening for Remote ID (Bluetooth + Wi-Fi). This message is sent once per configuration.",
        cfg.wifi_ssid.as_deref().unwrap_or("(none)"),
        if chans.is_empty() { "none".to_string() } else { chans.join(" + ") },
        if cfg.healthcheck_url.is_some() { "on" } else { "off" },
    )
}
