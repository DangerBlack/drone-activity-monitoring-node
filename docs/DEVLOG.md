# Development log

Newest entries first. Each entry: what was done, decisions taken, what is
still open. The design spec is `CLAUDE.md` (Italian).

## 2026-12-01 — First boot on hardware

Board: Freenove ESP32-S3 (FNK0099), chip rev v0.2, 16 MB flash, 8 MB octal
PSRAM, flashed through the UART port (CH343, `/dev/ttyACM0`).

- First boot: reboot loop, interrupt watchdog in `esp_log_impl_lock` right
  after the self-test. Cause: **stack overflow**. The `remoteid` decoder
  uses ~28 KB of stack (measured with `uxTaskGetStackHighWaterMark`); the
  main task has 20 KB and the pipeline thread had 24 KB. The overflow
  corrupted the heap (the log mutex). Fix: self-test in its own thread,
  self-test and pipeline threads at 48 KB (`DECODER_STACK`); the `alive`
  line now reports `stack_free` of the pipeline thread.
- After the fix: self-test OK (BT4 ASTM and Wi-Fi DJI), internal flash
  partition formatted and mounted, Wi-Fi promiscuous and BLE extended scan
  (1M + coded PHY) start, stable for 3+ minutes, heap free ~8 MB.
- espflash 4.7 flashes its own ESP-IDF v6.1 bootloader by default; the
  ESP-IDF v5.5.5 one built by esp-idf-sys was also tried and behaves the
  same. Not the cause, left as is.

Later the same day:
- SD timeout: wiring error. The guide assumed the DevKitC-1 layout; on the
  Freenove board GND is on the other header. Guide fixed; the card mounts.
- Bench test (one-off, authorised by the owner as an exception to the
  passive-only rule for the PC, never the firmware): the laptop's Bluetooth
  sent BT4 legacy ASTM frames (serial TEST-DAMN, fake position at sea) for
  30 s. Captured, decoded, logged, Telegram APPEAR/DEPART delivered. The
  laptop used one random address per advertising instance, so the device
  also reported three `NOID-<mac>` transmitters: expected behaviour.
- Webhook answered 404: the n8n node was set to GET. Fixed on the n8n side.
- Pipeline stack peak after the first DEPART: ~43.5 KB of 48. A 64/96 KB
  thread could not be created after Wi-Fi/BLE/outbox were up (internal
  RAM fragmented: boot loop with "pthread: Failed to create task"). Fix:
  the pipeline thread (64 KB) is created first at boot, runs the
  self-test, then receives its job through a channel. That left too
  little internal RAM for TLS (`ESP_ERR_HTTP_CONNECT`): mbedTLS and the
  Wi-Fi/lwIP buffers now allocate in PSRAM
  (`CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC`, `CONFIG_SPIRAM_TRY_ALLOCATE_WIFI_LWIP`).
  Result: 20 queued notifications delivered, outbox empty, stable.
  A PSRAM stack for the pipeline was rejected: it cannot write to the
  internal flash fallback.

- Bench test with one Bluetooth address (raw HCI, BT5 extended
  advertising commands with a legacy PDU; the controller rejects the
  legacy commands while BlueZ uses extended advertising): one
  transmitter, 101 frames decoded, APPEAR and DEPART on Telegram and
  webhook. Pipeline stack peak ~41.5 KB of 64.
- "Online" notice once per configuration: FNV-1a fingerprint of the
  effective settings, saved in `state/config-id.txt` only after every
  channel got the message. Verified on the board: announced on the first
  boot, silent on the reboot.

- Range tester (`tools/range-tester`, second ESP32-S3): BOOT = next spot,
  15 s of BLE 1M + BLE coded + Wi-Fi beacon (not Remote ID). Receiver
  side in `damn-core/src/range.rs`: 10 s gathering per spot, `RANGE` log
  row, one report per spot on every channel. Desk test: spot 1 heard on
  all three radios (BLE 47 frames, coded 44, Wi-Fi 1), report delivered
  on Telegram and webhook.

Open:
- Wi-Fi capture was starved by the BLE scan: measured with the range
  tester in bench mode (`--features auto`, a spot every 30 s), frames
  caught in 10 s against ~100 sent per radio:

  | BLE scan window per PHY | BLE 1M | BLE coded | Wi-Fi |
  |---|---|---|---|
  | 100% (before) | 40–52 | 43–56 | 1–3 |
  | 50% | 40–47 | 31–48 | 0–1 |
  | **25% (chosen)** | 17–26 | 20–27 | 41–53 |
  | 5% | 2–7 | 2–5 | 79–87 |

  The controller opens one window per PHY in each interval, so a 50%
  window still meant 100% Bluetooth. Now 25% per PHY: half the radio time
  each to Bluetooth and Wi-Fi.
- The first Wi-Fi connection attempt sometimes times out (20 s), the next
  one connects in ~6 s.
