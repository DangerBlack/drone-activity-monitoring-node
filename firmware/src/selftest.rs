//! Autotest al boot: la catena decode -> trust gira sul target con frame
//! reali, prima che la radio live esista. Stessi frame dei `cargo test`.

use sentinel_core::decode::{Decoder, DecoderConfig, RawFrame};
use sentinel_core::fixtures;

pub fn run() {
    let mut dec = Decoder::new(DecoderConfig::default());
    let mut last = None;

    // Quadricottero ASTM su BT4 legacy: 4 tipi di messaggio a rotazione.
    for round in 0..5u64 {
        for (i, adv) in fixtures::ADV_FRAMES.iter().enumerate() {
            let raw = RawFrame::Ble { addr: fixtures::BLE_ADDR, adv: adv.to_vec(), rssi: Some(-70) };
            if let Some(s) = dec.ingest(&raw, round * 200 + i as u64 * 50, None) {
                last = Some(s);
            }
        }
    }
    report("BT4 ASTM", last.take());

    // DJI DroneID dentro un beacon Wi-Fi (record reale di un Mavic Air 2).
    let src = [0x60, 0x60, 0x1f, 0x01, 0x02, 0x03];
    for i in 0..3u64 {
        let raw = RawFrame::Wifi { frame: fixtures::dji_beacon(src), rssi: Some(-80) };
        if let Some(s) = dec.ingest(&raw, 2_000 + i * 100, None) {
            last = Some(s);
        }
    }
    report("Wi-Fi DJI", last);
}

fn report(what: &str, s: Option<sentinel_core::decode::Sighting>) {
    match s {
        Some(s) => log::info!(
            "selftest {what}: OK serial={} trust={} score={:.2} pos={:?} pilot={:?} alt={:?} model={:?}",
            s.key,
            s.verdict,
            s.score,
            s.drone_pos,
            s.pilot_pos,
            s.drone_alt_m,
            s.model
        ),
        None => log::error!("selftest {what}: FALLITO, nessun drone decodificato"),
    }
}
