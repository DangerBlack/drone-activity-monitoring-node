#![allow(dead_code)]
pub use sentinel_core::fixtures as captures;

use remoteid::capture;
use sentinel_core::decode::RawFrame;

#[allow(unused_imports)]
pub use sentinel_core::fixtures::{dji_beacon, BLE_ADDR};

pub fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// pcap/pcapng -> (ms, RawFrame) nella stessa forma che consegna il layer di
/// cattura del firmware: frame 802.11 senza radiotap, advertising data BLE.
pub fn pcap_frames(name: &str) -> Vec<(u64, RawFrame)> {
    let bytes = data(name);
    let pkts = capture::pcap_packets(&bytes).or_else(|_| capture::pcapng_packets(&bytes)).unwrap();
    let mut out = Vec::new();
    for p in &pkts {
        let raw = match p.linktype {
            105 => RawFrame::Wifi { frame: p.data.to_vec(), rssi: None },
            127 => match remoteid::wifi::strip_radiotap(p.data) {
                Ok(f) => RawFrame::Wifi { frame: f.to_vec(), rssi: None },
                Err(_) => continue,
            },
            // BLE: il crate estrae il payload dal link layer; lo
            // re-incapsuliamo come advertising data (cio' che da' NimBLE).
            _ => match capture::frame_of(p) {
                Some(cf) => {
                    let remoteid::Transmitter::Ble(addr) = cf.transmitter else { continue };
                    let mut adv = [0u8; 300];
                    let n =
                        remoteid::ble::write_advertising_data(cf.counter.unwrap_or(0), &cf.payload, &mut adv).unwrap();
                    RawFrame::Ble { addr, adv: adv[..n].to_vec(), rssi: None }
                }
                None => continue,
            },
        };
        out.push((p.time_us / 1000, raw));
    }
    out
}
