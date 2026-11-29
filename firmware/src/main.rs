//! Drone Remote ID Sentinel — ESP32-S3 firmware (std / ESP-IDF).
//!
//! Boot sequence (CLAUDE.md §6):
//! 1. self-test: decode + trust on baked-in real frames;
//! 2. mount the SD card (missing card -> restart in 60 s: without it there
//!    is neither configuration nor evidence);
//! 3. LOAD_CONFIG (`/sd/config.txt`) and LOAD_STATE (outbox, snooze, boot id);
//! 4. start capture: Wi-Fi promiscuous + BLE extended scan;
//! 5. pipeline thread (LISTENING): frames -> decode -> table -> log -> outbox;
//! 6. main thread: WIFI_SERVICE windows when due (the first one is the
//!    cold-start NTP sync).
//!
//! All the logic is in `sentinel-core`; this crate is only hardware.
//! Receive-only: never transmits on the drones' channels.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use esp_idf_svc::ble::BleDriver;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use sentinel_core::app::{self, Layout, NetService, Pipeline, Platform};
use sentinel_core::config::{self, Config};

mod platform;
mod rid_capture;
mod sd;
mod selftest;

/// Captured frames waiting for the pipeline. At ~50 frames/s per drone this
/// is several seconds of headroom.
const CHANNEL_DEPTH: usize = 256;

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    let boot = Instant::now();
    log::info!("sentinel-fw {} starting (ESP32-S3, std/esp-idf)", env!("CARGO_PKG_VERSION"));

    selftest::run();

    let p = Peripherals::take().expect("peripherals taken twice");
    let sysloop = EspSystemEventLoop::take().expect("system event loop");
    let nvs = EspDefaultNvsPartition::take().ok();

    // --- SD ---------------------------------------------------------------
    let _sd = match sd::mount(sd::SdPins {
        spi: p.spi2,
        sck: p.pins.gpio12,
        mosi: p.pins.gpio11,
        miso: p.pins.gpio13,
        cs: p.pins.gpio10,
    }) {
        Ok(m) => m,
        Err(e) => restart_later(&format!("SD mount failed ({e}): check card and wiring")),
    };
    let layout = Layout::new(std::path::Path::new(sd::MOUNT_POINT));

    // --- LOAD_CONFIG ------------------------------------------------------
    let (cfg, warnings) = config::load(&layout.config());
    for w in &warnings {
        log::warn!("{w}");
    }
    log::info!("config: {cfg:?} mode={:?}", cfg.mode());

    // --- LOAD_STATE -------------------------------------------------------
    let (shared, notes) = match app::boot(&layout, &cfg, ms(boot)) {
        Ok(x) => x,
        Err(e) => restart_later(&format!("cannot load state from SD: {e}")),
    };
    for n in &notes {
        log::info!("{n}");
    }

    // --- capture ----------------------------------------------------------
    let (tx, rx) = sync_channel::<rid_capture::Captured>(CHANNEL_DEPTH);
    rid_capture::init(tx, boot);

    let (wifi_modem, bt_modem) = p.modem.split();
    let mut plat = match platform::EspPlatform::new(wifi_modem, sysloop, nvs, &cfg, boot) {
        Ok(pl) => pl,
        Err(e) => restart_later(&format!("Wi-Fi init failed: {e}")),
    };
    let ble = match BleDriver::new(bt_modem) {
        Ok(d) => d,
        Err(e) => restart_later(&format!("BLE init failed: {e}")),
    };
    if let Err(e) = rid_capture::start_ble(&ble) {
        log::error!("BLE start failed: {e} (continuing with Wi-Fi only)");
    }

    // --- LISTENING (pipeline thread) -------------------------------------
    spawn_pipeline(&cfg, shared.clone(), rx, boot);

    // --- WIFI_SERVICE (this thread) --------------------------------------
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    loop {
        let now = plat.mono_ms();
        if net.due(now) {
            let rep = net.run_window(&mut plat);
            log::info!(
                "service window: connected={} ntp={:?} health={:?} callbacks={} sent={} dropped_snoozed={} errors={:?}",
                rep.connected,
                rep.ntp,
                rep.health_ok,
                rep.callbacks,
                rep.sent,
                rep.dropped_snoozed,
                rep.errors
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn spawn_pipeline(
    cfg: &Config,
    shared: Arc<app::Shared>,
    rx: std::sync::mpsc::Receiver<rid_capture::Captured>,
    boot: Instant,
) {
    let mut pipe = Pipeline::new(cfg, shared.clone());
    std::thread::Builder::new()
        .name("pipeline".into())
        .stack_size(24 * 1024)
        .spawn(move || {
            let mut last_tick = 0u64;
            let mut last_beat = 0u64;
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok((t, raw)) => {
                        pipe.on_frame(&raw, t);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        log::error!("capture channel closed");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
                let now = ms(boot);
                if now - last_tick >= 1_000 {
                    last_tick = now;
                    pipe.tick(now);
                }
                if now - last_beat >= 60_000 {
                    last_beat = now;
                    heartbeat(&pipe, &shared, now);
                }
            }
        })
        .expect("spawn pipeline thread");
}

fn heartbeat(pipe: &Pipeline, shared: &app::Shared, now: u64) {
    let (ble, wifi, dropped, scans) = rid_capture::stats();
    let d = pipe.decoder();
    // SAFETY: read-only query of the heap allocator.
    let free = unsafe { esp_idf_svc::sys::esp_get_free_heap_size() };
    log::info!(
        "alive {}s: drones={} tx={} frames ble={ble} wifi={wifi} dropped={dropped} ok={} ignored={} \
         ble_scans={scans} outbox={} heap_free={free} synced={}",
        now / 1000,
        shared.drones_present.load(Ordering::Relaxed),
        d.transmitters(),
        d.frames_ok,
        d.frames_ignored,
        app::lock(&shared.outbox).len(),
        app::lock(&shared.clock).is_synced(),
    );
}

fn ms(boot: Instant) -> u64 {
    boot.elapsed().as_millis() as u64
}

/// Fatal at boot: log loudly, wait, restart. Better than running blind.
fn restart_later(why: &str) -> ! {
    log::error!("FATAL: {why}. Restarting in 60 s.");
    std::thread::sleep(Duration::from_secs(60));
    // SAFETY: plain FFI call, does not return.
    unsafe { esp_idf_svc::sys::esp_restart() };
    #[allow(unreachable_code)]
    loop {}
}