- No real drone seen yet.
- One microSD card from the 2-pack was dead on arrival (write I/O errors in
  three readers); the second one formats fine.

## 2026-11-29 — Webhook notification channel

A second, independent notification channel: `webhook_url` in
`config.txt`, one JSON POST per APPEAR / DEPART and per SD alert. Meant for
n8n (where e-mail, filters and anything else can be built); the body also
carries `text` and `content`, so Slack and Discord incoming webhooks take it
as is. Direct e-mail (SMTP) was considered and rejected: no SMTP client in
ESP-IDF, and Outlook/Gmail are phasing out password-based SMTP.

### Decisions

- **Independent channels.** Outbox records are per event *and* channel
  (`<event_id>/<type>/<channel>`); a network error blocks only that
  channel for the rest of the window, and a channel that delivered is
  never re-sent. Records of a channel removed from the config are dropped
  at boot.
- **Snooze is Telegram-only.** The webhook always receives every
  APPEAR/DEPART; filtering is the receiver's job.
- **At least one channel.** With neither: `Mode::NoNotifier`, an `ERROR:`
  config warning, the error repeated on serial with every heartbeat, and
  the healthcheck pinged on `/fail`. Evidence logging continues.
- SD alerts go to every configured channel, tracked per channel.
- `http://` webhook URLs are accepted (local n8n) with a warning; the URL
  is a secret (redacted, never in errors).
- Webhook text puts positions inline with OpenStreetMap links instead of
  Telegram's separate location messages.
- 4xx except 408/429 are permanent (10 tries, then `FAILED`); network
  errors, 5xx, 408, 429 retry without limit.
- `score` in the payload is rounded to 3 decimals (f32 residue).

Format and an n8n recipe: `docs/WEBHOOK.md`. 51 tests.

## 2026-11-29 — Serial and Telegram messages in English

All serial log lines, config warnings, window-report errors and Telegram
texts (notifications, SD alerts, snooze confirmations and button) are now
in English. Snooze expiry reads "until 14:30" or, without NTP, "for 3h 00m".
Code comments in `damn-core` are still partly in Italian.

## 2026-11-29 — Renamed to D.A.M.N.

The project was "Drone Remote ID Sentinel" while the folder and the GitHub
repository are `drone-activity-monitoring-node`. Now it is **D.A.M.N. —
Drone Activity Monitoring Node** everywhere: `sentinel-core` -> `damn-core`
(crate `damn_core`), `sentinel-fw` -> `damn-fw`. Older entries below were
updated to the new paths.

## 2026-11-29 — Storage failure detection and internal-flash fallback (M12, part)

Answering "if the card gets damaged, does the system notice?": before this,
only at boot (restart loop, serial only). At runtime every failed write was
just a serial line, the notification for that event was lost too (the
outbox is on the card), and the healthcheck kept reporting "alive".

### Done

- `damn-core/src/storage.rs`: `StorageHealth`. Every write to the card
  (`Shared::check`) reports its outcome; 3 consecutive failures = *failing*.
  Real writes are the only check (drone passages, the `CLOCK` row of every
  NTP sync, every 3 h). No test writes: a first version probed every 60 s
  (~1,440 extra write+fsync+rename cycles a day, needless card wear), and
  even a weekly probe overlapped the `CLOCK` rows. Without network there is
  no `CLOCK` row, but then no alert could be delivered either.
- When failing:
  - the service window sends a Telegram alert first, directly (not through
    the on-card outbox), once per outage;
  - the healthcheck pings `<url>/fail` immediately (healthchecks.io marks
    the check down even if Telegram is broken);
  - notifications that could not be queued on the card go to an in-memory
    queue (`Shared::fallback`, max 32, not persistent) and are sent with a
    note saying the event was NOT saved on the card.
- Recovery: a `STORAGE` row records the outage window (uptime ms), the
  number of lost writes and the last error; the user gets a "card is back"
  message; the healthcheck returns to the normal URL.
- Failing for 10 min -> the firmware restarts to re-initialise the card
  (often a loose jumper wire). Not while a drone is tracked, unless the
  outage lasts 30 more minutes.
- Internal-flash fallback: new `storage` FAT partition (0x610000, ~9.9 MB,
  wear-levelled, `firmware/src/flash.rs`, mounted at `/flash` after the
  SD card, which claims FAT drive 0).
  - With the card: `app::mirror_to_fallback` copies `config.txt` and the
    boot counter there.
  - Without the card: the device runs on `/flash` with that config, sends
    a boot alert and keeps the healthcheck on `/fail` for the whole boot
    (`StorageHealth::set_degraded`).
  - Card back: `app::adopt_fallback` (before `app::boot`) moves the logs
    to `logs/internal/` (never overwriting), re-queues pending
    notifications, aligns the boot counter so event ids stay unique, and
    the user is told.
