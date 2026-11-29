//! Byte catturati dalla radio -> [`Sighting`] (dati drone + verdetto trust).
//!
//! Modellato su `src/detector.rs` di Mattbusel/remoteid-esp32 (MIT,
//! (c) Matt Busel): stesso cablaggio del crate `remoteid` (decode -> merge in
//! `UasData` -> trust engine -> `Verdict`). Differenze: usiamo il `Tracker`
//! std del crate (un `TrustState` per trasmettitore + controlli incrociati tra
//! trasmettitori, memoria limitata), produciamo dati strutturati invece di
//! testo, e copriamo anche Wi-Fi Beacon/NAN e DJI DroneID su Wi-Fi.
//!
//! Nessuna dipendenza dalla board: gira identico su ESP32-S3 e in
//! `cargo test`.

use std::collections::HashMap;

use remoteid::{
    ble, dji, wifi, Observation, OperatorLocationType, Tracker, TrackerConfig, Transmitter, Transport, TrustConfig,
    Verdict,
};

/// Un frame grezzo come lo consegna il layer di cattura.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawFrame {
    /// Advertising data BLE (legacy o extended) + indirizzo dell'advertiser.
    Ble { addr: [u8; 6], adv: Vec<u8>, rssi: Option<i8> },
    /// Frame 802.11 di management (dall'header MAC in poi, senza radiotap;
    /// un FCS in coda e' tollerato).
    Wifi { frame: Vec<u8>, rssi: Option<i8> },
}

/// Cosa sappiamo di un drone dopo l'ultimo frame utile.
#[derive(Debug, Clone, PartialEq)]
pub struct Sighting {
    /// Chiave della tabella droni: UAS serial / Basic ID, oppure
    /// `NOID-<addr>` per un trasmettitore che non manda Basic ID.
    pub key: String,
    /// `true` se `key` e' un vero ID trasmesso.
    pub id_known: bool,
    pub transmitter: Transmitter,
    pub transport: Transport,
    pub verdict: Verdict,
    /// 0 (certamente falso) .. 1 (autenticato); 0.5 = nessuna evidenza.
    pub score: f32,
    /// Motivi del verdetto, nomi del crate separati da `|`.
    pub reasons: String,
    pub spoofer: Option<&'static str>,
    pub drone_pos: Option<(f64, f64)>,
    /// Quota (geodetica se c'e', altrimenti barometrica), metri.
    pub drone_alt_m: Option<f32>,
    /// Altezza sopra decollo/suolo, metri.
    pub height_m: Option<f32>,
    pub speed_mps: Option<f32>,
    pub pilot_pos: Option<(f64, f64)>,
    /// "live", "takeoff", "fixed".
    pub pilot_kind: Option<&'static str>,
    pub operator_id: Option<String>,
    pub rssi: Option<i8>,
    /// Modello DJI, se arrivato da DJI DroneID.
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct DjiExtra {
    model: Option<String>,
    alt_m: Option<f32>,
    height_m: Option<f32>,
}

/// Parametri del decoder.
#[derive(Debug, Clone, Copy)]
pub struct DecoderConfig {
    /// Trasmettitori tenuti in memoria (~7 KB l'uno). Protegge da flood di
    /// indirizzi casuali.
    pub max_transmitters: usize,
    /// Dopo quanto un trasmettitore muto viene dimenticato (ms).
    pub timeout_ms: u64,
    /// Quanto aspettare un Basic ID prima di riportare il trasmettitore come
    /// `NOID-<addr>` (BT4 ruota i tipi di messaggio: il serial arriva entro
    /// ~1 s da un trasmettitore onesto).
    pub id_grace_ms: u64,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        DecoderConfig { max_transmitters: 64, timeout_ms: 120_000, id_grace_ms: 3_000 }
    }
}

pub struct Decoder {
    cfg: DecoderConfig,
    tracker: Tracker,
    dji: HashMap<Transmitter, DjiExtra>,
    /// Frame decodificati con successo.
    pub frames_ok: u64,
    /// Frame ricevuti che non contenevano Remote ID.
    pub frames_ignored: u64,
}

