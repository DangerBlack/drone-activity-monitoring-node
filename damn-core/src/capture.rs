//! Board-independent helpers for the radio capture layer.
//!
//! The firmware's ESP-IDF callbacks (Wi-Fi task, NimBLE host task) call
//! these to decide, cheaply and without the decoder state, whether a frame
//! is worth copying into the pipeline, and to reassemble chained BLE 5
//! advertising data. Kept here so they are tested on the laptop against
//! real captures.

use std::collections::HashMap;

const ELEMENT_VENDOR: u8 = 221;
/// ASD-STAN OUI + Remote ID OUI type (Wi-Fi Beacon Remote ID).
const ASD_STAN: [u8; 4] = [0xFA, 0x0B, 0xBC, 0x0D];
/// DJI DroneID vendor element OUI.
const DJI_OUI: [u8; 3] = [0x26, 0x37, 0x12];
/// Public action, vendor specific, Wi-Fi Alliance OUI, NAN.
const NAN_HDR: [u8; 6] = [0x04, 0x09, 0x50, 0x6F, 0x9A, 0x13];

/// `true` for an 802.11 management frame (no radiotap, FCS optional) that
/// may carry Remote ID: a Beacon / probe response with an ASD-STAN or DJI
/// vendor element, or a NAN service discovery action frame. The ordinary
/// beacons of nearby access points return `false`.
pub fn wifi_is_candidate(f: &[u8]) -> bool {
    if f.len() < 30 || (f[0] >> 2) & 0x03 != 0 {
        return false; // too short or not a management frame
    }
    match f[0] >> 4 {
        8 | 5 if f.len() > 36 => remoteid::wifi::elements(&f[36..])
            .any(|(id, d)| id == ELEMENT_VENDOR && (d.starts_with(&ASD_STAN) || d.starts_with(&DJI_OUI))),
        13 | 14 => f[24..30] == NAN_HDR,
        _ => false,
    }
}

/// `true` if BLE advertising data contains the Remote ID service data
/// (UUID 0xFFFA).
pub fn ble_is_candidate(adv: &[u8]) -> bool {
    remoteid::ble::find_in_advertising_data(adv).is_some()
}

/// Status of one extended advertising report fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragStatus {
    /// Last (or only) fragment.
    Complete,
    /// More fragments follow.
    Incomplete,
    /// The controller gave up: deliver what arrived.
    Truncated,
}

/// Reassembles chained BLE 5 advertising data (AUX_CHAIN_IND), keyed by
/// advertiser address and advertising set id. Memory is bounded.
#[derive(Debug, Default)]
pub struct Reassembler {
    partial: HashMap<([u8; 6], u8), Vec<u8>>,
}

/// Largest extended advertising data (Core spec limit).
pub const MAX_EXT_ADV_DATA: usize = 1650;
const MAX_PARTIAL: usize = 16;

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one fragment; returns the whole advertising data when complete.
    pub fn push(&mut self, addr: [u8; 6], sid: u8, status: FragStatus, data: &[u8]) -> Option<Vec<u8>> {
        let key = (addr, sid);
        match status {
            FragStatus::Incomplete => {
                if !self.partial.contains_key(&key) && self.partial.len() >= MAX_PARTIAL {
                    // Chains from advertisers that went away: start over.
                    self.partial.clear();
                }
                let buf = self.partial.entry(key).or_default();
                if buf.len() + data.len() <= MAX_EXT_ADV_DATA {
                    buf.extend_from_slice(data);
                }
                None
            }
            FragStatus::Complete | FragStatus::Truncated => {
                let mut all = self.partial.remove(&key).unwrap_or_default();
                if all.len() + data.len() <= MAX_EXT_ADV_DATA {
                    all.extend_from_slice(data);
                }
                Some(all)
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.partial.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembles_chains_per_advertiser() {
        let mut r = Reassembler::new();
        let a = [1; 6];
        let b = [2; 6];
        assert_eq!(r.push(a, 0, FragStatus::Incomplete, &[1, 2]), None);
        assert_eq!(r.push(b, 0, FragStatus::Complete, &[9]), Some(vec![9]));
        assert_eq!(r.push(a, 0, FragStatus::Incomplete, &[3]), None);
        assert_eq!(r.push(a, 0, FragStatus::Complete, &[4]), Some(vec![1, 2, 3, 4]));
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn bounded_memory() {
        let mut r = Reassembler::new();
        for i in 0..100u8 {
            r.push([i; 6], 0, FragStatus::Incomplete, &[0; 200]);
        }
        assert!(r.pending() <= MAX_PARTIAL);
        for _ in 0..20 {
            r.push([0; 6], 1, FragStatus::Incomplete, &[0; 200]);
        }
        let all = r.push([0; 6], 1, FragStatus::Truncated, &[]).unwrap();
        assert!(all.len() <= MAX_EXT_ADV_DATA);
    }

    #[test]
    fn rejects_non_management_and_short() {
        assert!(!wifi_is_candidate(&[0x08; 100])); // data frame
        assert!(!wifi_is_candidate(&[0x80; 10]));
    }
}
