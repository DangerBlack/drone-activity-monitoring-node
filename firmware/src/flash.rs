//! Internal-flash FAT (`storage` partition, wear-levelled) mounted at
//! [`MOUNT_POINT`].
//!
//! Always mounted, after the SD card (the SD driver claims FAT drive 0):
//! - with the SD card: receives a copy of `config.txt` and the boot counter,
//!   so that a later boot without the card still has Wi-Fi/Telegram;
//! - without the SD card: holds the evidence log and the outbox until the
//!   card is back, then `app::adopt_fallback` moves everything to the card.
//!
//! Formatted automatically on first use.

use esp_idf_svc::sys::{self, EspError};

pub const MOUNT_POINT: &str = "/flash";
const PARTITION: &core::ffi::CStr = c"storage";
const BASE: &core::ffi::CStr = c"/flash";

pub fn mount() -> Result<(), EspError> {
    let cfg = sys::esp_vfs_fat_mount_config_t {
        format_if_mount_failed: true,
        max_files: 8,
        allocation_unit_size: 4096,
        disk_status_check_enable: false,
        use_one_fat: false,
    };
    let mut handle: sys::wl_handle_t = 0;
    // SAFETY: FFI; the strings are 'static C strings, `cfg` and `handle`
    // outlive the call. The mount stays for the whole uptime (never
    // unmounted), so the handle is not needed afterwards.
    sys::esp!(unsafe { sys::esp_vfs_fat_spiflash_mount_rw_wl(BASE.as_ptr(), PARTITION.as_ptr(), &cfg, &mut handle) })
}
