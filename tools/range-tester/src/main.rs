//! D.A.M.N. range tester.
//!
//! Walk around the place with this board: at each spot press BOOT. For
//! 15 s it transmits, at full power, on the radios drones use for Remote ID:
//!
//! - Bluetooth 1M PHY (legacy advertising, like BT4 Remote ID);
//! - Bluetooth coded PHY (BT5 Long Range, extended advertising);
//! - a Wi-Fi beacon (an access point named `DAMN-RANGE-<spot>`, channel 6).
//!
//! The receiver recognises these signals (`damn-core/src/range.rs`) and
//! sends one Telegram/webhook report per spot with the RSSI of each radio.
//! No report within a minute = not heard from there.
//!
//! These are ordinary Bluetooth / Wi-Fi signals, NOT Remote ID: nothing here
//! pretends to be a drone. BLE payload: manufacturer data, company id 0xFFFF
//! (Bluetooth SIG "for testing"), `DMNR`, spot (u16 LE), radio (1 = 1M,
//! 2 = coded).
//!
//! LED (GPIO2) on while transmitting. Pressing BOOT again during the 15 s
//! moves on to the next spot.
//!
//! Built with `--features auto` it starts a new spot every 30 s by itself
//! (desk measurements, e.g. tuning the receiver's radio coexistence).

use std::time::{Duration, Instant};

use esp_idf_svc::ble::{BleDriver, HostEvent};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{PinDriver, Pull};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{AccessPointConfiguration, AuthMethod, Configuration, EspWifi};

/// Transmission time per spot.
const BURST: Duration = Duration::from_secs(15);
/// Must match the receiver's `wifi_channel` (default 6).
const WIFI_CHANNEL: u8 = 6;
/// Instance 0: legacy PDU on 1M. Instance 1: extended, coded PHY.
const INST_1M: u8 = 0;
const INST_CODED: u8 = 1;
/// Advertising interval: 100 ms (units of 0.625 ms).
const ADV_ITVL: u32 = 160;

static BLE_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    log::info!("D.A.M.N. range tester: press BOOT at each spot (transmits {} s)", BURST.as_secs());

    let p = Peripherals::take().expect("peripherals");
    let sysloop = EspSystemEventLoop::take().expect("event loop");
    let nvs = EspDefaultNvsPartition::take().ok();

    let button = PinDriver::input(p.pins.gpio0, Pull::Up).expect("BOOT button");
    let mut led = PinDriver::output(p.pins.gpio2).expect("LED");
    let _ = led.set_low();

    let (wifi_modem, bt_modem) = p.modem.split();
    let mut wifi = EspWifi::new(wifi_modem, sysloop, nvs).expect("Wi-Fi init");
    let ble = BleDriver::new(bt_modem).expect("BLE init");
    ble.host_subscribe(|event| match event {
        HostEvent::Sync => {
            BLE_READY.store(true, std::sync::atomic::Ordering::SeqCst);
            log::info!("BLE ready");
        }
        HostEvent::Reset { reason } => log::warn!("NimBLE reset (reason {reason})"),
    });
    ble.start().expect("BLE start");

    let mut spot: u16 = 0;
    let mut until: Option<Instant> = None;
    let mut was_pressed = false;
    let mut idle_since = Instant::now();
    loop {
        let pressed = button.is_low();
        // Bench mode: behave as if BOOT were pressed 15 s after each burst.
        let auto = cfg!(feature = "auto") && until.is_none() && idle_since.elapsed() >= BURST;
        if (pressed && !was_pressed) || auto {
            spot = spot.wrapping_add(1);
            log::info!("spot {spot}: transmitting for {} s", BURST.as_secs());
            stop_all(&mut wifi);
            start_ble(spot);
            start_wifi(&mut wifi, spot);
            let _ = led.set_high();
            until = Some(Instant::now() + BURST);
        }
        was_pressed = pressed;
        if until.is_some_and(|t| Instant::now() >= t) {
            stop_all(&mut wifi);
            let _ = led.set_low();
            until = None;
            idle_since = Instant::now();
            log::info!("spot {spot}: done, walk to the next spot and press BOOT");
        }
        std::thread::sleep(Duration::from_millis(30)); // also debounces
    }
}