impl Decoder {
    pub fn new(cfg: DecoderConfig) -> Self {
        let tc = TrackerConfig {
            timeout: cfg.timeout_ms,
            max_transmitters: cfg.max_transmitters,
            trust: TrustConfig::default(),
            ..TrackerConfig::default()
        };
        Decoder { cfg, tracker: Tracker::new(tc), dji: HashMap::new(), frames_ok: 0, frames_ignored: 0 }
    }

    /// Elabora un frame. `unix_ms` solo se l'orologio e' sincronizzato via
    /// NTP: abilita i controlli assoluti sui timestamp (e il verdetto
    /// `Authenticated` DRIP, che richiede un clock).
    pub fn ingest(&mut self, raw: &RawFrame, now_ms: u64, unix_ms: Option<u64>) -> Option<Sighting> {
        match raw {
            RawFrame::Ble { addr, adv, rssi } => self.ingest_ble(*addr, adv, *rssi, now_ms, unix_ms),
            RawFrame::Wifi { frame, rssi } => self.ingest_wifi(frame, *rssi, now_ms, unix_ms),
        }
    }

    fn ingest_ble(
        &mut self,
        addr: [u8; 6],
        adv: &[u8],
        rssi: Option<i8>,
        now_ms: u64,
        unix_ms: Option<u64>,
    ) -> Option<Sighting> {
        let Some(rid) = ble::find_in_advertising_data(adv) else {
            self.frames_ignored += 1;
            return None;
        };
        // Un message pack (header 0xF_) arriva solo su BT5 extended/long range.
        let transport = if rid.payload.first().is_some_and(|b| b >> 4 == 0xF) {
            Transport::Bluetooth5
        } else {
            Transport::Bluetooth4
        };
        let obs = observation(transport, Some(rid.counter), rid.payload, now_ms, unix_ms, rssi, None);
        self.observe(Transmitter::Ble(addr), &obs, now_ms)
    }

    fn ingest_wifi(&mut self, frame: &[u8], rssi: Option<i8>, now_ms: u64, unix_ms: Option<u64>) -> Option<Sighting> {
        // 1) ASTM/ASD-STAN: Beacon vendor element o NAN.
        if let Ok(rid) = wifi::parse_frame(frame) {
            let transport = match rid.kind {
                wifi::WifiKind::Beacon => Transport::WifiBeacon,
                wifi::WifiKind::Nan => Transport::WifiNan,
            };
            let beacon = wifi::beacon_info(frame);
            let obs = observation(transport, Some(rid.counter), rid.payload, now_ms, unix_ms, rssi, beacon);
            return self.observe(Transmitter::Wifi(rid.source), &obs, now_ms);
        }
        // 2) DJI DroneID nel beacon Wi-Fi (OUI 26:37:12).
        if let Some(bi) = wifi::beacon_info(frame) {
            if let Some(dji::WifiDroneId::FlightInfo(info)) = frame.get(36..).and_then(dji::find_in_elements) {
                let tx = Transmitter::Wifi(bi.source);
                self.dji.insert(
                    tx,
                    DjiExtra {
                        model: info
                            .product_name()
                            .map(str::to_string)
                            .or_else(|| Some(format!("DJI type {}", info.product_type))),
                        alt_m: Some(info.altitude_m()),
                        height_m: Some(info.height_m()),
                    },
                );
                if self.tracker.ingest_dji(tx, &info, now_ms).is_some() {
                    self.frames_ok += 1;
                    return self.sighting(tx, now_ms, rssi);
                }
                return None;
            }
        }
        self.frames_ignored += 1;
        None
    }

    fn observe(&mut self, tx: Transmitter, obs: &Observation<'_>, now_ms: u64) -> Option<Sighting> {
        // Anche un frame che non decodifica va al tracker (conta come
        // decode error, e' evidenza per il trust), ma non produce sighting.
        let decodes = remoteid::Frame::decode(obs.payload).is_ok();
        self.tracker.observe(tx, obs);
        if !decodes {
            return None;
        }
        self.frames_ok += 1;
        self.sighting(tx, now_ms, obs.rssi_dbm)
    }

