# D.A.M.N. — Drone Activity Monitoring Node

> [!WARNING]
> **Experimental, not yet field-tested.** The logic is covered by tests on
> a laptop, but the firmware has never run on a real ESP32-S3 nor been
> checked against a real drone. Radio capture (especially BLE 5 Long Range),
> SD handling and Telegram delivery may not work yet. Do not rely on it as
> your only record of an incident. Progress is tracked in
> [`docs/DEVLOG.md`](docs/DEVLOG.md).

An always-on ESP32-S3 device that passively listens for drone **Remote ID**
broadcasts (ASTM F3411 / EN 4709-002, plus DJI DroneID over Wi-Fi). When a
drone flies over the property it:

1. writes an evidence record to the microSD card, including a **trust
   verdict** (Authenticated / Plausible / Suspicious / Spoofed);
2. notifies on **Telegram** (drone and pilot positions, **Snooze 3h**
   button) and/or a **webhook** (JSON POST for n8n, Home Assistant, Slack,
   Discord, ..., see [`docs/WEBHOOK.md`](docs/WEBHOOK.md)): two independent
   channels, at least one required;
3. sends a second notification when the drone leaves.

It is a **receive-only** device: it never jams, spoofs, or transmits on the
drones' channels. The full design spec (in Italian) is in [`CLAUDE.md`](CLAUDE.md).

## Building one

Parts list, wiring diagram, SD card preparation, first power-up and
placement: [`docs/HARDWARE.md`](docs/HARDWARE.md).

## Repository layout

| Path | What it is |
|---|---|
| `damn-core/` | All board-independent logic, tested on a laptop with `cargo test`. |
| `firmware/` | ESP-IDF (`std`) binary for `xtensa-esp32s3-espidf`. Only the hardware parts are here. |
| `config.example.txt` | Template for `config.txt` on the SD card (credentials + tuning). |
| `docs/DEVLOG.md` | Development log: what was done, decisions, open questions. |

The two crates are separate on purpose (not a workspace): they need
different targets and toolchains.

## Quick start

### Logic tests (no hardware, stable Rust)

```bash
cd damn-core
cargo test
```

The tests replay real captures: OpenDroneID samples (Wi-Fi Beacon, NAN,
BT5 Long Range), frames from `Mattbusel/remoteid-esp32`, and recordings of
public Remote ID spoofers, which must all come out `SPOOFED`.

### Firmware (needs the Espressif toolchain)

```bash
cargo install espup ldproxy espflash
espup install --targets esp32s3
source ~/export-esp.sh

cd firmware
cargo build            # first build downloads and compiles ESP-IDF
cargo run              # build + flash + serial monitor
```

### SD card

Copy `config.example.txt` to the root of the card as `config.txt` and fill
in Wi-Fi, Telegram token/chat id and (optionally) a healthchecks.io URL. The
device creates:

```
/logs/rid-YYYYMMDD.csv        evidence log (one row per event, append-only)
/logs/rid-unsynced-bN.csv     rows written before the first NTP sync of boot N
/outbox/pending.ndjson        notifications not yet delivered
/state/boot.txt               boot counter
/state/snooze.txt             snoozed drones
/state/tg_offset.txt          Telegram getUpdates offset
/logs/internal/               evidence recovered from the internal-flash fallback
```

Use a **FAT32** card of 4–32 GB (64 GB+ cards ship as exFAT, which is not
supported); a "high endurance" card is recommended since the device writes
continuously. A row is ~350 bytes, so a few MB a year is typical.

If the card fails while running, the device alerts on Telegram, pings the
healthcheck `/fail` URL, keeps sending drone notifications from memory and
restarts after 10 minutes. If the card cannot be mounted at boot, evidence
goes to a ~9.9 MB FAT partition in the internal flash (using the copy of
`config.txt` kept there) and is moved to `logs/internal/` on the card once
it is back.

## Credits

- [`remoteid`](https://crates.io/crates/remoteid) (MIT, Matt Busel): decoding
  and trust engine.
- [`Mattbusel/remoteid-esp32`](https://github.com/Mattbusel/remoteid-esp32)
  (MIT): `detector.rs` was the model for `decode.rs`; `captures.rs` provided
  the baked-in test frames (`damn-core/src/fixtures.rs`).
- OpenDroneID sample captures (Apache-2.0), see `damn-core/tests/data/`.

## License

[MIT](LICENSE). Third-party material keeps its own license: the test frames
derived from `Mattbusel/remoteid-esp32` are MIT (attribution in
`damn-core/src/fixtures.rs`); the OpenDroneID captures in
`damn-core/tests/data/` are Apache-2.0 (license file alongside).
