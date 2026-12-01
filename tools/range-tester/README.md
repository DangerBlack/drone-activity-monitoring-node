# Range tester

Maps where the D.A.M.N. receiver can hear a transmitter, without a drone:
walk around the place with a second ESP32-S3 board and, at each spot,
press **BOOT**. Within about a minute the receiver sends one report per
spot (Telegram and/or webhook):

```
📶 Range test - spot 3
Bluetooth: -84 dBm (40 frames)
Long Range: -79 dBm (38 frames)
Wi-Fi: not heard
```

No report within a minute = the receiver did not hear that spot: move the
receiver (or accept the blind spot). Every report is also a `RANGE` row in
the SD log.

## What it transmits

For 15 s after each press (LED IO2 on), at full power (~18–20 dBm), on the
radios drones use for Remote ID:

| Radio | Signal |
|-------|--------|
| Bluetooth 1M (like BT4 Remote ID) | legacy non-connectable advertising |
| Bluetooth coded PHY (BT5 Long Range) | extended non-connectable advertising |
| Wi-Fi | access point beacon `DAMN-RANGE-<spot>`, channel 6 |

These are ordinary Bluetooth / Wi-Fi signals, **not Remote ID**: nothing
pretends to be a drone. The Bluetooth payload is manufacturer data with
company id 0xFFFF (reserved by the Bluetooth SIG for testing), `DMNR`, the
spot number and the radio. The receiver recognises them in
`damn-core/src/range.rs` before the Remote ID filter.

The spot number starts at 1 at power-on and goes up at each press. A spot
number heard again after 5 minutes (tester restarted) is reported again.

## Build and flash

Same toolchain as the firmware. With both boards on USB, check which port
is which (`ls /dev/ttyACM*`):

```sh
. ~/export-esp.sh
cd tools/range-tester
cargo build
espflash flash --port /dev/ttyACMx --flash-size 16mb \
  --partition-table ../../firmware/partitions.csv \
  target/xtensa-esp32s3-espidf/debug/range-tester
```

The default partition table is too small for Bluetooth + Wi-Fi: use the
firmware's.

**Bench mode**: `cargo build --features auto` makes the tester start a new
spot every 30 s by itself. Useful on the desk to compare receiver
settings (it is how the Bluetooth/Wi-Fi share was tuned, see
`docs/DEVLOG.md`). Rebuild without the feature before going in the field.

## In the field

- Power it from a power bank (any USB-C port).
- Hold it **high** (a pole, a raised arm): drones fly with clear line of
  sight, a tester at hip height underestimates the range.
- Wait up to a minute per spot: the receiver gathers for 10 s, then
  connects to Wi-Fi to send (6–20 s).
- The receiver's `wifi_channel` must be 6 (the default), like the tester.
- Rough reading: better than -80 dBm solid, -80 to -90 dBm edge, not heard
  = out of range.
