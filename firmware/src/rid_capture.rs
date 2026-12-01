//! Live radio capture -> [`RawFrame`] on a bounded channel.
//!
//! - **BLE**: NimBLE extended discovery (`ble_gap_ext_disc`), passive, on
//!   both the 1M PHY (legacy + BT5 extended advertising) and the coded PHY
//!   (BT5 Long Range), half of the radio time (see [`SCAN_WINDOW`]).
//!   Chained advertising fragments are reassembled.
//! - **Wi-Fi**: promiscuous mode on one channel, management frames only.
//!   Only beacons carrying a Remote ID / DJI vendor element and NAN service
//!   discovery frames are copied out of the Wi-Fi task.
//!
//! The ESP-IDF callbacks run on the NimBLE host task and on the Wi-Fi task:
//! they only copy bytes and `try_send`. When the channel is full the frame is
//! dropped and counted ([`stats`]); nothing ever blocks the radio.
//!
//! Frames of the range tester (`tools/range-tester`, not Remote ID) are
//! recognised first and gathered per spot ([`range_tick`]).
//!
//! Receive-only: nothing here transmits.
//!
//! Map used: `src/ble_scan.rs` of Mattbusel/remoteid-esp32 (MIT) for the
//! flow "radio -> advertising bytes -> decoder"; rewritten for ESP-IDF/NimBLE.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use esp_idf_svc::ble::BleDriver;
use esp_idf_svc::ble::HostEvent;
use esp_idf_svc::sys;
use damn_core::capture::{ble_is_candidate, wifi_is_candidate, FragStatus, Reassembler};
use damn_core::decode::RawFrame;
use damn_core::range::{self, Radio, RangeMonitor, RangeReport};

/// A captured frame with its uptime (ms).
pub type Captured = (u64, RawFrame);

struct Sink {
    tx: SyncSender<Captured>,
    boot: Instant,
}

static SINK: OnceLock<Sink> = OnceLock::new();

static BLE_SEEN: AtomicU32 = AtomicU32::new(0);
static WIFI_SEEN: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);
static SCAN_RESTARTS: AtomicU32 = AtomicU32::new(0);

/// Counters since boot: (BLE frames forwarded, Wi-Fi frames forwarded,
/// frames dropped because the channel was full, BLE scan (re)starts).
pub fn stats() -> (u32, u32, u32, u32) {
    (
        BLE_SEEN.load(Ordering::Relaxed),
        WIFI_SEEN.load(Ordering::Relaxed),
        DROPPED.load(Ordering::Relaxed),
        SCAN_RESTARTS.load(Ordering::Relaxed),
    )
}

/// Must be called once before starting BLE or Wi-Fi capture.
pub fn init(tx: SyncSender<Captured>, boot: Instant) {
    let _ = SINK.set(Sink { tx, boot });
}