fn payload(spot: u16, radio: u8) -> Vec<u8> {
    let s = spot.to_le_bytes();
    let m = [0xFF, 0xFF, 0xFF, b'D', b'M', b'N', b'R', s[0], s[1], radio];
    let mut ad = vec![m.len() as u8];
    ad.extend_from_slice(&m);
    ad
}

fn start_ble(spot: u16) {
    if !BLE_READY.load(std::sync::atomic::Ordering::SeqCst) {
        log::error!("BLE not ready yet: Bluetooth skipped for this spot");
        return;
    }
    for (inst, coded) in [(INST_1M, false), (INST_CODED, true)] {
        let mut prm = sys::ble_gap_ext_adv_params {
            itvl_min: ADV_ITVL,
            itvl_max: ADV_ITVL,
            channel_map: 0, // 0 = all three advertising channels
            own_addr_type: sys::BLE_OWN_ADDR_PUBLIC as u8,
            primary_phy: if coded { sys::BLE_HCI_LE_PHY_CODED } else { sys::BLE_HCI_LE_PHY_1M } as u8,
            secondary_phy: if coded { sys::BLE_HCI_LE_PHY_CODED } else { sys::BLE_HCI_LE_PHY_1M } as u8,
            tx_power: 20, // dBm, the controller picks the closest it can do
            sid: inst,
            ..Default::default()
        };
        prm.set_legacy_pdu(if coded { 0 } else { 1 });
        prm.set_connectable(0);
        prm.set_scannable(0);
        let data = payload(spot, if coded { 2 } else { 1 });
        let mut selected: i8 = 0;
        // SAFETY: FFI to NimBLE with valid pointers that outlive each call;
        // NimBLE copies the params and takes ownership of the mbuf.
        let rc = unsafe {
            sys::ble_gap_ext_adv_configure(inst, &prm, &mut selected, None, core::ptr::null_mut())
        };
        if rc != 0 {
            log::error!("BLE instance {inst}: configure failed rc={rc}");
            continue;
        }
        let rc = unsafe {
            let mbuf = sys::ble_hs_mbuf_from_flat(data.as_ptr() as *const _, data.len() as u16);
            sys::ble_gap_ext_adv_set_data(inst, mbuf)
        };
        if rc != 0 {
            log::error!("BLE instance {inst}: set data failed rc={rc}");
            continue;
        }
        let rc = unsafe { sys::ble_gap_ext_adv_start(inst, 0, 0) };
        if rc != 0 {
            log::error!("BLE instance {inst}: start failed rc={rc}");
        } else {
            log::info!("BLE {}: advertising at {selected} dBm", if coded { "coded PHY (Long Range)" } else { "1M" });
        }
    }
}

fn start_wifi(wifi: &mut EspWifi<'static>, spot: u16) {
    let ap = AccessPointConfiguration {
        ssid: format!("DAMN-RANGE-{spot}").as_str().try_into().unwrap_or_default(),
        channel: WIFI_CHANNEL,
        // Nobody needs to join: WPA2 with a throwaway password.
        auth_method: AuthMethod::WPA2Personal,
        password: "damn-range-tester-not-for-use".try_into().unwrap_or_default(),
        max_connections: 1,
        ..Default::default()
    };
    let r = wifi
        .set_configuration(&Configuration::AccessPoint(ap))
        .and_then(|_| wifi.start())
        // SAFETY: plain FFI call on a started driver; 80 = 20 dBm (0.25 dBm units).
        .and_then(|_| unsafe { sys::esp!(sys::esp_wifi_set_max_tx_power(80)) });
    match r {
        Ok(()) => log::info!("Wi-Fi: beacon DAMN-RANGE-{spot} on channel {WIFI_CHANNEL}"),
        Err(e) => log::error!("Wi-Fi: {e}"),
    }
}

fn stop_all(wifi: &mut EspWifi<'static>) {
    // SAFETY: plain FFI calls; stopping an idle instance just returns an error.
    unsafe {
        sys::ble_gap_ext_adv_stop(INST_1M);
        sys::ble_gap_ext_adv_stop(INST_CODED);
    }
    if wifi.is_started().unwrap_or(false) {
        let _ = wifi.stop();
    }
}
