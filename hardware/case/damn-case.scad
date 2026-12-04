// D.A.M.N. — Drone Activity Monitoring Node
// Case for an ESP32-S3 development board + microSD SPI module, connected
// with female-female Dupont wires. Parametric: open in OpenSCAD and use the
// Customizer (Window > Customizer) or edit the values below. Units: mm.
//
// Layout (seen from above, USB wall on the left):
//
//   +--------------------------------------------------+
//  [USB]  ESP32-S3 board, pins down; its two header    |
//   |     rows drop into grooved rails (antenna half), |  <- antenna end:
//   |     Dupont wires on the USB-end pins hang below  |     nothing above it
//   |                                                  |
//  [-]  microSD module on 4 pegs, card slot facing the |
//   |   wall, right-angle header -> Dupont -> wires    |
//   +--------------------------------------------------+
//
// Two printed parts: the box and the lid (snap-fit; pegs press the board
// on the module shield and on the USB-C sockets).
// Defaults: Freenove FNK0099 and a common "Micro SD card adapter" module,
// measured with a caliper (2026-12-04). Check yours: see README.md.
//
// License: MIT, see LICENSE at the repository root.

/* [What to render] */
// both = box + lid laid out for printing; assembly = closed case preview
part = "both"; // [both, box, lid, assembly]

/* [ESP32-S3 board (Freenove FNK0099)] */
// PCB length, USB edge to antenna end (without the module overhang)
esp_l = 51;
// How far the WROOM module (antenna) overhangs the PCB end
esp_ant = 7;
// PCB width
esp_w = 28;
esp_pcb = 1.6;
// Tallest part on top of the PCB (WROOM module shield, USB-C sockets)
esp_top_h = 3;
// Black plastic of the pin headers, below the PCB
esp_header_plastic = 2;
// Pin length below the black plastic
esp_pin_len = 5.5;
// Pin row centre from the long PCB edge (headers flush with the edges)
pin_row_inset = 1.27;
// Header positions counted from the USB end that carry Dupont wires
// (5V/GND = 1, GPIO14 = 2, GPIO13..10 = 3..6): the rails start after them
dupont_positions = 6;
// USB opening in the left wall: one opening for both USB-C plugs
usb_cut_w = 25;
usb_cut_h = 8.5;
// USB-C socket centre above the PCB top
usb_center_above_pcb = 1.5;
// Centres of the two USB-C sockets from the front long PCB edge
usb_socket_y = [8.6, 19.8];
// Lid pegs pressing the board (on the WROOM shield and the USB-C sockets)
esp_pegs = true;
// Holes in the lid to reach EN/RST and BOOT with a pin: [[x, y], ...]
// x from the PCB USB edge, y from the front long PCB edge
button_holes = [[13, 5], [13, 23]];

/* [Dupont wires] */
// Length of the black housing of a female Dupont connector
dupont_len = 11;
// Room for the wire to bend after the housing
wire_bend = 7;

/* [microSD module] */
sd_l = 42;
sd_w = 24;
sd_pcb = 1.6;
// Right-angle header: pin length sticking out of the PCB short edge
sd_pin_out = 6;
// Mounting holes: centre distance from the edges, diameter
sd_hole_inset = 2.3;
sd_hole_d = 2.6;
// Height of the 4 standoffs under the module (header solder joints below)
sd_standoff = 3;
// Slot in the left wall to swap the card without opening the case
sd_card_access = true;
sd_card_slot_w = 15;
sd_card_slot_h = 3;
// Card centre above the module PCB top
sd_card_center_above_pcb = 1;
// Total height of the module above its PCB bottom (header plastic)
sd_h = 5.5;

/* [Case] */
wall = 2;
floor_t = 2;
lid_t = 2;
// Clearance around each board
clear = 1;
// Gap between the two boards
part_gap = 4;
// Depth of the lid lip that drops inside the walls
lid_lip = 4;
// Lid lip clearance (increase if the lid is too tight)
fit = 0.3;
// Outer corner radius
corner_r = 3;
lid_vents = true;
// Wall-mount keyholes in the floor (for ~3.5 mm screws)
keyholes = true;
// Text engraved on the lid ("" for none)
label = "D.A.M.N.";