    fn sighting(&self, tx: Transmitter, now_ms: u64, rssi: Option<i8>) -> Option<Sighting> {
        let uas = self.tracker.get(&tx)?;
        let (key, id_known) = match uas.uas_id() {
            Some(id) => (id, true),
            None if now_ms.saturating_sub(uas.first_seen) >= self.cfg.id_grace_ms => (noid_key(&tx), false),
            None => return None,
        };
        let a = &uas.assessment;
        let loc = uas.data.location.as_ref();
        let sys = uas.data.system.as_ref();
        let extra = self.dji.get(&tx);
        let pilot_pos = sys.and_then(|s| s.operator_position());
        Some(Sighting {
            key,
            id_known,
            transmitter: tx,
            transport: uas.transport,
            verdict: a.verdict,
            score: a.score,
            reasons: a.reasons.iter().map(|r| r.name()).collect::<Vec<_>>().join("|"),
            spoofer: a.spoofer.map(|s| s.name()),
            drone_pos: loc.and_then(|l| l.position()),
            drone_alt_m: extra.and_then(|e| e.alt_m).or_else(|| loc.and_then(|l| l.altitude_geo.or(l.altitude_baro))),
            height_m: extra.and_then(|e| e.height_m).or_else(|| loc.and_then(|l| l.height)),
            speed_mps: loc.and_then(|l| l.speed_horizontal),
            pilot_pos,
            pilot_kind: pilot_pos.and(sys).map(|s| match s.operator_location_type {
                OperatorLocationType::Takeoff => "takeoff",
                OperatorLocationType::LiveGnss => "live",
                OperatorLocationType::Fixed => "fixed",
                OperatorLocationType::Other(_) => "other",
            }),
            operator_id: uas
                .data
                .operator_id
                .as_ref()
                .and_then(|o| o.operator_id_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            rssi: rssi.or(uas.rssi_dbm),
            model: extra.and_then(|e| e.model.clone()),
        })
    }

    /// Dimentica i trasmettitori muti da piu' di `timeout_ms`.
    pub fn expire(&mut self, now_ms: u64) {
        self.tracker.expire(now_ms);
        let tracker = &self.tracker;
        self.dji.retain(|tx, _| tracker.get(tx).is_some());
    }

    pub fn transmitters(&self) -> usize {
        self.tracker.len()
    }
}

fn observation<'a>(
    transport: Transport,
    counter: Option<u8>,
    payload: &'a [u8],
    now_ms: u64,
    unix_ms: Option<u64>,
    rssi: Option<i8>,
    beacon: Option<wifi::BeaconInfo>,
) -> Observation<'a> {
    let mut obs = Observation::new(transport, counter, payload, now_ms);
    if let Some(u) = unix_ms {
        obs = obs.with_unix_ms(u);
    }
    if let Some(r) = rssi {
        obs = obs.with_rssi(r);
    }
    if let Some(b) = beacon {
        obs = obs.with_beacon(b);
    }
    obs
}

pub fn addr_str(a: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", a[0], a[1], a[2], a[3], a[4], a[5])
}

pub fn transmitter_str(tx: &Transmitter) -> String {
    match tx {
        Transmitter::Ble(a) => format!("ble:{}", addr_str(a)),
        Transmitter::Wifi(a) => format!("wifi:{}", addr_str(a)),
        Transmitter::Other(n) => format!("other:{n:x}"),
    }
}

fn noid_key(tx: &Transmitter) -> String {
    match tx {
        Transmitter::Ble(a) | Transmitter::Wifi(a) => {
            format!("NOID-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}", a[0], a[1], a[2], a[3], a[4], a[5])
        }
        Transmitter::Other(n) => format!("NOID-{n:X}"),
    }
}
