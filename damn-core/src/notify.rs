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
    let mut s = format!("Affidabilità: {} {} (score {:.2})", trust_badge(&p.trust), p.trust, p.score);
    if !p.reasons.is_empty() {
        s.push_str(&format!("\nMotivi: {}", p.reasons.replace('|', ", ")));
    }
    if let Some(sp) = &p.spoofer {
        s.push_str(&format!("\nFirma spoofer nota: {sp}"));
    }
    s
}

fn serial_line(p: &Payload) -> String {
    if p.id_known {
        format!("Serial: {}", p.serial)
    } else {
        format!("Serial: (nessun Basic ID trasmesso) {}", p.serial)
    }
}

fn opt_f(v: Option<f64>, unit: &str) -> String {
    v.map(|x| format!("{x:.1} {unit}")).unwrap_or_else(|| "n/d".into())
}

fn pilot_label(kind: Option<&str>) -> &'static str {
    match kind {
        Some("live") => "pilota (posizione live)",
        Some("takeoff") => "punto di decollo",
        Some("fixed") => "pilota (posizione dichiarata)",
        _ => "pilota",
    }
}

pub fn appear_text(p: &Payload, event_id: &str) -> String {
    let mut t = String::from("🚁 DRONE RILEVATO\n");
    t.push_str(&serial_line(p));
    t.push('\n');
    t.push_str(&trust_line(p));
    t.push('\n');
    let height = p.height_m.map(|h| format!(" (h {h:.1} m)")).unwrap_or_default();
    t.push_str(&format!("Quota: {}{height}\n", opt_f(p.alt_m, "m")));
    t.push_str(&format!("Velocità: {}\n", opt_f(p.speed_mps, "m/s")));
    t.push_str(&format!("Ora: {} [{}]\n", p.time, if p.synced { "SYNCED" } else { "UNSYNCED" }));
    let rssi = p.rssi.map(|r| format!("{r} dBm")).unwrap_or_else(|| "n/d".into());
    t.push_str(&format!("RSSI: {rssi} · via {}\n", p.transport));
    if let Some(m) = &p.model {
        t.push_str(&format!("Modello: {m}\n"));
    }
    if let Some(o) = &p.operator_id {
        t.push_str(&format!("Operatore: {o}\n"));
    }
    match (p.drone_lat, p.drone_lon) {
        (Some(_), Some(_)) => t.push_str("Segue: posizione drone\n"),
        _ => t.push_str("Posizione drone: non trasmessa\n"),
    }
    match (p.pilot_lat, p.pilot_lon) {
        (Some(_), Some(_)) => t.push_str(&format!("Segue: {}\n", pilot_label(p.pilot_kind.as_deref()))),
        _ => t.push_str("Posizione pilota/decollo: non trasmessa\n"),
    }
    t.push_str(&format!("ID evento: {event_id}"));
    t
}

pub fn depart_text(p: &Payload, event_id: &str) -> String {
    let mut t = String::from("🛫 DRONE USCITO\n");
    t.push_str(&serial_line(p));
    t.push('\n');
    t.push_str(&format!("Ultimo segnale: {}\n", p.last_seen));
    t.push_str(&format!("Durata presenza: {}\n", human_duration(p.duration_s)));
    t.push_str(&format!("Affidabilità finale: {} {}", trust_badge(&p.trust), p.trust));
    if p.trust_worst != p.trust {
        t.push_str(&format!(" (peggiore durante la presenza: {} {})", trust_badge(&p.trust_worst), p.trust_worst));
    }
    t.push('\n');
    t.push_str(&format!("ID evento: {event_id}"));
    t
}

/// Sequenza completa dei messaggi di un record.
pub fn render(r: &Record) -> Vec<Message> {
    let p = &r.payload;
    match r.kind {
        NotifyKind::Depart => vec![Message { part: Part::Text(depart_text(p, &r.event_id)), snooze_button: false }],
        NotifyKind::Appear => {
            let mut parts = vec![Part::Text(appear_text(p, &r.event_id))];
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
