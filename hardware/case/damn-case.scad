// D.A.M.N. — Drone Activity Monitoring Node
// Case for an ESP32-S3 development board + microSD SPI module, connected
// with female-female Dupont wires. Parametric: open in OpenSCAD and use the
// Customizer (Window > Customizer) or edit the values below. Units: mm.
//
// Layout (seen from above, USB side on the left):
//
//   +---------------------------------------------+
//   |  [USB]  ESP32-S3 board, raised on two end   |  <- antenna end on the right:
//  [=  ]      bars; header pins point DOWN, Dupont|     nothing above it
//   |         wires run underneath                |
//   |                                             |
//  [-]  microSD module on the floor, card slot    |
//   |   facing the left wall, header on the right |
//   +---------------------------------------------+
//
// Two printed parts: the box and the lid (snap-fit, pegs hold the board).
// Default sizes are from the sellers' listings: MEASURE YOUR PARTS and adjust
// the first two sections before printing (see README.md next to this file).
//
// License: MIT, see LICENSE at the repository root.

/* [What to render] */
// both = box + lid laid out for printing; assembly = closed case preview
part = "both"; // [both, box, lid, assembly]

/* [ESP32-S3 board (Freenove FNK0099): measure yours] */
// PCB length (USB end to antenna end)
esp_l = 57;
// PCB width
esp_w = 28;
esp_pcb = 1.6;
// Tallest part on top of the PCB (USB-C sockets, buttons, module shield)
esp_top_h = 4.5;
// PCB length free of header pins at each short end (the bars sit there)
esp_end_free = 3.0;
// Plastic spacer of the soldered pin headers, below the PCB
esp_header_plastic = 2.5;
// USB opening in the left wall (one opening for both USB-C ports)
usb_cut_w = 26;
usb_cut_h = 8;
// USB-C socket centre above the PCB top (socket is ~3.2 high)
usb_center_above_pcb = 1.6;
// Shift of the USB opening from the board centreline (+ = towards the back wall)
usb_offset_y = 0;
// Pegs in the lid pressing the 4 PCB corners
esp_pegs = true;
// Distance of the pegs from the long PCB edges
peg_inset = 1.6;

/* [Dupont wires] */
// Length of a female Dupont housing
dupont_len = 14;
// Room for the wire to bend after the housing
wire_bend = 8;

/* [microSD module: measure yours] */
sd_l = 42;
sd_w = 24;
sd_pcb = 1.6;
// Total height including the vertical pin header
sd_h = 12;
// Length of header pin covered by a Dupont housing
sd_header_pin_len = 6;
// Slot in the left wall to swap the card without opening the case
sd_card_access = true;
sd_card_slot_w = 14;
sd_card_slot_h = 3;
// Card centre above the module PCB top
sd_card_center_above_pcb = 1.5;
// Snap latches on the pocket walls
sd_latch = true;

/* [Case] */
wall = 2;
floor_t = 2;
lid_t = 2;
// Clearance around each board
clear = 0.5;
// Gap between the two boards (wires pass here)
part_gap = 6;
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
// Extra holes in the lid, e.g. to reach BOOT/RESET with a pin: [[x, y], ...]
// measured from the board's USB edge (x) and front long edge (y)
button_holes = [];

$fn = 40;

// ---------------------------------------------------------------- derived
eps = 0.01;
esp_z = esp_header_plastic + dupont_len + wire_bend; // PCB bottom above the floor
usb_zc = esp_z + esp_pcb + usb_center_above_pcb;
in_l = max(esp_l, sd_l) + 2 * clear;
in_w = clear + sd_w + part_gap + esp_w + clear;
in_h = max(esp_z + esp_pcb + esp_top_h + 2,
           usb_zc + usb_cut_h / 2 + lid_lip + 1,
           sd_h - sd_header_pin_len + dupont_len + wire_bend + 1);
out_l = in_l + 2 * wall;
out_w = in_w + 2 * wall;
out_h = floor_t + in_h;

// Board positions, interior coordinates (origin = inner floor corner, USB wall at x = 0)
esp_x0 = clear;
esp_y0 = clear + sd_w + part_gap;
sd_x0 = clear;
sd_y0 = clear;
bar_w = esp_end_free - 0.6;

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
module esp_supports() {
    for (x = [esp_x0, esp_x0 + esp_l - bar_w]) {
        // bar under the PCB end
        translate([x, esp_y0, 0]) cube([bar_w, esp_w, esp_z]);
        // locating lip on the front edge (the back wall locates the other side)
        translate([x, esp_y0 - 0.2 - 1.2, 0]) cube([bar_w, 1.2, esp_z + esp_pcb]);
    }
}

module sd_pocket() {
    lip_h = sd_pcb + 1.2;
    t = 1.2;
    c = 0.3;
    x0 = sd_x0 - c; y0 = sd_y0 - c;
    L = sd_l + 2 * c; W = sd_w + 2 * c;
    difference() {
        translate([x0 - t, y0 - t, 0]) cube([L + 2 * t, W + 2 * t, lip_h]);
        translate([x0, y0, -1]) cube([L, W, lip_h + 2]);
        // open towards the card wall
        translate([x0 - t - 1, y0, -1]) cube([t + 2, W, lip_h + 2]);
    }
    if (sd_latch)
        for (side = [0, 1]) {
            y = side == 0 ? y0 : y0 + W;
            s = side == 0 ? 1 : -1;
            // small wedge over the PCB edge, 0.5 mm overhang
            translate([x0 + L / 2 - 5, y, sd_pcb + 0.15])
                hull() {
                    translate([0, side == 0 ? -0.2 : 0, 0]) cube([10, 0.2, lip_h - sd_pcb - 0.15]);
                    translate([0, side == 0 ? 0 : -0.5, lip_h - sd_pcb - 0.15 - eps]) cube([10, 0.5, eps]);
                }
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
        // USB opening
        xhole(wall + esp_y0 + esp_w / 2 + usb_offset_y, floor_t + usb_zc, usb_cut_w, usb_cut_h);
        // microSD card slot, with a finger notch outside
        if (sd_card_access) {
            zc = floor_t + sd_pcb + sd_card_center_above_pcb;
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
        esp_supports();
        sd_pocket();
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
                }
            // snap bumps on the lip (long sides)
            // 0.4 mm out of the lip, 0.2 mm into it so they fuse with it
            for (y = [wall + fit - 0.4, wall + in_w - fit - 0.2])
                translate([out_l / 2 - 8, y, out_h - lid_lip / 2 - 0.4]) cube([16, 0.6, 0.8]);
            // pegs pressing the ESP32 PCB corners
            if (esp_pegs) {
                peg_bottom = floor_t + esp_z + esp_pcb + 0.1;
                for (x = [esp_x0 + bar_w / 2, esp_x0 + esp_l - bar_w / 2],
                     y = [esp_y0 + peg_inset, esp_y0 + esp_w - peg_inset])
                    translate([wall + x, wall + y, peg_bottom])
                        cylinder(d = 2.4, h = out_h - peg_bottom + eps);
            }
        }
        // vents over the microSD module (away from the antenna end)
        if (lid_vents)
            for (x = [8 : 4 : in_l - 8])
                translate([wall + x - 1, wall + sd_y0 + 4, out_h - 1]) cube([2, sd_w - 8, lid_t + 2]);
        for (b = button_holes)
            translate([wall + esp_x0 + b[0], wall + esp_y0 + b[1], out_h - 1]) cylinder(d = 3, h = lid_t + 2);
        if (label != "")
            translate([wall + in_l / 2, wall + esp_y0 + esp_w / 2, out_h + lid_t - 0.6])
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