fn push(raw: RawFrame, counter: &AtomicU32) {
    let Some(sink) = SINK.get() else { return };
    let now = sink.boot.elapsed().as_millis() as u64;
    match sink.tx.try_send((now, raw)) {
        Ok(()) => {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// --------------------------------------------------------- range test ----

/// Frames of the range tester (`tools/range-tester`): gathered here, never
/// sent to the decoder.
static RANGE: Mutex<Option<RangeMonitor>> = Mutex::new(None);
static RANGE_SEEN: AtomicU32 = AtomicU32::new(0);

fn range_probe(spot: u16, radio: Radio, rssi: Option<i8>) {
    let Some(sink) = SINK.get() else { return };
    let now = sink.boot.elapsed().as_millis() as u64;
    RANGE_SEEN.fetch_add(1, Ordering::Relaxed);
    let mut m = RANGE.lock().unwrap_or_else(|e| e.into_inner());
    m.get_or_insert_with(RangeMonitor::new).on_probe(spot, radio, rssi, now);
}

/// Range test spots whose gathering time is over (pipeline thread, 1 Hz).
pub fn range_tick(now_ms: u64) -> Vec<RangeReport> {
    let mut m = RANGE.lock().unwrap_or_else(|e| e.into_inner());
    m.as_mut().map(|m| m.tick(now_ms)).unwrap_or_default()
}

/// Range tester frames received since boot.
pub fn range_frames() -> u32 {
    RANGE_SEEN.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------- BLE ----

/// Partial chained advertising data (only touched by the NimBLE host task;
/// the mutex is for Rust's sake).
static FRAGMENTS: Mutex<Option<Reassembler>> = Mutex::new(None);

/// BLE scan interval and window (units of 0.625 ms). The controller opens
/// one window per PHY (1M, then coded) in every interval, so Bluetooth gets
/// 2 x window / interval of the one radio and Wi-Fi capture the rest.
///
/// Measured on the desk with the range tester (frames caught in 10 s, ~100
/// sent per radio): window = interval gave BLE ~45 / coded ~45 / Wi-Fi 1-3
/// (Wi-Fi starved); 25% per PHY gives ~22 / ~22 / ~45; 5% gives ~5 / ~3 /
/// ~85. 25% per PHY (50% Bluetooth, 50% Wi-Fi) is the balance: still ~2
/// BLE frames/s per PHY, while DJI Wi-Fi Remote ID becomes visible.
const SCAN_ITVL: u16 = 0x50; // 50 ms
const SCAN_WINDOW: u16 = 0x14; // 12.5 ms per PHY

/// Coded PHY scanning was refused once: scan on 1M only from then on.
static CODED_REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts NimBLE and keeps an extended passive scan running forever
/// (restarted on host sync and whenever it completes).
pub fn start_ble(driver: &BleDriver<'static>) -> Result<(), sys::EspError> {
    driver.host_subscribe(|event| match event {
        HostEvent::Sync => start_scan(),
        HostEvent::Reset { reason } => log::warn!("NimBLE host reset (reason {reason}), waiting for sync"),
    });
    driver.start()
}

fn start_scan() {
    let mut own_addr_type: u8 = 0;
    // SAFETY: FFI to NimBLE, called from the host task (sync / disc
    // complete callbacks); arguments are plain values and stack pointers
    // that outlive the call (NimBLE copies the params).
    let rc = unsafe { sys::ble_hs_id_infer_auto(0, &mut own_addr_type) };
    if rc != 0 {
        log::error!("BLE: ble_hs_id_infer_auto failed rc={rc}");
        return;
    }
    let mut uncoded = sys::ble_gap_ext_disc_params { itvl: SCAN_ITVL, window: SCAN_WINDOW, ..Default::default() };
    uncoded.set_passive(1);
    let mut coded = sys::ble_gap_ext_disc_params { itvl: SCAN_ITVL, window: SCAN_WINDOW, ..Default::default() };
    coded.set_passive(1);
    // duration 0 = forever, no duplicate filtering: Remote ID repeats the
    // same address with changing content and we need every frame.
    let scan = |coded_params: *const sys::ble_gap_ext_disc_params| unsafe {
        sys::ble_gap_ext_disc(own_addr_type, 0, 0, 0, 0, 0, &uncoded, coded_params, Some(gap_event), core::ptr::null_mut())
    };
    SCAN_RESTARTS.fetch_add(1, Ordering::Relaxed);
    if !CODED_REFUSED.load(Ordering::Relaxed) {
        let rc = scan(&coded);
        if rc == 0 {
            log::info!("BLE: extended passive scan running (1M + coded PHY / Long Range)");
            return;
        }
        log::warn!("BLE: scan with coded PHY refused (rc={rc}), falling back to 1M only: no BT5 Long Range");
        CODED_REFUSED.store(true, Ordering::Relaxed);
    }
    let rc = scan(core::ptr::null());
    if rc != 0 {
        log::error!("BLE: ble_gap_ext_disc failed rc={rc}");
    } else {
        log::info!("BLE: extended passive scan running (1M PHY only)");
    }
}

/// NimBLE GAP callback (host task).
unsafe extern "C" fn gap_event(event: *mut sys::ble_gap_event, _arg: *mut core::ffi::c_void) -> core::ffi::c_int {
    // SAFETY: NimBLE passes a valid event for the duration of the call.
    let event = unsafe { &*event };
    match event.type_ as u32 {
        sys::BLE_GAP_EVENT_EXT_DISC => {
            // SAFETY: the union member matches the event type.
            let d = unsafe { &event.__bindgen_anon_1.ext_disc };
            let data: &[u8] = if d.data.is_null() || d.length_data == 0 {
                &[]
            } else {
                // SAFETY: NimBLE guarantees `length_data` bytes at `data`.
                unsafe { core::slice::from_raw_parts(d.data, d.length_data as usize) }
            };
            on_ext_report(d.addr.val, d.sid, d.data_status as u32, data, d.rssi);
        }
        sys::BLE_GAP_EVENT_DISC_COMPLETE => start_scan(),
        _ => {}
    }
    0
}

fn on_ext_report(addr: [u8; 6], sid: u8, status: u32, data: &[u8], rssi: i8) {
    // NimBLE stores addresses little-endian; use air order like captures.
    let mut a = addr;
    a.reverse();
    let status = match status {
        sys::BLE_GAP_EXT_ADV_DATA_STATUS_INCOMPLETE => FragStatus::Incomplete,
        sys::BLE_GAP_EXT_ADV_DATA_STATUS_TRUNCATED => FragStatus::Truncated,
        _ => FragStatus::Complete,
    };
    let whole = {
        let mut r = FRAGMENTS.lock().unwrap_or_else(|e| e.into_inner());
        r.get_or_insert_with(Reassembler::new).push(a, sid, status, data)
    };
    if let Some(adv) = whole {
        let rssi = (rssi != 127).then_some(rssi);
        if let Some((spot, radio)) = range::ble_probe(&adv) {
            range_probe(spot, radio, rssi);
        } else if ble_is_candidate(&adv) {
            // Keep ordinary phones/earbuds out of the channel.
            push(RawFrame::Ble { addr: a, adv, rssi }, &BLE_SEEN);
        }
    }
}

// -------------------------------------------------------------- Wi-Fi ----

/// Starts (`true`) or stops promiscuous capture. Wi-Fi must be started.
pub fn wifi_promiscuous(enable: bool, channel: u8) -> Result<(), sys::EspError> {
    // SAFETY: plain FFI calls on an initialised and started Wi-Fi driver.
    unsafe {
        if enable {
            let filter = sys::wifi_promiscuous_filter_t { filter_mask: sys::WIFI_PROMIS_FILTER_MASK_MGMT };
            sys::esp!(sys::esp_wifi_set_promiscuous_filter(&filter))?;
            sys::esp!(sys::esp_wifi_set_promiscuous_rx_cb(Some(wifi_rx)))?;
            sys::esp!(sys::esp_wifi_set_channel(channel, sys::wifi_second_chan_t_WIFI_SECOND_CHAN_NONE))?;
            sys::esp!(sys::esp_wifi_set_promiscuous(true))?;
        } else {
            sys::esp!(sys::esp_wifi_set_promiscuous(false))?;
        }
    }
    Ok(())
}

/// Promiscuous RX callback (Wi-Fi task): filter hard, copy little.
unsafe extern "C" fn wifi_rx(buf: *mut core::ffi::c_void, kind: sys::wifi_promiscuous_pkt_type_t) {
    if kind != sys::wifi_promiscuous_pkt_type_t_WIFI_PKT_MGMT || buf.is_null() {
        return;
    }
    // SAFETY: for WIFI_PKT_MGMT the driver passes a wifi_promiscuous_pkt_t
    // whose payload holds `sig_len` bytes (FCS included).
    let pkt = unsafe { &*(buf as *const sys::wifi_promiscuous_pkt_t) };
    let len = pkt.rx_ctrl.sig_len() as usize;
    let rssi = pkt.rx_ctrl.rssi() as i8;
    let frame = unsafe { core::slice::from_raw_parts(pkt.payload.as_ptr(), len) };
    let frame = &frame[..len.saturating_sub(4)]; // drop FCS
    if let Some(spot) = range::wifi_probe(frame) {
        range_probe(spot, Radio::Wifi, Some(rssi));
    } else if wifi_is_candidate(frame) {
        push(RawFrame::Wifi { frame: frame.to_vec(), rssi: Some(rssi) }, &WIFI_SEEN);
    }
}
