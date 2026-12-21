# Dried Kumquat

42-key wireless split keyboard with two ESP32-C6 SuperMini boards, a WeAct
1.54" four-color e-paper display on the left (central) half, a 10k/10k battery
divider on each half, and FIDO2 support on the left (central) half.

## Building and flashing

The left half runs the central firmware and the right half runs peripheral 0.
Both halves use the same ESP32-C6 target, so the example builds two binaries:

```bash
cargo build --release --bin central
cargo build --release --bin peripheral
```

Flash `central` to the left half and `peripheral` to the right half with
`espflash`, matching the serial port for each half:

```bash
cargo run --release --bin central -- --port /dev/ttyACM0
cargo run --release --bin peripheral -- --port /dev/ttyACM1
```

The FIDO2 credential store uses `0x3e0000..0x3f0000` and RMK storage uses
`0x3f0000..0x400000`; the left half expects an HMAC key provisioned on the
ESP32-C6 eFuse. See [ESP32-C6 security and provisioning](../../../docs/docs/main/docs/configuration/fido2-security.md)
for generic key-block, Secure Boot, flash-encryption, JTAG-lockout, and trait
details, and [firmware-provisioning.md](firmware-provisioning.md) for the
Dried Kumquat build/split/sign/flash pipeline.

## Pinout

Pin assignments are taken from the KiCad schematic/PCB in `dried_kumquat/`.
TX/RX on the ESP32-C6 SuperMini are GPIO16/GPIO17.

### Matrix

| Signal | Left (central, U1) | Right (peripheral 0, U3) |
| ------ | ------------------ | ------------------------ |
| ROW0   | GPIO14             | GPIO5                    |
| ROW1   | GPIO9              | GPIO6                    |
| ROW2   | GPIO8              | GPIO7                    |
| ROW3   | GPIO7              | GPIO20                   |
| COL0   | GPIO16 (TX)        | GPIO16 (TX)              |
| COL1   | GPIO17 (RX)        | GPIO17 (RX)              |
| COL2   | GPIO20             | GPIO0                    |
| COL3   | GPIO19             | GPIO1                    |
| COL4   | GPIO18             | GPIO2                    |
| COL5   | GPIO15             | GPIO3                    |

Both halves use the default col2row matrix with diodes from switches to rows.
The left matrix is 4x6 in unified columns 0..5; the right is 4x6 in unified
columns 6..11. Right thumb keys are on schematic COL3..COL5, i.e. unified
matrix positions `(3,9)`, `(3,10)`, and `(3,11)`.

### E-paper (WeAct 1.54", JD79660AA, SPI2)

The e-paper is installed only on the left (central) half (U2); the right half
has no display configured.

| Signal | Left (U2) |
| ------ | --------- |
| SCK    | GPIO6     |
| MOSI   | GPIO5     |
| CS     | GPIO1     |
| DC     | GPIO4     |
| RST    | GPIO2     |
| BUSY   | GPIO3     |

MISO is unused. The display uses 200x200 resolution and a 30 s minimum
event-driven refresh interval; the renderer debounces visible changes for 3 s
and polls battery level every 10 minutes.

### Battery and FIDO2

| Signal         | Left (U1) | Right (U3) |
| -------------- | --------- | ---------- |
| Battery ADC    | GPIO0     | GPIO4      |
| ADC divider    | 10k / 10k | 10k / 10k  |
| FIDO2 presence | (3,3)     | (3,11)     |

The battery switches SW43/SW44 connect the battery positive rail to the
SuperMini `B+` pin; the 10k/10k dividers R1/R2 (left) and R3/R4 (right) feed
the ADC pins. The outer thumb keys `(3,3)` and `(3,11)` are reserved for the
two-key FIDO2 presence combo on every layer; their keymap actions are replaced
with `User(31)` by the FIDO2 config codegen.

The layout in `keyboard.toml` and `vial.json` has unified matrix dimensions
4x12 and follows the physical switch placement from `dried_kumquat/layout.json`
(note that the right thumb keys occupy unified matrix columns 9..11 even
though they sit visually under columns 6..8).
