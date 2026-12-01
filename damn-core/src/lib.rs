//! D.A.M.N. (Drone Activity Monitoring Node) — logica indipendente dalla board.
//!
//! Tutto cio' che non tocca la radio ne' l'hardware vive qui ed e' testato
//! con `cargo test` sul laptop. Il firmware ESP32-S3 (`../firmware`) fornisce
//! solo: frame catturati ([`decode::RawFrame`]), uptime, filesystem montato
//! (path VFS), Wi-Fi/NTP/HTTP ([`app::Platform`]).
//!
//! Ricevitore puramente passivo: nulla qui trasmette sul canale radio dei
//! droni.

#![forbid(unsafe_code)]

pub mod app;
pub mod capture;
pub mod clock;
pub mod config;
pub mod decode;
pub mod drone_table;
pub mod evidence;
pub mod fixtures;
pub mod fsutil;
pub mod notify;
pub mod outbox;
pub mod range;
pub mod snooze;
pub mod storage;
pub mod telegram;
pub mod webhook;

pub use remoteid;
pub use remoteid::{Transmitter, Transport, Verdict};
