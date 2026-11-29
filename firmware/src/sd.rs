//! microSD over SPI, mounted as FAT at [`MOUNT_POINT`] (ESP-IDF VFS).
//!
//! Pins are the CLAUDE.md §4 defaults and are fixed at compile time:
//! `config.txt` lives on the card itself, so it cannot choose the pins used
//! to read it.
//!
//! | SD module | ESP32-S3 |
//! |---|---|
//! | MISO | GPIO13 |
//! | MOSI | GPIO11 |
//! | SCK  | GPIO12 |
//! | CS   | GPIO10 |

use esp_idf_svc::fs::fatfs::Fatfs;
use esp_idf_svc::hal::gpio::{AnyIOPin, Gpio10, Gpio11, Gpio12, Gpio13};
use esp_idf_svc::hal::sd::spi::SdSpiHostDriver;
use esp_idf_svc::hal::sd::{SdCardConfiguration, SdCardDriver};
use esp_idf_svc::hal::spi::{config::DriverConfig, Dma, SpiDriver, SPI2};
use esp_idf_svc::io::vfs::MountedFatfs;
use esp_idf_svc::sys::EspError;

pub const MOUNT_POINT: &str = "/sd";

pub type Mounted = MountedFatfs<Fatfs<SdCardDriver<SdSpiHostDriver<'static, SpiDriver<'static>>>>>;

pub struct SdPins {
    pub spi: SPI2<'static>,
    pub sck: Gpio12<'static>,
    pub mosi: Gpio11<'static>,
    pub miso: Gpio13<'static>,
    pub cs: Gpio10<'static>,
}

/// Mounts the card. Keep the returned value alive for as long as the files
/// are used (dropping it unmounts).
pub fn mount(p: SdPins) -> Result<Mounted, EspError> {
    let spi = SpiDriver::new(p.spi, p.sck, p.mosi, Some(p.miso), &DriverConfig::default().dma(Dma::Auto(4096)))?;
    let host = SdSpiHostDriver::new(spi, Some(p.cs), AnyIOPin::none(), AnyIOPin::none(), AnyIOPin::none(), None)?;
    let card = SdCardDriver::new_spi(host, &SdCardConfiguration::new())?;
    let fatfs = Fatfs::new_sdcard(0, card)?;
    // Up to 8 files open at once (log, outbox, markers, state, tmp).
    MountedFatfs::mount(fatfs, MOUNT_POINT, 8)
}
