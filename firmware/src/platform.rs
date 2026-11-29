//! [`Platform`] for ESP-IDF: on-demand Wi-Fi station, SNTP and HTTPS.
//!
//! The single Wi-Fi radio is either listening (promiscuous, see
//! `rid_capture`) or connected to the home network, never both (CLAUDE.md
//! §5). `wifi_connect` stops the capture, `wifi_disconnect` restarts it.
//! Bluetooth capture keeps running throughout.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::WifiModem;
use esp_idf_svc::http::client::{Configuration as HttpConfig, EspHttpConnection};
use esp_idf_svc::http::Method;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::{EspSntp, SyncStatus};
use esp_idf_svc::sys::{self, EspError};
use esp_idf_svc::wifi::{AuthMethod, ClientConfiguration, Configuration, EspWifi};
use sentinel_core::app::Platform;
use sentinel_core::config::Config;
use sentinel_core::telegram::{Http, HttpResponse};

use crate::rid_capture;

/// Largest HTTP response body kept (Telegram replies are a few KB).
const MAX_BODY: usize = 64 * 1024;

pub struct EspPlatform {
    wifi: EspWifi<'static>,
    boot: Instant,
    channel: u8,
    connect_timeout: Duration,
    http: EspHttp,
}

impl EspPlatform {
    /// Starts Wi-Fi in station mode (not connected) and turns promiscuous
    /// capture on.
    pub fn new(
        modem: WifiModem<'static>,
        sysloop: EspSystemEventLoop,
        nvs: Option<EspDefaultNvsPartition>,
        cfg: &Config,
        boot: Instant,
    ) -> Result<Self, EspError> {
        let mut wifi = EspWifi::new(modem, sysloop, nvs)?;
        let mut client = ClientConfiguration::default();
        if let Some(ssid) = &cfg.wifi_ssid {
            client.ssid = ssid.as_str().try_into().unwrap_or_default();
            if client.ssid.is_empty() {
                log::error!("wifi_ssid longer than 32 bytes: Wi-Fi disabled");
            }
        }
        match &cfg.wifi_password {
            Some(pw) => {
                client.password = pw.as_str().try_into().unwrap_or_default();
                client.auth_method = AuthMethod::WPA2Personal;
            }
            None => client.auth_method = AuthMethod::None,
        }
        wifi.set_configuration(&Configuration::Client(client))?;
        wifi.start()?;
        rid_capture::wifi_promiscuous(true, cfg.wifi_channel)?;
        log::info!("Wi-Fi: promiscuous capture on channel {}", cfg.wifi_channel);
        Ok(EspPlatform {
            wifi,
            boot,
            channel: cfg.wifi_channel,
            connect_timeout: Duration::from_secs(cfg.wifi_connect_timeout_s),
            http: EspHttp,
        })
    }

    fn resume_capture(&mut self) {
        if let Err(e) = rid_capture::wifi_promiscuous(true, self.channel) {
            log::error!("Wi-Fi: cannot resume promiscuous capture: {e}");
        }
    }
}

impl Platform for EspPlatform {
    fn mono_ms(&self) -> u64 {
        self.boot.elapsed().as_millis() as u64
    }

    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn wifi_connect(&mut self) -> Result<(), String> {
        rid_capture::wifi_promiscuous(false, self.channel).map_err(|e| format!("promiscuous off: {e}"))?;
        let started = Instant::now();
        if let Err(e) = self.wifi.connect() {
            self.resume_capture();
            return Err(format!("connect: {e}"));
        }
        // Wait for association + DHCP.
        while started.elapsed() < self.connect_timeout {
            if self.wifi.is_up().unwrap_or(false) {
                log::info!("Wi-Fi: connected in {} ms", started.elapsed().as_millis());
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = self.wifi.disconnect();
        self.resume_capture();
        Err(format!("no IP within {} s", self.connect_timeout.as_secs()))
    }

    fn wifi_disconnect(&mut self) {
        if let Err(e) = self.wifi.disconnect() {
            log::warn!("Wi-Fi: disconnect: {e}");
        }
        // Give the driver a moment to leave the AP's channel.
        std::thread::sleep(Duration::from_millis(100));
        self.resume_capture();
    }

    fn ntp_sync(&mut self) -> Result<u64, String> {
        let sntp = EspSntp::new_default().map_err(|e| format!("sntp init: {e}"))?;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if sntp.get_sync_status() == SyncStatus::Completed {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?;
                return Ok(now.as_millis() as u64);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("no SNTP answer within 10 s".into())
    }

    fn http(&mut self) -> &mut dyn Http {
        &mut self.http
    }
}

/// HTTPS client. Error strings never contain the URL (it holds the bot
/// token).
pub struct EspHttp;

impl EspHttp {
    fn request(&mut self, method: Method, url: &str, body: Option<&str>) -> Result<HttpResponse, String> {
        let mut conn = EspHttpConnection::new(&HttpConfig {
            timeout: Some(Duration::from_secs(15)),
            crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
            ..Default::default()
        })
        .map_err(|e| format!("http init: {e}"))?;
        let len = body.map(|b| b.len().to_string());
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(len) = &len {
            headers.push(("Content-Type", "application/json"));
            headers.push(("Content-Length", len.as_str()));
        }
        conn.initiate_request(method, url, &headers).map_err(|e| format!("request: {e}"))?;
        if let Some(b) = body {
            conn.write_all(b.as_bytes()).map_err(|e| format!("write: {e}"))?;
        }
        conn.initiate_response().map_err(|e| format!("response: {e}"))?;
        let status = conn.status();
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = conn.read(&mut buf).map_err(|e| format!("read: {e}"))?;
            if n == 0 || out.len() + n > MAX_BODY {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(HttpResponse { status, body: String::from_utf8_lossy(&out).into_owned() })
    }
}

impl Http for EspHttp {
    fn post_json(&mut self, url: &str, body: &str) -> Result<HttpResponse, String> {
        self.request(Method::Post, url, Some(body))
    }

    fn get(&mut self, url: &str) -> Result<HttpResponse, String> {
        self.request(Method::Get, url, None)
    }
}
