//! `config.txt` (formato `key = value`, `#` o `;` per commenti) -> [`Config`].
//!
//! Regole (CLAUDE.md §11):
//! - ogni chiave mancante prende il default compilato;
//! - righe malformate / chiavi sconosciute / valori non validi -> warning,
//!   mai panic, mai errore fatale;
//! - file assente o SD assente -> tutti i default + modalita' degradata;
//! - credenziali essenziali assenti -> modalita' degradata (ascolta e logga,
//!   non si connette).
//!
//! I segreti non compaiono mai in `Debug` ne' nei warning.

use std::fmt;
use std::path::Path;

/// Configurazione completa. Tutti i tempi in secondi.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub wifi_ssid: Option<String>,
    pub wifi_password: Option<String>,
    pub telegram_token: Option<String>,
    pub telegram_chat: Option<String>,
    pub healthcheck_url: Option<String>,

    pub ntp_interval_s: u64,
    /// `None` = agganciato alla finestra NTP.
    pub healthcheck_interval_s: Option<u64>,
    pub disappear_timeout_s: u64,
    pub track_interval_s: u64,
    pub snooze_duration_s: u64,
    pub wifi_connect_timeout_s: u64,
    /// Canale Wi-Fi su cui ascoltare in promiscuous (beacon + NAN: tipicamente 6).
    pub wifi_channel: u8,
    /// Cap per file di log giornaliero; superato si apre `-1`, `-2`, ...
    /// (mai cancellare: catena di custodia). 0 = nessun cap.
    pub log_max_bytes: u64,

    pub sd_cs: u8,
    pub sd_sck: u8,
    pub sd_mosi: u8,
    pub sd_miso: u8,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            wifi_ssid: None,
            wifi_password: None,
            telegram_token: None,
            telegram_chat: None,
            healthcheck_url: None,
            ntp_interval_s: 10_800,
            healthcheck_interval_s: None,
            disappear_timeout_s: 120,
            track_interval_s: 3,
            snooze_duration_s: 10_800,
            wifi_connect_timeout_s: 20,
            wifi_channel: 6,
            log_max_bytes: 0,
            sd_cs: 10,
            sd_sck: 12,
            sd_mosi: 11,
            sd_miso: 13,
        }
    }
}

/// Cosa il device puo' fare con le credenziali presenti.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Wi-Fi + Telegram configurati.
    Full,
    /// Wi-Fi configurato ma Telegram no: NTP + healthcheck, niente notifiche
    /// (restano in outbox).
    NoTelegram,
    /// Niente Wi-Fi: solo ascolto + log su SD.
    Offline,
}

impl Config {
    pub fn mode(&self) -> Mode {
        match (self.has_wifi(), self.has_telegram()) {
            (true, true) => Mode::Full,
            (true, false) => Mode::NoTelegram,
            (false, _) => Mode::Offline,
        }
    }

    pub fn has_wifi(&self) -> bool {
        self.wifi_ssid.is_some()
    }

    pub fn has_telegram(&self) -> bool {
        self.telegram_token.is_some() && self.telegram_chat.is_some()
    }

    /// Intervallo effettivo dell'healthcheck.
    pub fn healthcheck_every_s(&self) -> u64 {
        self.healthcheck_interval_s.unwrap_or(self.ntp_interval_s)
    }
}

fn redact(v: &Option<String>) -> &'static str {
    if v.is_some() {
        "<set>"
    } else {
        "<unset>"
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Mai stampare segreti: solo se sono impostati o no. L'SSID non e'
        // segreto ma va bene mostrarlo per diagnosi.
        f.debug_struct("Config")
            .field("wifi_ssid", &self.wifi_ssid)
            .field("wifi_password", &redact(&self.wifi_password))
            .field("telegram_token", &redact(&self.telegram_token))
            .field("telegram_chat", &redact(&self.telegram_chat))
            .field("healthcheck_url", &redact(&self.healthcheck_url))
            .field("ntp_interval_s", &self.ntp_interval_s)
            .field("healthcheck_interval_s", &self.healthcheck_interval_s)
            .field("disappear_timeout_s", &self.disappear_timeout_s)
            .field("track_interval_s", &self.track_interval_s)
            .field("snooze_duration_s", &self.snooze_duration_s)
            .field("wifi_connect_timeout_s", &self.wifi_connect_timeout_s)
            .field("wifi_channel", &self.wifi_channel)
            .field("log_max_bytes", &self.log_max_bytes)
            .field("sd_pins(cs,sck,mosi,miso)", &(self.sd_cs, self.sd_sck, self.sd_mosi, self.sd_miso))
            .finish()
    }
}

