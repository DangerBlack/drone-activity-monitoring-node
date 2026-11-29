//! M3: decode -> trust su frame reali, attraverso lo stesso ingresso
//! ([`RawFrame`]) che usera' il layer di cattura del firmware.

mod common;

use std::collections::BTreeMap;

use common::{captures, BLE_ADDR};
use sentinel_core::decode::{Decoder, DecoderConfig, RawFrame, Sighting};
use sentinel_core::{remoteid, Transport, Verdict};

fn run(frames: &[(u64, RawFrame)], synced: bool) -> (BTreeMap<String, Sighting>, Decoder) {
    let mut dec = Decoder::new(DecoderConfig::default());
    let mut last = BTreeMap::new();
    for (ms, raw) in frames {
        if let Some(s) = dec.ingest(raw, *ms, synced.then_some(*ms)) {
            last.insert(s.key.clone(), s);
        }
    }
    (last, dec)
}

fn ble(adv: &[u8], rssi: i8) -> RawFrame {
    RawFrame::Ble { addr: BLE_ADDR, adv: adv.to_vec(), rssi: Some(rssi) }
}

#[test]
fn mattbusel_bt4_quadcopter() {
    // BT4 ruota i tipi di messaggio: 4 frame ogni ~200 ms, per 2 s.
    let frames: Vec<_> = (0..10u64)
        .flat_map(|round| {
            captures::ADV_FRAMES.iter().enumerate().map(move |(i, f)| (round * 200 + i as u64 * 50, ble(f, -71)))
        })
        .collect();
    let (seen, dec) = run(&frames, false);
    assert_eq!(seen.len(), 1);
    let s = &seen["1596F3507452"];
    assert!(s.id_known);
    assert_eq!(s.transport, Transport::Bluetooth4);
    // Il frame System sintetico ha timestamp 0, vietato in F3411-22a
    // (protocol v1+): il trust engine lo segnala (system_clock_drift) e,
    // ripetuto, porta a SUSPICIOUS. E' il comportamento corretto.
    assert_eq!(s.verdict, Verdict::Suspicious, "{}", s.reasons);
    assert!(s.reasons.contains("system_clock_drift"), "{}", s.reasons);
    let (lat, lon) = s.drone_pos.unwrap();
    assert!((40.0..41.5).contains(&lat) && (-75.0..-73.5).contains(&lon), "{lat},{lon} (New Jersey)");
    assert!(s.pilot_pos.is_some());
    assert_eq!(s.operator_id.as_deref(), Some("FIN87astrdge12k8"));
    assert_eq!(s.rssi, Some(-71));
    assert_eq!(dec.frames_ignored, 0);
}

#[test]
fn ble_without_remote_id_is_ignored() {
    // Un advertising qualunque (flags + nome): niente Remote ID.
    let adv = [0x02, 0x01, 0x06, 0x05, 0x09, b'T', b'e', b's', b't'];
    let (seen, dec) = run(&[(0, ble(&adv, -50))], false);
    assert!(seen.is_empty());
    assert_eq!(dec.frames_ignored, 1);
}

#[test]
fn dji_droneid_in_wifi_beacon() {
    let src = [0x60, 0x60, 0x1f, 0x01, 0x02, 0x03];
    let frames: Vec<_> =
        (0..5u64).map(|i| (i * 100, RawFrame::Wifi { frame: common::dji_beacon(src), rssi: Some(-80) })).collect();
    let (seen, _) = run(&frames, false);
    assert_eq!(seen.len(), 1, "{seen:?}");
    let s = seen.values().next().unwrap();
    assert!(s.id_known);
    assert!(s.model.as_deref().unwrap_or("").to_lowercase().contains("mavic"), "{:?}", s.model);
    assert!(s.drone_pos.is_some() && s.pilot_pos.is_some());
    assert!(s.drone_alt_m.is_some());
}

#[test]
fn opendroneid_wifi_beacon_sample_is_plausible() {
    let (seen, _) = run(&common::pcap_frames("odid_wifi_bcn_sample.pcap"), true);
    let s = &seen["MFG1A0123456789"];
    assert_eq!(s.transport, Transport::WifiBeacon);
    assert_eq!(s.verdict, Verdict::Plausible);
    assert!(s.drone_pos.is_some() && s.pilot_pos.is_some());
}

