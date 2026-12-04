# Case

`damn-case.scad` is a parametric OpenSCAD model of a two-part case (box +
snap-fit lid) for:

- the ESP32-S3 development board (Freenove FNK0099: PCB 51 × 28 mm plus
  the WROOM antenna overhanging 7 mm), header pins soldered pointing down;
- a common microSD SPI module (PCB 42 × 24 mm, four mounting holes, 6-pin
  right-angle header on a short edge);
- the six female–female Dupont wires between them (see
  [`docs/HARDWARE.md`](../../docs/HARDWARE.md) for the wiring).

Outside size with the defaults: about 70 × 62 × 33 mm.

Both USB-C ports and the microSD card slot open on the same wall, so the
device can be powered and the card swapped without opening the case.

> Status: defaults measured on the real parts with a caliper
> (2026-12-04), **not yet printed or test-fitted**.

## How the parts are held

- **ESP32 board.** The pin headers run along the whole length of both long
  edges, so there is no free PCB edge to rest on. Instead two rails sit
  under the two header rows, on the antenna half of the board (the six
  header positions at the USB end carry the Dupont wires and stay free).
  The free pins drop into a groove along each rail and the black header
  plastic rests on the rail top: the rails carry the board and keep it
  from moving sideways. The USB edge sits against the wall, the sockets in
  the opening.
- **Lid pegs** press the board down: two on the WROOM metal shield, one on
  each USB-C socket (no free corners on this board).
- **microSD module** on four standoffs, with pegs through its mounting
  holes; card slot against the wall slot.
- Two holes in the lid reach **EN/RST** and **BOOT** with a pin or a
  paper clip.

## Measured defaults

Check yours against these in the Customizer if you use different parts:

| Parameter | Default | What it is |
|-----------|---------|------------|
| `esp_l`, `esp_w` | 51, 28 | ESP32 PCB length (USB edge to antenna end of the PCB) and width. |
| `esp_ant` | 7 | WROOM module overhang beyond the PCB at the antenna end. |
| `esp_header_plastic`, `esp_pin_len` | 2, 5.5 | Black header plastic under the PCB; pin length below it. |
| `esp_top_h` | 3 | Tallest part on top (module shield, USB-C sockets). |
| `usb_socket_y`, `usb_cut_w` | 8.6 / 19.8, 25 | USB-C socket centres from the front PCB edge; width of the wall opening. |
| `button_holes` | [13, 5], [13, 23] | EN/RST and BOOT, from the USB edge and the front edge. |
| `sd_l`, `sd_w` | 42, 24 | microSD module PCB. |
| `sd_hole_inset`, `sd_hole_d` | 2.3, 2.6 | Mounting hole centre from the edges, hole diameter (pegs are 0.6 mm thinner). |
| `sd_card_center_above_pcb`, `sd_card_slot_w` | 1, 15 | Card slot height above the module PCB; wall slot width. |
| `dupont_len` | 11 | Black housing of a female Dupont connector. |

The PCB thickness is assumed to be the standard 1.6 mm.

## Print

- Material: PETG (better for a device left on 24/7 near a window), or PLA
  indoors away from sun.
- Layer height 0.2 mm, 3 walls, 15–20 % infill.
- Box: as modelled, floor on the bed. Lid: `part = "lid"` is already turned
  upside down (outer face on the bed). No supports needed.
- If the lid is too tight or too loose, change `fit` (default 0.3 mm).
- If the microSD pegs do not enter the holes, lower `sd_hole_d`.

No metal: no screws above the board, no metal inserts near the antenna end
(the end of the board opposite the USB ports), and do not wrap the case in
foil or put it in a metal box.

## Assembly

1. Plug the six Dupont wires onto the ESP32 header pins (GPIO10–13, 5V,
   GND: all in the six positions at the USB end).
2. Press the microSD module onto its four pegs, card slot towards the wall
   slot, and plug the other ends of the wires onto its header.
3. Lay the ESP32 on the rails, USB sockets into the wall opening, the free
   pins in the grooves; the wires and their slack go underneath.
4. Close the lid: the pegs hold the board down.
5. Optional: hang it on two screws through the keyholes in the floor.

## Generate the STL

```sh
openscad -o damn-case.stl -D 'part="both"' damn-case.scad
openscad -o damn-case-box.stl -D 'part="box"' damn-case.scad
openscad -o damn-case-lid.stl -D 'part="lid"' damn-case.scad
```

Or open the file in OpenSCAD, change the values in the Customizer, render
(F6) and export.
