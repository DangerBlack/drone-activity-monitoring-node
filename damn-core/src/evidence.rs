//! Evidence log su SD (CLAUDE.md §8): una riga CSV per evento, append-only,
//! rotazione giornaliera `/logs/rid-YYYYMMDD.csv`.
//!
//! - Righe `UNSYNCED` (prima del primo NTP del boot) vanno in
//!   `/logs/rid-unsynced-bN.csv` (N = boot_id): non si sa che giorno e'.
//! - Cap opzionale per dimensione: superato si continua in
//!   `rid-YYYYMMDD-1.csv`, `-2`, ... Mai cancellare ne' riscrivere.
//! - Campi assenti nel pacchetto -> vuoti, mai inventati.
//! - Il log non e' MAI soggetto a snooze.
//!
//! Oltre ad APPEAR/TRACK/DEPART ci sono righe di sistema `BOOT` e `CLOCK`
//! (sync NTP + drift) che servono alla catena di custodia: permettono di
//! riportare al tempo reale le righe UNSYNCED (stesso `boot`, `uptime_ms`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::clock::Timestamp;
use crate::decode::transmitter_str;
use crate::drone_table::DroneEvent;
use crate::fsutil;

/// Intestazione: prima i campi minimi della §8, poi gli extra.
pub const HEADER: &str = "timestamp,time_synced,event_type,uas_serial,trust,drone_lat,drone_lon,drone_alt,\
pilot_lat,pilot_lon,speed,rssi,event_id,transport,tx_addr,height,pilot_kind,operator_id,model,\
trust_score,trust_reasons,spoofer,boot,uptime_ms,note";

/// Una riga del log, gia' in forma testuale.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogRow {
    pub fields: Vec<String>,
    /// Per scegliere il file.
    at: Option<Timestamp>,
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

fn coord(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.7}")).unwrap_or_default()
}

fn f1(v: Option<f32>) -> String {
    v.map(|x| format!("{x:.1}")).unwrap_or_default()
}

/// Escaping CSV minimo (RFC 4180).
pub fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

impl LogRow {
    pub fn from_event(e: &DroneEvent) -> Self {
        let s = &e.sighting;
        let fields = vec![
            e.at.display(),
            e.at.sync_flag().into(),
            e.kind.as_str().into(),
            if s.id_known { s.key.clone() } else { String::new() },
            s.verdict.name().to_ascii_uppercase(),
            coord(s.drone_pos.map(|p| p.0)),
            coord(s.drone_pos.map(|p| p.1)),
            f1(s.drone_alt_m),
            coord(s.pilot_pos.map(|p| p.0)),
            coord(s.pilot_pos.map(|p| p.1)),
            f1(s.speed_mps),
            opt(s.rssi),
            e.event_id.clone(),
            s.transport.name().into(),
            transmitter_str(&s.transmitter),
            f1(s.height_m),
            opt(s.pilot_kind),
            opt(s.operator_id.clone()),
            opt(s.model.clone()),
            format!("{:.2}", s.score),
            s.reasons.clone(),
            opt(s.spoofer),
            e.at.boot_id.to_string(),
            e.at.mono_ms.to_string(),
            opt(e.note.clone()),
        ];
        LogRow { fields, at: Some(e.at) }
    }

    /// Riga di sistema (`BOOT`, `CLOCK`, ...): solo tempo, tipo e nota.
    pub fn system(at: Timestamp, event_type: &str, note: &str) -> Self {
        let mut fields = vec![String::new(); HEADER.split(',').count()];
        fields[0] = at.display();
        fields[1] = at.sync_flag().into();
        fields[2] = event_type.into();
        let n = fields.len();
        fields[n - 3] = at.boot_id.to_string();
        fields[n - 2] = at.mono_ms.to_string();
        fields[n - 1] = note.into();
        LogRow { fields, at: Some(at) }
    }

    pub fn to_line(&self) -> String {
        let mut line = self.fields.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(",");
        line.push('\n');
        line
    }
}

pub struct EvidenceLog {
    dir: PathBuf,
    max_bytes: u64,
    /// (nome base, suffisso corrente) per non rifare la scansione a ogni riga.
    current: Option<(String, u32)>,
}