- Tests: storage unit tests plus two end-to-end tests (card vanishes
  mid-flight and comes back; boot on the fallback then adoption). 47 tests.

### To verify on hardware

- First boot formats the `storage` partition (may take a few seconds).
- Pull the card out while running: do writes fail fast or hang? With no
  drone around the failure shows at the next `CLOCK` row (up to 3 h). Put it back: recovery row + message? After 10 min:
  restart, boot on `/flash`, boot alert; card back + power cycle: adoption.

### Not covered

- Silent corruption (card says OK, stores garbage): no per-row checksum yet.
- SD writes that hang instead of failing would stall the pipeline thread;
  only the task watchdog would notice. To check on hardware by pulling the
  card out while running.
- The snooze table written during a fallback boot is not adopted (snoozes
  last 3 h anyway).

## 2026-11-29 — Firmware hardware layer written (compiles, untested on hardware)

Everything below compiles for `xtensa-esp32s3-espidf` but has **never run
on a board**: expect a round of fixes once the ESP32-S3 arrives.

### Done

- `firmware/src/sd.rs` (M2): SD over SPI2 (CS 10, SCK 12, MOSI 11, MISO 13)
  with the safe `esp-idf-hal`/`esp-idf-svc` wrappers, FAT mounted at `/sd`.
  If the card does not mount, the device logs the error and restarts after
  60 s: without the card there is no config and nowhere to keep evidence.
- `firmware/src/rid_capture.rs` (M4):
  - BLE: `BleDriver` from `esp-idf-svc` starts NimBLE; on host sync a raw
    FFI call to `ble_gap_ext_disc` starts a passive, never-ending scan on
    the 1M PHY (legacy + BT5 extended advertising) and the coded PHY (BT5
    Long Range), without duplicate filtering. If the controller refuses the
    coded PHY the scan falls back to 1M only and says so in the log.
    Chained fragments are reassembled.
  - Wi-Fi: promiscuous mode on `wifi_channel` (default 6), management frames
    only; the callback copies out only beacons with an ASD-STAN / DJI vendor
    element and NAN action frames.
  - Callbacks only copy and `try_send` on a bounded channel (256 frames);
    when full, frames are dropped and counted.
- `firmware/src/platform.rs` (M7/M8): `Platform` implementation. A service
  window stops promiscuous capture, connects in station mode (waits for an
  IP up to `wifi_connect_timeout_s`), runs SNTP (`EspSntp`, 10 s timeout),
  does HTTPS with `EspHttpConnection` and the ESP-IDF certificate bundle,
  then disconnects and resumes capture. BLE capture keeps running. HTTP
  error strings never include the URL (it contains the bot token).
- `firmware/src/main.rs`: self-test -> SD -> config -> state -> capture ->
  pipeline thread (frames, 1 Hz tick, heartbeat every 60 s with frame
  counters, drops, free heap) -> service loop on the main thread.
- `damn-core/src/capture.rs`: the Wi-Fi/BLE pre-filters and the BLE 5
  fragment reassembler live in the core crate so they are tested on the
  laptop. New tests check on real captures that the Wi-Fi pre-filter keeps
  every frame with Remote ID and drops ordinary beacons (21 of 63 in the
  OpenDroneID sample). 43 tests in total.
- `firmware/partitions.csv`: 6 MB app partition. The image is ~2.2 MB
  (debug) / ~1.8 MB (release), more than the stock 1.5 MB "large app"
  partition. `espflash` writes this table (runner in `.cargo/config.toml`).

### Decisions and notes

- **SD pins are fixed in firmware**: `config.txt` is on the card, so it
  cannot choose the pins used to read it. `sd_*` keys are parsed but
  ignored; `config.example.txt` says so.
- The partition table generated by ESP-IDF is not used (esp-idf-sys looks
  for a custom CSV inside its build directory); only the one flashed by
  `espflash` matters.
- Wi-Fi power save stays at the ESP-IDF default: with Bluetooth enabled,
  ESP-IDF requires modem sleep, so `WIFI_PS_NONE` is not an option. It may
  cost some beacon reception; to be measured on hardware.

### To verify on hardware (first flash)

1. Self-test output, SD mount, `config.txt` read, BOOT row written.
2. NimBLE host sync and the scan log line: does the S3 accept the coded PHY
   scan? (BT5 Long Range is the main risk.)
3. Promiscuous capture survives a service window (stop -> connect ->
   disconnect -> resume on the right channel).
4. Telegram end to end, snooze button, healthchecks.io ping.
5. Heartbeat: dropped frames and free heap over hours.
6. A real drone (or a phone app that broadcasts Remote ID for testing, on
   our own device only).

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

- **LLVM Xtensa backend crash** while compiling `damn-core`:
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

- **`damn-core`** crate covering milestones M2–M11 apart from the radio:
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
