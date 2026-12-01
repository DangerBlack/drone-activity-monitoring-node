# Hardware and assembly

How to build one D.A.M.N. node: parts, wiring, SD card preparation, first
power-up and placement. No soldering is needed.

> Status: the firmware has not yet run on real hardware. This guide matches
> the pin assignment in `firmware/src/sd.rs` and will be updated after the
> first flash.

## Bill of materials

| # | Part | Notes |
|---|------|-------|
| 1 | **ESP32-S3 DevKit with ESP32-S3-WROOM-1 N16R8** (16 MB flash, 8 MB octal PSRAM), pin headers soldered | The "DevKitC-1" layout. PCB antenna (WROOM-1, not -1U). Clones work if they use the same module. |
| 1 | **microSD SPI module** with on-board 3.3 V regulator and level shifter | The common blue "Micro SD Card Adapter" (6 pins: GND, VCC, MISO, MOSI, SCK, CS). Powered from **5 V**. |
| 6 | **Dupont jumper wires, female–female**, 10–20 cm | Keep them short: long SPI wires cause SD errors. |
| 1 | **microSD card, 4–32 GB, FAT32** | A cheap card is fine: the device writes a few MB a year. See [SD card](#sd-card). |
| 1 | **USB-C power supply, 5 V ≥ 1 A**, and a USB-C data cable | The device is always on. A phone charger is fine; avoid PC ports that sleep. |

Optional: a plastic enclosure (not metal: it blocks the radio), and a
second microSD card as a spare. A parametric 3D-printable case is in
[`hardware/case/`](../hardware/case/README.md).

## Wiring

Six wires, all on the same side of the DevKitC-1 (header **J1**, the one
with 3V3 at the top).

| SD module pin | ESP32-S3 pin | J1 position (DevKitC-1) | Wire colour (suggested) |
|---------------|--------------|------------------------:|-------------------------|
| GND  | **GND**    | 22 | black  |
| VCC  | **5V**     | 21 | red    |
| CS   | **GPIO10** | 16 | orange |
| MOSI | **GPIO11** | 17 | yellow |
| SCK  | **GPIO12** | 18 | green  |
| MISO | **GPIO13** | 19 | blue   |

```
  ESP32-S3-DevKitC-1, header J1                 microSD SPI module
  (left side, USB ports at the bottom)

   1  3V3                                       +-----------------+
   2  3V3                                       |   [ microSD ]   |
   3  RST                                       |                 |
   4  IO4                                       |                 |
  ..  ...                                       |                 |
  15  IO9                                       |                 |
  16  IO10 o------------- orange -------------o | CS              |
  17  IO11 o------------- yellow -------------o | MOSI            |
  18  IO12 o------------- green --------------o | SCK             |
  19  IO13 o------------- blue ---------------o | MISO            |
  20  IO14                                      |                 |
  21  5V   o------------- red ----------------o | VCC             |
  22  GND  o------------- black --------------o | GND             |
                                                +-----------------+
        [USB] [UART]
```

Rules:

- **VCC goes to 5V, not 3V3.** The module has its own 3.3 V regulator; fed
  with 3.3 V it can be under-powered and the card fails intermittently.
- The signal pins are fixed in the firmware (`firmware/src/sd.rs`): the
  `sd_*` keys in `config.txt` are ignored, because the config lives on the
  card itself.
- Do not use GPIO35–37 for anything: on the N16R8 they belong to the octal
  PSRAM.
- The pin order on the SD module varies between makers: follow its
  labels, not the drawing.
- Clone boards sometimes move pins around: always follow the **labels
  printed on the board**, not the position numbers above.
- Nothing else is connected. No resistors or capacitors are needed (the
  module has its own pull-ups).

## SD card

1. **Format: FAT32.** Cards up to 32 GB come in FAT32 already. Cards of
   64 GB and more come in exFAT, which is **not supported**: reformat them
   (Linux: `sudo mkfs.vfat -F 32 /dev/sdX1`, check `sdX` with `lsblk`).
2. **Check it once** for fake capacity and bad sectors (Linux, package
   `f3`): `f3write /media/<card>` then `f3read /media/<card>`, then delete
   the test files. Takes a few minutes on a 16 GB card.
3. **Configuration:** copy [`config.example.txt`](../config.example.txt) to
   the root of the card as `config.txt` and fill in Wi-Fi, the Telegram bot
   token and chat id, and optionally a healthchecks.io URL.
4. Insert the card **before** powering the board. Removing it while the
   device runs is detected (Telegram alert) but can lose the rows being
   written at that moment.

What the device writes on the card is described in the
[README](../README.md#sd-card). Copy the `logs/` folder to a computer from
time to time: it is the evidence.

If the card cannot be read at boot, the device keeps working with the copy
of `config.txt` saved in its internal flash at the last boot with the card,
stores evidence there (about 9 MB) and sends a Telegram alert. When the card
is back and the device is power-cycled, that evidence is moved to
`logs/internal/` on the card.

## USB ports and flashing

The DevKitC-1 has two USB-C ports:

- **UART** (also labelled COM): USB-to-serial bridge, connected to the
  default serial console. **Use this one** for flashing and for watching
  the logs.
- **USB**: the chip's native USB. Also works for flashing; use it if the
  UART port is not recognised.

Flash and open the monitor from the repository (see the
[README](../README.md#firmware-needs-the-espressif-toolchain)):

```sh
. ~/export-esp.sh
cd firmware
cargo run
```

If flashing fails to start, hold **BOOT**, press and release **RST**, then
release **BOOT** and try again.

## First power-up: what to expect on the serial monitor

1. `damn-fw <version> starting` and the self-test (decodes two baked-in
   Remote ID frames).
2. The SD card mounts; on the very first boot the internal `storage`
   partition is formatted (a few seconds).
3. The configuration is printed with secrets redacted, followed by any
   `config.txt` warnings.
4. `BLE: extended passive scan running (1M + coded PHY / Long Range)` and
   `Wi-Fi: promiscuous capture on channel 6`.
5. The first service window: Wi-Fi connects, NTP sync, healthcheck ping.
6. Every minute an `alive …` line with drones present, frames received and
   dropped, free heap, storage state.

Troubleshooting:

| Symptom | Likely cause |
|---------|--------------|
| `SD mount failed` | Wiring (check MISO/MOSI are not swapped), VCC on 3V3 instead of 5V, card not FAT32, card not inserted. |
| `config: … not readable: using defaults` | `config.txt` missing or not in the root of the card. |
| `wifi_ssid missing: degraded mode` | No Wi-Fi in `config.txt`: the device listens and logs but never connects. |
| `service window: connected=false` | Wrong SSID/password, 5 GHz-only network (the ESP32-S3 is 2.4 GHz only), weak signal. |
| `storage=FAILING` in the `alive` line | The card stopped accepting writes: check the wires, then the card. |
| `dropped=` growing in the `alive` line | More frames than the pipeline can handle; report it with the log. |

## Placement

- **Indoors, close to a window** on the side you want to watch, as high as
  possible. The PCB antenna has medium-short range: walls and metal cut it
  down a lot.
- Keep it away from metal (radiators, appliances, metal enclosures) and
  from the Wi-Fi router if possible: the router is loud on the same band.
- It still needs Wi-Fi coverage for the short service windows (Telegram,
  NTP). Check the `service window` lines on the serial monitor at the
  chosen spot.
- The board runs warm but needs no cooling. Avoid direct sun behind glass.
