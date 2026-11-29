//! Drone Remote ID Sentinel — firmware ESP32-S3 (std / ESP-IDF).
//!
//! M1: bring-up, "alive" su seriale, autotest decode+trust sul target con i
//! frame reali di `sentinel_core::fixtures` (M0/M3 sul chip vero).
//!
//! La logica sta tutta in `sentinel-core` (testata sul laptop); qui ci sono
//! solo: bring-up, cattura radio, mount SD, Wi-Fi/NTP/HTTP.
//! Ricevitore puramente passivo: mai trasmettere sul canale dei droni.

use std::time::{Duration, Instant};

mod selftest;

fn main() {
    // Necessario con esp-idf-sys: applica le patch di runtime.
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let boot = Instant::now();
    log::info!("sentinel-fw {} alive (ESP32-S3, std/esp-idf)", env!("CARGO_PKG_VERSION"));

    selftest::run();

    loop {
        log::info!("alive, uptime {} s", boot.elapsed().as_secs());
        std::thread::sleep(Duration::from_secs(10));
    }
}