$fn = 40;

// ---------------------------------------------------------------- derived
eps = 0.01;
pitch = 2.54;
esp_z = esp_header_plastic + dupont_len + wire_bend; // PCB bottom above the floor
rail_h = esp_z - esp_header_plastic;                 // rails end under the header plastic
rail_w = 4;
groove_w = 1.6;
usb_zc = esp_z + esp_pcb + usb_center_above_pcb;
sd_len = sd_l + sd_pin_out + dupont_len + 5;         // module + header + housings + wire turn
in_l = max(esp_l + esp_ant, sd_len) + 2 * clear;
in_w = clear + sd_w + part_gap + esp_w + clear;
in_h = max(esp_z + esp_pcb + esp_top_h + 2,
           usb_zc + usb_cut_h / 2 + 1.5,     // no lid lip on the USB wall
           sd_standoff + sd_h + 2);
out_l = in_l + 2 * wall;
out_w = in_w + 2 * wall;
out_h = floor_t + in_h;

// Board positions, interior coordinates (origin = inner floor corner, USB wall at x = 0)
esp_x0 = 0.3;            // USB-C sockets flush with the PCB edge: board against the wall
esp_y0 = clear + sd_w + part_gap;
sd_x0 = 0.3;             // card slot flush with the module edge: module against the wall
sd_y0 = clear;
rail_x0 = esp_x0 + dupont_positions * pitch + 1.5;
peg_bottom = esp_z + esp_pcb + esp_top_h + 0.2;
// [x from USB edge, y from front edge]: two on the WROOM shield, one per USB-C socket
esp_peg_pos = [[esp_l - 10, 8], [esp_l - 10, esp_w - 8],
               [4, usb_socket_y[0]], [4, usb_socket_y[1]]];

echo(str("D.A.M.N. case outside: ", out_l, " x ", out_w, " x ", out_h + lid_t, " mm"));

// ------------------------------------------------------------- helpers
module rbox(size, r) {
    hull()
        for (x = [r, size[0] - r], y = [r, size[1] - r])
            translate([x, y, 0]) cylinder(r = r, h = size[2]);
}

// Rounded rectangle hole through a wall along X, centred on (y, z).
module xhole(y, z, w, h, r = 1.5) {
    translate([-1, y, z]) rotate([0, 90, 0])
        linear_extrude(wall + 2)
            offset(r = r) square([h - 2 * r, w - 2 * r], center = true);
}

module inside() { translate([wall, wall, floor_t]) children(); }

// ---------------------------------------------------------------- box
// Two rails under the header rows, on the antenna half (the USB-end pins
// carry the Dupont wires). The free pins drop into the groove: the rails
// carry the header plastic and hold the board sideways.
module esp_rails() {
    len = esp_x0 + esp_l - rail_x0;
    for (y = [esp_y0 + pin_row_inset, esp_y0 + esp_w - pin_row_inset])
        translate([rail_x0, y - rail_w / 2, 0])
            difference() {
                cube([len, rail_w, rail_h]);
                translate([-1, (rail_w - groove_w) / 2, rail_h - esp_pin_len - 0.8])
                    cube([len + 2, groove_w, esp_pin_len + 1]);
            }
}

// Four standoffs with pegs into the module's mounting holes.
module sd_standoffs() {
    for (x = [sd_x0 + sd_hole_inset, sd_x0 + sd_l - sd_hole_inset],
         y = [sd_y0 + sd_hole_inset, sd_y0 + sd_w - sd_hole_inset])
        translate([x, y, 0]) {
            cylinder(d = sd_hole_d + 2.4, h = sd_standoff);
            cylinder(d = sd_hole_d - 0.6, h = sd_standoff + sd_pcb + 0.8);
            translate([0, 0, sd_standoff + sd_pcb + 0.8]) cylinder(d1 = sd_hole_d - 0.6, d2 = sd_hole_d - 1.4, h = 0.6);
        }
}

module snap_grooves() {
    // grooves in the long inner walls, matching the bumps on the lid lip
    for (y = [wall - 0.5, wall + in_w])
        translate([out_l / 2 - 10, y, out_h - lid_lip / 2 - 0.6]) cube([20, 0.5, 1.2]);
}