/// Problema non fatale trovato nel file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// Riga (1-based); 0 = riguarda il file intero.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "config: {}", self.message)
        } else {
            write!(f, "config.txt:{}: {}", self.line, self.message)
        }
    }
}

/// Toglie un commento in coda. `#` e `;` aprono un commento solo a inizio
/// valore o se preceduti da spazio, cosi' password/token che contengono `#`
/// (es. `pa#ss`) restano intatti.
fn strip_comment(s: &str) -> &str {
    let b = s.as_bytes();
    for i in 0..b.len() {
        if (b[i] == b'#' || b[i] == b';') && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            return &s[..i];
        }
    }
    s
}

/// Toglie virgolette esterne opzionali: `"a b"` -> `a b`.
fn unquote(v: &str) -> &str {
    let b = v.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

const SECRET_KEYS: [&str; 3] = ["wifi_password", "telegram_token", "healthcheck_url"];

/// Parsing del contenuto di `config.txt`. Non fallisce mai.
pub fn parse(text: &str) -> (Config, Vec<Warning>) {
    let mut cfg = Config::default();
    let mut warns = Vec::new();

    // Una riga = una chiave. Le sezioni `[...]` stile .ini sono ignorate.
    for (i, raw) in text.lines().enumerate() {
        let lineno = i + 1;
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            warns.push(Warning { line: lineno, message: "riga senza '=' ignorata".into() });
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let value = unquote(strip_comment(v).trim()).trim();
        let secret = SECRET_KEYS.contains(&key.as_str());
        if let Err(msg) = apply(&mut cfg, &key, value) {
            // Mai riportare il valore di un segreto nei warning.
            let shown = if secret { "<redacted>".to_string() } else { format!("{value:?}") };
            warns.push(Warning { line: lineno, message: format!("{key} = {shown}: {msg}") });
        }
    }

    if cfg.wifi_ssid.is_none() {
        warns.push(Warning {
            line: 0,
            message: "wifi_ssid assente: modalita' degradata (ascolto + log, nessuna rete)".into(),
        });
    } else if !cfg.has_telegram() {
        warns.push(Warning {
            line: 0,
            message: "telegram_token/telegram_chat assenti: notifiche disabilitate (restano in outbox)".into(),
        });
    }
    (cfg, warns)
}

fn opt_string(v: &str) -> Option<String> {
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

fn secs(v: &str, min: u64, max: u64) -> Result<u64, String> {
    let n: u64 = v.parse().map_err(|_| "non e' un intero".to_string())?;
    if n < min || n > max {
        return Err(format!("fuori intervallo [{min}, {max}]"));
    }
    Ok(n)
}

fn pin(v: &str) -> Result<u8, String> {
    let n: u8 = v.parse().map_err(|_| "pin non valido".to_string())?;
    // ESP32-S3: GPIO 0..=48.
    if n > 48 {
        return Err("GPIO fuori intervallo (0..=48)".into());
    }
    Ok(n)
}

fn apply(c: &mut Config, key: &str, v: &str) -> Result<(), String> {
    match key {
        "wifi_ssid" => c.wifi_ssid = opt_string(v),
        "wifi_password" => c.wifi_password = opt_string(v),
        "telegram_token" => c.telegram_token = opt_string(v),
        "telegram_chat" => c.telegram_chat = opt_string(v),
        "healthcheck_url" => {
            if !v.is_empty() && !v.starts_with("https://") && !v.starts_with("http://") {
                return Err("deve iniziare con https://".into());
            }
            c.healthcheck_url = opt_string(v)
        }
        "ntp_interval_s" => c.ntp_interval_s = secs(v, 60, 7 * 86_400)?,
        "healthcheck_interval_s" => c.healthcheck_interval_s = Some(secs(v, 60, 7 * 86_400)?),
        "disappear_timeout_s" => c.disappear_timeout_s = secs(v, 5, 3_600)?,
        "track_interval_s" => c.track_interval_s = secs(v, 1, 3_600)?,
        "snooze_duration_s" => c.snooze_duration_s = secs(v, 60, 7 * 86_400)?,
        "wifi_connect_timeout_s" => c.wifi_connect_timeout_s = secs(v, 3, 120)?,
        "wifi_channel" => c.wifi_channel = secs(v, 1, 13)? as u8,
        "log_max_bytes" => c.log_max_bytes = v.parse().map_err(|_| "non e' un intero".to_string())?,
        "sd_cs" => c.sd_cs = pin(v)?,
        "sd_sck" => c.sd_sck = pin(v)?,
        "sd_mosi" => c.sd_mosi = pin(v)?,
        "sd_miso" => c.sd_miso = pin(v)?,
        _ => return Err("chiave sconosciuta, ignorata".into()),
    }
    Ok(())
}

/// Carica `path`. File assente/illeggibile -> default + warning.
pub fn load(path: &Path) -> (Config, Vec<Warning>) {
    match std::fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            parse(&text)
        }
        Err(e) => {
            let (cfg, mut w) = parse("");
            w.insert(0, Warning { line: 0, message: format!("{} non leggibile ({e}): uso i default", path.display()) });
            (cfg, w)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../config.example.txt");

    #[test]
    fn example_file_parses_cleanly() {
        let (c, w) = parse(EXAMPLE);
        assert_eq!(c.wifi_ssid.as_deref(), Some("MyNetwork"));
        assert_eq!(c.wifi_password.as_deref(), Some("change-me"));
        assert_eq!(c.telegram_chat.as_deref(), Some("987654321"));
        assert_eq!(c.ntp_interval_s, 10_800);
        assert_eq!(c.disappear_timeout_s, 120);
        assert_eq!(c.healthcheck_interval_s, None);
        assert_eq!(c.mode(), Mode::Full);
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn empty_is_defaults_and_offline() {
        let (c, w) = parse("");
        assert_eq!(c, Config { ..Config::default() });
        assert_eq!(c.mode(), Mode::Offline);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn malformed_lines_are_warnings_not_errors() {
        let text = "wifi_ssid = Casa\nquesta riga e' rotta\nntp_interval_s = abc\nfoo = 1\ntrack_interval_s = 0\n";
        let (c, w) = parse(text);
        assert_eq!(c.wifi_ssid.as_deref(), Some("Casa"));
        assert_eq!(c.ntp_interval_s, 10_800);
        assert_eq!(c.track_interval_s, 3);
        let lines: Vec<usize> = w.iter().map(|w| w.line).collect();
        assert_eq!(lines, vec![2, 3, 4, 5, 0]);
    }

    #[test]
    fn hash_inside_secret_is_kept_and_never_echoed() {
        let (c, _) =
            parse("wifi_ssid=x\nwifi_password = pa#ss   # commento\ntelegram_token=\"12:AB CD\"\ntelegram_chat=1");
        assert_eq!(c.wifi_password.as_deref(), Some("pa#ss"));
        assert_eq!(c.telegram_token.as_deref(), Some("12:AB CD"));
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("pa#ss") && !dbg.contains("AB CD"), "{dbg}");

        let (_, w) = parse("healthcheck_url = ftp://segreto");
        assert!(w.iter().all(|w| !w.message.contains("segreto")), "{w:?}");
    }

    #[test]
    fn optional_healthcheck_interval_and_pins() {
        let (c, w) = parse("healthcheck_interval_s = 3600\nsd_cs = 9\nsd_miso = 99\nwifi_channel=11");
        assert_eq!(c.healthcheck_every_s(), 3600);
        assert_eq!(c.sd_cs, 9);
        assert_eq!(c.sd_miso, 13);
        assert_eq!(c.wifi_channel, 11);
        assert!(w.iter().any(|w| w.line == 3));
    }

    #[test]
    fn missing_file_falls_back() {
        let (c, w) = load(Path::new("/definitely/not/here/config.txt"));
        assert_eq!(c.mode(), Mode::Offline);
        assert!(w[0].message.contains("non leggibile"));
    }
}
