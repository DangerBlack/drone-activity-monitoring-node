//! D.A.M.N. (Drone Activity Monitoring Node) — ESP32-S3 firmware (std / ESP-IDF).
//!
//! Boot sequence (CLAUDE.md §6):
//! 1. self-test: decode + trust on baked-in real frames;
//! 2. mount the SD card, then the internal-flash fallback (`/flash`). No
//!    card -> run on the fallback (config copied there at the last boot
//!    with the card), alert the user, keep the healthcheck on `/fail`.
//!    Card back -> evidence and pending notifications are moved to it;
//! 3. LOAD_CONFIG and LOAD_STATE (outbox, snooze, boot id);
//! 4. start capture: Wi-Fi promiscuous + BLE extended scan;
//! 5. pipeline thread (LISTENING): frames -> decode -> table -> log -> outbox;
//! 6. main thread: WIFI_SERVICE windows when due (the first one is the
//!    cold-start NTP sync).
//!
//! All the logic is in `damn-core`; this crate is only hardware.
//! Receive-only: never transmits on the drones' channels.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use esp_idf_svc::ble::BleDriver;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use damn_core::app::{self, Layout, NetService, Pipeline, Platform};
use damn_core::config::{self, Config};

mod flash;
mod platform;
mod rid_capture;
mod sd;
mod selftest;

/// Captured frames waiting for the pipeline. At ~50 frames/s per drone this
/// is several seconds of headroom.
const CHANNEL_DEPTH: usize = 256;

/// Stack of the pipeline thread: self-test, then decoder + APPEAR/DEPART
/// handling (log, outbox, notification texts). Measured on hardware: the
/// decoder alone ~28 KB (20 KB overflowed and corrupted the heap), peak
/// ~43.5 KB after the first DEPART. The `alive` line reports what is left
/// (`stack_free`). It must be internal RAM (the pipeline writes to the
/// internal flash when the SD is missing, which a PSRAM stack cannot do).
const PIPELINE_STACK: usize = 64 * 1024;