module keyhole() {
    // big hole for the screw head, slot for the shank (screw head inside)
    cylinder(d = 8, h = floor_t + 2);
    hull() {
        cylinder(d = 4, h = floor_t + 2);
        translate([8, 0, 0]) cylinder(d = 4, h = floor_t + 2);
    }
}

module box() {
    difference() {
        rbox([out_l, out_w, out_h], corner_r);
        translate([wall, wall, floor_t]) cube([in_l, in_w, in_h + 1]);
        // USB opening (wide enough for the plug overmould to reach the socket)
        xhole(wall + esp_y0 + esp_w / 2, floor_t + usb_zc, usb_cut_w, usb_cut_h);
        // microSD card slot, with a finger notch outside
        if (sd_card_access) {
            zc = floor_t + sd_standoff + sd_pcb + sd_card_center_above_pcb;
            yc = wall + sd_y0 + sd_w / 2;
            xhole(yc, zc, sd_card_slot_w, sd_card_slot_h, 0.8);
            translate([-eps, yc, zc]) scale([1.2, 1, 1]) sphere(d = 7);
        }
        snap_grooves();
        if (keyholes)
            for (x = [in_l * 0.25, in_l * 0.75 - 8])
                translate([wall + x, wall + esp_y0 + esp_w / 2, -1]) keyhole();
    }
    inside() {
        esp_rails();
        sd_standoffs();
    }
}

// ---------------------------------------------------------------- lid
// Modelled in its assembled position (plate on top of the box, lip and
// pegs pointing down); print_lid() turns it over for printing.
module lid_assembled() {
    lip_t = 1.6;
    difference() {
        union() {
            translate([0, 0, out_h]) rbox([out_l, out_w, lid_t], corner_r);
            // lip
            translate([wall + fit, wall + fit, out_h - lid_lip])
                difference() {
                    cube([in_l - 2 * fit, in_w - 2 * fit, lid_lip + eps]);
                    translate([lip_t, lip_t, -1]) cube([in_l - 2 * fit - 2 * lip_t, in_w - 2 * fit - 2 * lip_t, lid_lip + 2]);
                    // no lip on the USB wall: the USB opening reaches up there
                    translate([-1, -1, -1]) cube([lip_t + 2, in_w + 2, lid_lip + 2]);
                }
            // snap bumps on the lip (long sides)
            // 0.4 mm out of the lip, 0.2 mm into it so they fuse with it
            for (y = [wall + fit - 0.4, wall + in_w - fit - 0.2])
                translate([out_l / 2 - 8, y, out_h - lid_lip / 2 - 0.4]) cube([16, 0.6, 0.8]);
            // pegs pressing the board down
            if (esp_pegs)
                for (p = esp_peg_pos)
                    translate([wall + esp_x0 + p[0], wall + esp_y0 + p[1], floor_t + peg_bottom])
                        cylinder(d = 3, h = out_h - floor_t - peg_bottom + eps);
        }
        // vents over the microSD module (away from the antenna end)
        if (lid_vents)
            for (x = [8 : 4 : sd_l - 4])
                translate([wall + x - 1, wall + sd_y0 + 4, out_h - 1]) cube([2, sd_w - 8, lid_t + 2]);
        for (b = button_holes)
            translate([wall + esp_x0 + b[0], wall + esp_y0 + b[1], out_h - 1]) cylinder(d = 3, h = lid_t + 2);
        if (label != "")
            translate([wall + esp_x0 + esp_l * 0.65, wall + esp_y0 + esp_w / 2, out_h + lid_t - 0.6])
                linear_extrude(1) text(label, size = 6, halign = "center", valign = "center", font = "Liberation Sans:style=Bold");
    }
}

module print_lid() {
    translate([0, out_w, out_h + lid_t]) rotate([180, 0, 0]) lid_assembled();
}

// ---------------------------------------------------------------- output
if (part == "box") box();
else if (part == "lid") print_lid();
else if (part == "assembly") { box(); color("SteelBlue", 0.6) lid_assembled(); }
else { box(); translate([out_l + 10, 0, 0]) print_lid(); }