#[test]
fn opendroneid_beacon_and_nan_without_basic_id() {
    // Il campione non trasmette Basic ID: deve comparire comunque (e' un
    // fatto da documentare), con chiave NOID-<mac>.
    let (seen, dec) = run(&common::pcap_frames("odid_wifi_sample.pcap"), true);
    assert_eq!(seen.len(), 1);
    let (k, s) = seen.iter().next().unwrap();
    assert!(k.starts_with("NOID-") && !s.id_known);
    assert_eq!(dec.frames_ok, 42); // 21 beacon + 21 NAN
}

#[test]
fn opendroneid_bt5_long_range_sample() {
    let (seen, _) = run(&common::pcap_frames("odid_bt5_lr_sample.pcapng"), true);
    let s = &seen["SSEVTFG93700070"];
    assert_eq!(s.transport, Transport::Bluetooth5);
    assert_ne!(s.verdict, Verdict::Spoofed);
}

#[test]
fn known_spoofers_are_flagged_spoofed() {
    for (file, min_drones, tool) in [
        ("spoof/cdc_wifi_random3.pcap", 3, "cyber-defence-campus/droneRemoteIDSpoofer"),
        ("spoof/cdc_ble_legacy_random2.pcap", 2, "cyber-defence-campus/droneRemoteIDSpoofer"),
        ("spoof/jjshoots_esp8266_beacon_1drone.pcap", 1, "jjshoots/RemoteIDSpoofer"),
    ] {
        let (seen, _) = run(&common::pcap_frames(file), true);
        assert!(seen.len() >= min_drones, "{file}: {seen:?}");
        for (k, s) in &seen {
            assert_eq!(s.verdict, Verdict::Spoofed, "{file} {k}: {}", s.reasons);
            assert_eq!(s.spoofer, Some(tool), "{file} {k}");
        }
    }
}

/// The capture pre-filter (run inside the Wi-Fi task on the device) must
/// let through every frame that carries Remote ID, and drop the ordinary
/// beacons of nearby access points.
#[test]
fn wifi_prefilter_on_real_captures() {
    use sentinel_core::capture::wifi_is_candidate;
    for file in [
        "odid_wifi_sample.pcap",
        "odid_wifi_bcn_sample.pcap",
        "spoof/cdc_wifi_random3.pcap",
        "spoof/jjshoots_esp8266_beacon_1drone.pcap",
    ] {
        let (mut kept, mut dropped) = (0, 0);
        for (_, raw) in common::pcap_frames(file) {
            let RawFrame::Wifi { frame, .. } = &raw else { continue };
            let has_rid = remoteid::wifi::parse_frame(frame).is_ok();
            let kept_it = wifi_is_candidate(frame);
            assert!(!has_rid || kept_it, "{file}: Remote ID frame dropped by the pre-filter");
            if kept_it {
                kept += 1;
            } else {
                dropped += 1;
            }
        }
        assert!(kept > 0, "{file}");
        if file == "odid_wifi_sample.pcap" {
            assert_eq!((kept, dropped), (42, 21), "the 21 plain beacons must be filtered out");
        }
    }
    assert!(wifi_is_candidate(&common::dji_beacon([1, 2, 3, 4, 5, 6])));
}

#[test]
fn ble_prefilter_and_reassembly() {
    use sentinel_core::capture::{ble_is_candidate, FragStatus, Reassembler};
    for f in captures::ADV_FRAMES {
        assert!(ble_is_candidate(f));
    }
    assert!(!ble_is_candidate(&[0x02, 0x01, 0x06, 0x03, 0x03, 0x0f, 0x18]));

    // A BT5 message pack split across a chain still decodes once reassembled.
    let frames = common::pcap_frames("odid_bt5_lr_sample.pcapng");
    let RawFrame::Ble { addr, adv, .. } = &frames[0].1 else { panic!() };
    let mut r = Reassembler::new();
    let (a, b) = adv.split_at(adv.len() / 2);
    assert_eq!(r.push(*addr, 3, FragStatus::Incomplete, a), None);
    let whole = r.push(*addr, 3, FragStatus::Complete, b).unwrap();
    assert_eq!(&whole, adv);
    assert!(ble_is_candidate(&whole));
}
