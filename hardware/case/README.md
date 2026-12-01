# Case

`damn-case.scad` is a parametric OpenSCAD model of a two-part case (box +
snap-fit lid) for:

- the ESP32-S3 development board (Freenove FNK0099, ~57 × 28 mm), header
  pins soldered pointing down;
- the microSD SPI module (~42 × 24 × 12 mm, 6-pin header);
- the six female–female Dupont wires between them (see
  [`docs/HARDWARE.md`](../../docs/HARDWARE.md) for the wiring).

Both USB-C ports and the microSD card slot open on the same side, so the
device can be powered and the card swapped without opening the case.

> Status: designed from the sellers' listed sizes, **not yet printed or
> test-fitted**. Measure your parts first.

## Measure before printing

The defaults are educated guesses. With a caliper, check and set in the
Customizer:

| Parameter | What to measure |
|-----------|-----------------|
| `esp_l`, `esp_w` | ESP32 PCB length and width. |
| `esp_end_free` | At each short end of the PCB, the length free of header pins (the support bars sit there). |
| `esp_header_plastic` | Height of the black plastic spacer of the pin headers, below the PCB. |
| `esp_top_h` | Tallest component on top of the PCB (usually the USB-C sockets or the module shield). |
| `usb_cut_w`, `usb_offset_y` | Width spanned by the two USB-C sockets and their offset from the PCB centreline. |
| `peg_inset` | The lid pegs press the 4 PCB corners: make sure no component sits there (buttons, LEDs). |
| `sd_l`, `sd_w`, `sd_h` | microSD module PCB size and total height including the header. |
| `sd_card_center_above_pcb` | Height of the card slot above the module PCB. |
| `dupont_len` | Length of a female Dupont housing (usually 14 mm). |

To reach BOOT / RESET with a pin through the lid, set `button_holes` to
their positions, measured from the PCB USB edge and front long edge.

## Print

- Material: PETG (better for a device left on 24/7 near a window), or PLA
  indoors away from sun.
- Layer height 0.2 mm, 3 walls, 15–20 % infill.
- Box: as modelled, floor on the bed. Lid: `part = "lid"` is already turned
  upside down (outer face on the bed). No supports needed.
- If the lid is too tight or too loose, change `fit` (default 0.3 mm).

No metal: no screws above the board, no metal inserts near the antenna end
(the end of the board opposite the USB ports), and do not wrap the case in
foil or put it in a metal box.

## Assembly

1. Plug the six Dupont wires onto the ESP32 header pins (GPIO10–13, 5V, GND).
2. Put the microSD module in its pocket on the floor, card slot towards the
   wall opening, and press until the latches click.
3. Plug the other ends of the wires onto the module header.
4. Rest the ESP32 on the two bars, USB ports into the wall opening; the
   wires run underneath.
5. Close the lid: the pegs hold the board down.
6. Optional: hang it on two screws through the keyholes in the floor.

## Generate the STL

```sh
openscad -o damn-case.stl -D 'part="both"' damn-case.scad
openscad -o damn-case-box.stl -D 'part="box"' damn-case.scad
openscad -o damn-case-lid.stl -D 'part="lid"' damn-case.scad
```

Or open the file in OpenSCAD, change the values in the Customizer, render
(F6) and export.
