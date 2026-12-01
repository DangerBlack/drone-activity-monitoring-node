//! Range test: recognises the signals of the range tester
//! (`tools/range-tester`) and reports, per spot, which radios were heard
//! and how strongly.
//!
//! The tester is NOT a Remote ID transmitter: it sends ordinary signals
//! that only this module recognises, on the same radios drones use:
//!
//! - Bluetooth: manufacturer specific data, company id 0xFFFF (reserved for
//!   tests), `DMNR`, spot number, radio (1 = 1M PHY, 2 = coded PHY / Long
//!   Range). Same bytes on both PHYs, only the radio byte changes.
//! - Wi-Fi: an ordinary beacon with SSID `DAMN-RANGE-<spot>`.
//!
//! After the first frame of a spot, frames are gathered for
//! [`GATHER_MS`]; then one [`RangeReport`] is produced (logged as a `RANGE`
//! row and notified). A spot number heard again after [`FORGET_MS`] (e.g.
//! the tester was restarted) is reported again.

use std::collections::HashMap;

/// Company id 0xFFFF (Bluetooth SIG: "for testing") + magic.
pub const BLE_PREFIX: [u8; 6] = [0xFF, 0xFF, b'D', b'M', b'N', b'R'];
/// SSID prefix of the tester's Wi-Fi beacon.
pub const SSID_PREFIX: &str = "DAMN-RANGE-";
/// Gathering time per spot, from its first frame.
pub const GATHER_MS: u64 = 10_000;
/// A reported spot can be reported again after this long.
pub const FORGET_MS: u64 = 5 * 60_000;
const MAX_SPOTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Radio {
    /// Bluetooth, 1M PHY (what BT4 Remote ID uses).
    Ble,
    /// Bluetooth 5 coded PHY (Long Range).
    LongRange,
    /// Wi-Fi beacon.
    Wifi,
}

impl Radio {
    pub const ALL: [Radio; 3] = [Radio::Ble, Radio::LongRange, Radio::Wifi];

    pub fn label(self) -> &'static str {
        match self {
            Radio::Ble => "Bluetooth",
            Radio::LongRange => "Long Range",
            Radio::Wifi => "Wi-Fi",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Radio::Ble => "ble",
            Radio::LongRange => "coded",
            Radio::Wifi => "wifi",
        }
    }
}

/// Tester spot and radio in BLE advertising data, if it is a tester frame.
pub fn ble_probe(adv: &[u8]) -> Option<(u16, Radio)> {
    let mut i = 0;
    while i < adv.len() {
        let len = adv[i] as usize;
        if len == 0 || i + 1 + len > adv.len() {
            return None;
        }
        let ad = &adv[i + 1..i + 1 + len];
        // ad[0] = AD type, 0xFF = manufacturer specific data
        if ad[0] == 0xFF && ad.len() >= 1 + BLE_PREFIX.len() + 3 && ad[1..1 + BLE_PREFIX.len()] == BLE_PREFIX {
            let rest = &ad[1 + BLE_PREFIX.len()..];
            let spot = u16::from_le_bytes([rest[0], rest[1]]);
            let radio = match rest[2] {
                1 => Radio::Ble,
                2 => Radio::LongRange,
                _ => return None,
            };
            return Some((spot, radio));
        }
        i += 1 + len;
    }
    None
}