/// Work handed to the pipeline thread once the rest of the system is up.
type PipelineJob = Box<dyn FnOnce() + Send>;

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    let boot = Instant::now();
    log::info!("damn-fw {} starting (ESP32-S3, std/esp-idf)", env!("CARGO_PKG_VERSION"));

    // The pipeline thread is created first, while the internal RAM is still
    // unfragmented: after Wi-Fi, BLE and the outbox are loaded there is no
    // 48 KB block left (seen on hardware: "pthread: Failed to create task").
    // It runs the self-test (the decoder needs more stack than the 20 KB main
    // task), then waits for its job.
    let (job_tx, job_rx) = std::sync::mpsc::sync_channel::<PipelineJob>(1);
    std::thread::Builder::new()
        .name("pipeline".into())
        .stack_size(PIPELINE_STACK)
        .spawn(move || {
            selftest::run();
            match job_rx.recv() {
                Ok(job) => job(),
                Err(_) => log::error!("pipeline job never arrived"),
            }
        })
        .expect("spawn pipeline thread");

    let p = Peripherals::take().expect("peripherals taken twice");
    let sysloop = EspSystemEventLoop::take().expect("system event loop");
    let nvs = EspDefaultNvsPartition::take().ok();

    // --- storage: SD, internal fallback ----------------------------------
    // SD first: its driver claims FAT drive 0.
    let sd = sd::mount(sd::SdPins {
        spi: p.spi2,
        sck: p.pins.gpio12,
        mosi: p.pins.gpio11,
        miso: p.pins.gpio13,
        cs: p.pins.gpio10,
    });
    let flash_ok = match flash::mount() {
        Ok(()) => true,
        Err(e) => {
            log::error!("internal flash FAT mount failed: {e} (no fallback storage)");
            false
        }
    };
    let sd_layout = Layout::new(std::path::Path::new(sd::MOUNT_POINT));
    let fb_layout = Layout::new(std::path::Path::new(flash::MOUNT_POINT));
    let (_sd_mount, layout, sd_error) = match sd {
        Ok(m) => (Some(m), sd_layout, None),
        Err(e) if flash_ok => {
            log::error!("SD mount failed ({e}): running on internal flash");
            (None, fb_layout.clone(), Some(e.to_string()))
        }
        Err(e) => restart_later(&format!("SD mount failed ({e}) and no internal fallback: check card and wiring")),
    };
    let on_sd = sd_error.is_none();
    let mut adopted = None;
    if on_sd && flash_ok {
        match app::adopt_fallback(&fb_layout, &layout) {
            Ok(a) if a.log_files > 0 || a.notifications > 0 => {
                log::warn!("moved from internal flash to SD: {a:?}");
                adopted = Some(a);
            }
            Ok(_) => {}
            Err(e) => log::error!("cannot move internal-flash evidence to SD: {e} (left in place)"),
        }
    }

    // --- LOAD_CONFIG ------------------------------------------------------
    let (cfg, warnings) = config::load(&layout.config());
    for w in &warnings {
        if w.message.starts_with("ERROR") {
            log::error!("{w}");
        } else {
            log::warn!("{w}");
        }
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
    if on_sd && flash_ok {
        if let Err(e) = app::mirror_to_fallback(&layout, &fb_layout) {
            log::error!("cannot copy config to internal flash: {e}");
        }
    }
    let now = shared.now(ms(boot));
    if let Some(a) = adopted {
        shared.log_system(
            now,
            "STORAGE",
            &format!("adopted from internal flash: log_files={} notifications={}", a.log_files, a.notifications),
        );
        app::lock(&shared.storage).set_boot_alert(format!(
            "✅ SD card available again.\nRecovered from internal memory: {} evidence files (in logs/{}/) \
             and {} pending notifications.",
            a.log_files,
            app::ADOPTED_LOGS,
            a.notifications
        ));
    }
    if let Some(err) = &sd_error {
        shared.log_system(now, "STORAGE", &format!("boot without SD ({err}): evidence on internal flash"));
        app::lock(&shared.storage).set_degraded(format!(
            "⚠️ SD card not readable at boot ({err}).\nEvidence is being saved to internal memory \
             (about 9 MB) and will be copied to the card when it is back.\nCheck the card and the wires, then \
             power the device off and on."
        ));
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
    start_pipeline(job_tx, &cfg, shared.clone(), rx, boot, !cfg.has_notifier());

    // --- WIFI_SERVICE (this thread) --------------------------------------
    let mut net = NetService::new(&cfg, &layout, shared.clone());
    // "Online" notice once per configuration: a boot loop does not flood.
    if net.config_is_new() {
        let boot_no = damn_core::fsutil::read_u64(&layout.boot_counter()).ok().flatten().unwrap_or(0);
        let storage = if on_sd { "SD card" } else { "internal flash (SD card missing!)" };
        log::info!("new configuration {}: announcing it", net.config_id());
        let text = damn_core::notify::online_text(&cfg, env!("CARGO_PKG_VERSION"), boot_no, storage, net.config_id());
        net.announce_online(text);
    }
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
        if on_sd && storage_restart_due(&shared, plat.mono_ms()) {
            restart_now("SD failing for too long: restarting to re-initialise the card");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The card has been failing for `RESTART_AFTER_MS`: restart (re-initialises
/// the card, or boots on the internal fallback). Not while a drone is being
/// tracked, unless the outage keeps going for 30 more minutes.
fn storage_restart_due(shared: &app::Shared, now: u64) -> bool {
    let st = app::lock(&shared.storage);
    st.restart_due(now)
        && (shared.drones_present.load(Ordering::Relaxed) == 0 || st.restart_due(now.saturating_sub(30 * 60_000)))
}

fn start_pipeline(
    job_tx: std::sync::mpsc::SyncSender<PipelineJob>,
    cfg: &Config,
    shared: Arc<app::Shared>,
    rx: std::sync::mpsc::Receiver<rid_capture::Captured>,
    boot: Instant,
    no_notifier: bool,
) {
    let mut pipe = Pipeline::new(cfg, shared.clone());
    job_tx
        .send(Box::new(move || {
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
                    for r in rid_capture::range_tick(now) {
                        log::info!("{}", r.log_note());
                        shared.range_report(shared.now(now), &r);
                    }
                }
                if now - last_beat >= 60_000 {
                    last_beat = now;
                    heartbeat(&pipe, &shared, now);
                    if no_notifier {
                        log::error!("config: {}", config::NO_NOTIFIER);
                    }
                }
            }
        }))
        .expect("pipeline thread gone");
}

fn heartbeat(pipe: &Pipeline, shared: &app::Shared, now: u64) {
    let (ble, wifi, dropped, scans) = rid_capture::stats();
    let d = pipe.decoder();
    // SAFETY: read-only query of the heap allocator.
    let free = unsafe { esp_idf_svc::sys::esp_get_free_heap_size() };
    // SAFETY: read-only query about the calling task (the pipeline thread).
    let stack_free = unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
    log::info!(
        "alive {}s: drones={} tx={} frames ble={ble} wifi={wifi} dropped={dropped} ok={} ignored={} \
         ble_scans={scans} outbox={} mem_queue={} storage={} storage_errors={} heap_free={free} stack_free={stack_free} range_frames={} synced={}",
        now / 1000,
        shared.drones_present.load(Ordering::Relaxed),
        d.transmitters(),
        d.frames_ok,
        d.frames_ignored,
        app::lock(&shared.outbox).len(),
        app::lock(&shared.fallback).len(),
        storage_state(shared),
        app::lock(&shared.storage).total_errors,
        rid_capture::range_frames(),
        app::lock(&shared.clock).is_synced(),
    );
}

fn storage_state(shared: &app::Shared) -> &'static str {
    let st = app::lock(&shared.storage);
    match (st.is_failing(), st.is_degraded()) {
        (true, _) => "FAILING",
        (false, true) => "internal-flash",
        _ => "ok",
    }
}

fn ms(boot: Instant) -> u64 {
    boot.elapsed().as_millis() as u64
}

/// Fatal at boot: log loudly, wait, restart. Better than running blind.
fn restart_later(why: &str) -> ! {
    log::error!("FATAL: {why}. Restarting in 60 s.");
    std::thread::sleep(Duration::from_secs(60));
    restart_now(why)
}

fn restart_now(why: &str) -> ! {
    log::error!("restart: {why}");
    // SAFETY: plain FFI call, does not return.
    unsafe { esp_idf_svc::sys::esp_restart() };
    #[allow(unreachable_code)]
    loop {}
}
