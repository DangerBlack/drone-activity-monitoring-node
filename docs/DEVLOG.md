# Development log

Newest entries first. Each entry: what was done, decisions taken, what is
still open. The design spec is `CLAUDE.md` (Italian).

## 2026-11-29 — Toolchain installed, first firmware build (M1)

### Done

- Installed `espup`, `ldproxy`, `espflash` 4.7.0 and the Xtensa Rust
  toolchain (channel `esp`, Rust 1.97) with `espup install --targets esp32s3`.
  Before any firmware build: `. ~/export-esp.sh`.
- First firmware build succeeds against **ESP-IDF 5.5.5** (picked by
  `esp-idf-sys` 0.39). Debug image: 858 KB (BT/Wi-Fi drivers not linked yet).
- Checked that every option in `sdkconfig.defaults` ended up in the
  generated `sdkconfig` (octal PSRAM, NimBLE 5.0 + extended advertising,
  coexistence, FAT long file names, certificate bundle, 16 MB flash).

### Problems found and how they were fixed

- **LLVM Xtensa backend crash** while compiling `sentinel-core`:
  `Cannot select: XtensaISD::PCREL_WRAPPER TargetConstantPool [2 x float]`
  inside serde_json's `f32` deserialisation. Present at every opt-level.
  The ESP32-S3 FPU is single precision, so `f32` constants go through the
  path with the bug; `f64` is done in software and avoids it. Workaround:
  the outbox `Payload` uses only `f64` (comment in `outbox.rs`). Rule from
  now on: **do not deserialise `f32` with serde on this target.**
- **`esp-idf-svc` 0.54.2 build error** `cannot find function
  mbuf_from_slice`: its NimBLE `ext_adv_set_data` needs a helper that only
  exists when the NimBLE GATT server is compiled in, which depends on the
  peripheral role. Workaround: `CONFIG_BT_NIMBLE_ROLE_PERIPHERAL=y` and
  `CONFIG_BT_NIMBLE_GATT_SERVER=y`. The firmware still never advertises.

### Open

- Flash on real hardware (board not here yet) and check the self-test output.
- M2 SD mount, M4 live capture, M7/M8 `Platform` implementation.

## 2026-11-29 — Board-independent core + firmware scaffolding

The board has not arrived yet, so the work focused on everything that can be
built and tested without hardware.

### Done

- **`sentinel-core`** crate covering milestones M2–M11 apart from the radio:
  - `config`: parses `config.txt` (`key = value`), compiled defaults,
    warnings instead of errors, degraded modes (no Wi-Fi / no Telegram).
    Secrets are never shown in `Debug` output or warnings.
  - `clock`: uptime + optional NTP offset, SYNCED/UNSYNCED timestamps, drift
    report on resync. No date crate: civil-date conversion is hand-written.
  - `decode`: raw BLE advertising data / raw 802.11 frames -> `Sighting`
    (drone data + trust verdict) via `remoteid::Tracker`. Also handles DJI
    DroneID in Wi-Fi beacons. Modelled on `detector.rs` from
    `Mattbusel/remoteid-esp32`.
  - `drone_table`: APPEAR / TRACK / DEPART keyed by UAS serial, with the
    disappear timeout as hysteresis and throttled TRACK rows.
  - `evidence`: daily CSV log, header with the spec's minimum fields first,
    optional size cap that rolls to `-1`, `-2`, ... and never deletes.
  - `outbox`: at-least-once queue with sent-markers and boot recovery.
  - `snooze`: persistent per-serial snooze table.
  - `telegram` + `notify`: Bot API client over an `Http` trait, message
    rendering (text + drone location + pilot location + snooze button).
  - `app`: `boot` (load state), `Pipeline` (LISTENING), `NetService`
    (WIFI_SERVICE window and its scheduling), `Platform` trait the firmware
    must implement.
- **Tests**: 38 total. Unit tests per module, real-capture tests
  (`tests/fixtures.rs`), and an end-to-end test (`tests/end_to_end.rs`) with
  a mock platform covering 429 handling, snooze, re-appearance while snoozed
  and reboot recovery.
- **`firmware`** M1 scaffolding: `Cargo.toml`, `.cargo/config.toml`,
  `rust-toolchain.toml`, `sdkconfig.defaults`, and a `main.rs` that prints
  "alive" and runs a decode+trust self-test on real frames at boot.
  **Not compiled yet**: the Xtensa toolchain was being installed.

### Decisions

- **Two separate crates** instead of one `src/` tree: the core builds with
  stable Rust on the host; the firmware needs the `esp` toolchain and
  `build-std`. A workspace would try to build the firmware for the host.
- **`remoteid` with `std` + `verify`** (the spec said `default-features =
  false`, which is kept, but these two features are enabled): `std` gives the
  `Tracker`, which adds cross-transmitter checks (the same serial from two
  radios = `IdentityClone`) and bounded memory against floods of random
  addresses; `verify` checks DRIP signatures, the only route to
  `Authenticated`. ESP-IDF has `std`, so there is no portability cost.
- **Delayed APPEAR**: the first end-to-end test showed APPEAR firing on the
  first BT4 frame, which only carries the serial, so the notification would
  have said "position not transmitted". APPEAR now waits until both drone and
  pilot positions are known, or at most 3 s. `first_seen` and `event_id` still
  use the first frame.
- **Trust verdict change -> immediate TRACK row** with `note = "trust X -> Y"`,
  outside the throttle. DEPART carries the worst verdict seen.
- **Transmitters without a Basic ID** appear after 3 s as `NOID-<mac>`: an
  aircraft hiding its identity is itself worth recording.
- **System rows** `BOOT` and `CLOCK` in the evidence log, plus `boot` and
  `uptime_ms` columns on every row, so rows written before the first NTP sync
  can later be mapped to real time.
- **Outbox `progress` field**: Telegram sub-messages already delivered are
  persisted one by one, so a crash mid-notification resends only the rest.
- 4xx errors other than 429 stop being retried after 10 attempts (the record
  stays in the file as `FAILED`); network errors retry forever with a
  30 s -> 15 min backoff between windows.
- Snooze presses are accepted only from the configured chat.

### Findings

- Mattbusel's synthetic BT4 frames come out `SUSPICIOUS`, not `PLAUSIBLE`:
  their System message has timestamp 0, which F3411-22a does not allow, and
  the trust engine flags it (`system_clock_drift`). That is correct
  behaviour; the tests assert it.
- All public spoofer captures in the test set are flagged `SPOOFED` with the
  name of the tool.
- The OpenDroneID Wi-Fi sample never sends a Basic ID; it shows up as
  `NOID-<mac>`, matching what the `remoteid` crate's own reader sees.

### Open

- Toolchain install and the first firmware build (M1 on real toolchain).
- M2 SD mount (`esp_vfs_fat_sdspi_mount`), M4 live capture (NimBLE scan
  including extended advertising / coded PHY, Wi-Fi promiscuous on channel 6),
  M7/M8 `Platform` implementation (Wi-Fi on demand, SNTP, `EspHttpConnection`).
- Question for the owner: should a trust verdict that gets worse during a
  presence (for example to `SPOOFED`) send an extra Telegram notification?
  Today it only goes to the log and to the DEPART message.