/// Tester spot in an 802.11 beacon (no radiotap, FCS removed), if its SSID
/// is `DAMN-RANGE-<spot>`.
pub fn wifi_probe(f: &[u8]) -> Option<u16> {
    // Beacon: management (type 0), subtype 8; fixed fields end at 36.
    if f.len() < 38 || f[0] != 0x80 {
        return None;
    }
    let (id, len) = (f[36], f[37] as usize);
    if id != 0 || f.len() < 38 + len {
        return None;
    }
    let ssid = std::str::from_utf8(&f[38..38 + len]).ok()?;
    ssid.strip_prefix(SSID_PREFIX)?.parse().ok()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub best_rssi: i8,
    pub frames: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RangeReport {
    pub spot: u16,
    pub ble: Option<Heard>,
    pub long_range: Option<Heard>,
    pub wifi: Option<Heard>,
}

impl RangeReport {
    fn get(&self, r: Radio) -> &Option<Heard> {
        match r {
            Radio::Ble => &self.ble,
            Radio::LongRange => &self.long_range,
            Radio::Wifi => &self.wifi,
        }
    }

    /// Notification text.
    pub fn text(&self) -> String {
        let mut s = format!("📶 Range test - spot {}\n", self.spot);
        for r in Radio::ALL {
            match self.get(r) {
                Some(h) => s.push_str(&format!("{}: {} dBm ({} frames)\n", r.label(), h.best_rssi, h.frames)),
                None => s.push_str(&format!("{}: not heard\n", r.label())),
            }
        }
        s.push_str("Best RSSI over 10 s. Around -90 dBm and below is the edge of reception.");
        s
    }

    /// Note for the `RANGE` log row.
    pub fn log_note(&self) -> String {
        let parts: Vec<String> = Radio::ALL
            .iter()
            .map(|&r| match self.get(r) {
                Some(h) => format!("{}={}dBm/{}", r.key(), h.best_rssi, h.frames),
                None => format!("{}=none", r.key()),
            })
            .collect();
        format!("range test spot={} {}", self.spot, parts.join(" "))
    }
}

#[derive(Debug)]
struct Spot {
    first_ms: u64,
    reported_ms: Option<u64>,
    heard: HashMap<Radio, Heard>,
}

/// Gathers tester frames per spot.
#[derive(Debug, Default)]
pub struct RangeMonitor {
    spots: HashMap<u16, Spot>,
}

impl RangeMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// One tester frame.
    pub fn on_probe(&mut self, spot: u16, radio: Radio, rssi: Option<i8>, now_ms: u64) {
        if let Some(s) = self.spots.get(&spot) {
            if matches!(s.reported_ms, Some(t) if now_ms.saturating_sub(t) >= FORGET_MS) {
                self.spots.remove(&spot);
            }
        }
        if !self.spots.contains_key(&spot) && self.spots.len() >= MAX_SPOTS {
            // Drop the oldest finished spot (or the oldest one at all).
            if let Some(&old) = self.spots.iter().min_by_key(|(_, s)| (s.reported_ms.is_none(), s.first_ms)).map(|(k, _)| k) {
                self.spots.remove(&old);
            }
        }
        let s = self.spots.entry(spot).or_insert_with(|| Spot { first_ms: now_ms, reported_ms: None, heard: HashMap::new() });
        if s.reported_ms.is_some() {
            return; // late frames of a spot already reported
        }
        let h = s.heard.entry(radio).or_insert(Heard { best_rssi: i8::MIN, frames: 0 });
        h.frames += 1;
        if let Some(r) = rssi {
            h.best_rssi = h.best_rssi.max(r);
        }
    }

    /// Spots whose gathering time is over, each reported once.
    pub fn tick(&mut self, now_ms: u64) -> Vec<RangeReport> {
        let mut out: Vec<RangeReport> = self
            .spots
            .iter_mut()
            .filter(|(_, s)| s.reported_ms.is_none() && now_ms.saturating_sub(s.first_ms) >= GATHER_MS)
            .map(|(&spot, s)| {
                s.reported_ms = Some(now_ms);
                let g = |r: Radio| s.heard.get(&r).cloned();
                RangeReport { spot, ble: g(Radio::Ble), long_range: g(Radio::LongRange), wifi: g(Radio::Wifi) }
            })
            .collect();
        out.sort_by_key(|r| r.spot);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adv(spot: u16, radio: u8) -> Vec<u8> {
        let mut ad = vec![0x02, 0x01, 0x06]; // flags, as a phone would add
        let mut m = vec![0xFF];
        m.extend_from_slice(&BLE_PREFIX);
        m.extend_from_slice(&spot.to_le_bytes());
        m.push(radio);
        ad.push(m.len() as u8);
        ad.extend(m);
        ad
    }

    fn beacon(ssid: &str) -> Vec<u8> {
        let mut f = vec![0x80, 0x00];
        f.resize(36, 0);
        f.push(0);
        f.push(ssid.len() as u8);
        f.extend_from_slice(ssid.as_bytes());
        f.extend_from_slice(&[1, 1, 0x82]); // rates element
        f
    }

    #[test]
    fn probes_are_recognised() {
        assert_eq!(ble_probe(&adv(3, 1)), Some((3, Radio::Ble)));
        assert_eq!(ble_probe(&adv(300, 2)), Some((300, Radio::LongRange)));
        assert_eq!(ble_probe(&adv(3, 9)), None);
        assert_eq!(ble_probe(&[0x03, 0xFF, 0x4C, 0x00]), None, "other manufacturer");
        assert_eq!(ble_probe(&[0x1e, 0x16, 0xfa, 0xff]), None, "malformed / Remote ID");
        assert_eq!(wifi_probe(&beacon("DAMN-RANGE-12")), Some(12));
        assert_eq!(wifi_probe(&beacon("MyHomeWiFi")), None);
        assert_eq!(wifi_probe(&beacon("DAMN-RANGE-x")), None);
    }

    #[test]
    fn one_report_per_spot_after_gathering() {
        let mut m = RangeMonitor::new();
        m.on_probe(1, Radio::Ble, Some(-80), 1_000);
        m.on_probe(1, Radio::Ble, Some(-72), 2_000);
        m.on_probe(1, Radio::Wifi, Some(-60), 3_000);
        assert!(m.tick(10_999).is_empty(), "still gathering");
        let r = m.tick(11_000);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].ble, Some(Heard { best_rssi: -72, frames: 2 }));
        assert_eq!(r[0].long_range, None);
        assert_eq!(r[0].wifi.as_ref().unwrap().best_rssi, -60);
        let t = r[0].text();
        assert!(t.contains("spot 1") && t.contains("Long Range: not heard") && t.contains("Bluetooth: -72 dBm"), "{t}");
        assert_eq!(r[0].log_note(), "range test spot=1 ble=-72dBm/2 coded=none wifi=-60dBm/1");

        // late frames of the same spot: no second report
        m.on_probe(1, Radio::LongRange, Some(-90), 12_000);
        assert!(m.tick(30_000).is_empty());
        // next spot
        m.on_probe(2, Radio::LongRange, Some(-91), 40_000);
        assert_eq!(m.tick(50_000)[0].spot, 2);
        // tester restarted: spot 1 again, much later
        m.on_probe(1, Radio::Ble, Some(-70), 11_000 + FORGET_MS);
        assert_eq!(m.tick(21_000 + FORGET_MS)[0].spot, 1);
    }
}