impl EvidenceLog {
    /// `dir` = es. `/sd/logs`; viene creata se manca.
    pub fn open(dir: &Path, max_bytes: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(EvidenceLog { dir: dir.to_path_buf(), max_bytes, current: None })
    }

    fn base_name(at: &Timestamp) -> String {
        match at.yyyymmdd() {
            Some(d) => format!("rid-{d}"),
            None => format!("rid-unsynced-b{}", at.boot_id),
        }
    }

    fn file_name(base: &str, n: u32) -> String {
        if n == 0 {
            format!("{base}.csv")
        } else {
            format!("{base}-{n}.csv")
        }
    }

    /// Path del file su cui scrivere ora (gestisce rotazione e cap).
    fn target(&mut self, at: &Timestamp) -> PathBuf {
        let base = Self::base_name(at);
        let mut n = match &self.current {
            Some((b, n)) if *b == base => *n,
            _ => 0,
        };
        if self.max_bytes > 0 {
            loop {
                let p = self.dir.join(Self::file_name(&base, n));
                match fs::metadata(&p) {
                    Ok(m) if m.len() >= self.max_bytes => n += 1,
                    _ => break,
                }
            }
        }
        self.current = Some((base.clone(), n));
        self.dir.join(Self::file_name(&base, n))
    }

    /// Appende una riga (con header se il file e' nuovo) e fa fsync.
    pub fn append(&mut self, row: &LogRow) -> io::Result<PathBuf> {
        let at = row.at.unwrap_or(Timestamp { mono_ms: 0, unix_ms: None, boot_id: 0 });
        let path = self.target(&at);
        let mut data = String::new();
        if !path.exists() {
            data.push_str(HEADER);
            data.push('\n');
        }
        data.push_str(&row.to_line());
        fsutil::append_sync(&path, data.as_bytes())?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(mono: u64, unix: Option<u64>) -> Timestamp {
        Timestamp { mono_ms: mono, unix_ms: unix, boot_id: 3 }
    }

    #[test]
    fn header_has_minimum_fields_in_order() {
        let min = "timestamp,time_synced,event_type,uas_serial,trust,drone_lat,drone_lon,drone_alt,pilot_lat,pilot_lon,speed,rssi";
        assert!(HEADER.starts_with(min));
    }

    #[test]
    fn rotation_unsynced_and_daily() {
        let d = tempfile::tempdir().unwrap();
        let mut log = EvidenceLog::open(&d.path().join("logs"), 0).unwrap();
        let p1 = log.append(&LogRow::system(ts(10, None), "BOOT", "fw=0.1.0")).unwrap();
        assert!(p1.ends_with("rid-unsynced-b3.csv"));
        let day1 = 1_795_910_400_000; // 2026-11-29
        let p2 = log.append(&LogRow::system(ts(20, Some(day1)), "CLOCK", "first sync")).unwrap();
        assert!(p2.ends_with("rid-20261129.csv"));
        let p3 = log.append(&LogRow::system(ts(30, Some(day1 + 86_400_000)), "CLOCK", "x")).unwrap();
        assert!(p3.ends_with("rid-20261130.csv"));
        log.append(&LogRow::system(ts(40, Some(day1 + 86_400_000)), "CLOCK", "y")).unwrap();

        let text = fs::read_to_string(&p3).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], HEADER);
        assert!(lines[1].starts_with("2026-11-30T00:00:00.000Z,SYNCED,CLOCK,"));
        assert_eq!(lines[1].split(',').count(), HEADER.split(',').count());
    }

    #[test]
    fn size_cap_rolls_to_suffix_never_deletes() {
        let d = tempfile::tempdir().unwrap();
        let mut log = EvidenceLog::open(d.path(), 300).unwrap();
        let mut paths = Vec::new();
        for i in 0..6 {
            paths.push(log.append(&LogRow::system(ts(i, Some(1_795_910_400_000)), "CLOCK", "riga")).unwrap());
        }
        assert!(paths[0].ends_with("rid-20261129.csv"));
        assert!(paths.last().unwrap().file_name().unwrap().to_str().unwrap().starts_with("rid-20261129-"));
        let total: usize = fs::read_dir(d.path())
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap().lines().filter(|l| l.contains("CLOCK")).count())
            .sum();
        assert_eq!(total, 6);
    }

    #[test]
    fn csv_escaping() {
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("plain"), "plain");
    }
}
