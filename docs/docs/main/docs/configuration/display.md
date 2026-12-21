# Display

This page covers the `keyboard.toml` configuration for displays. For supported drivers, custom renderers, and the Rust API, see the [Display feature documentation](../features/display).

## `[display]`

Configures the display for non-split keyboards. For split keyboards, use `[split.central.display]` and/or `[split.peripheral.display]` instead — see [Split Keyboard Display](#split-keyboard-display).

### Display Fields

| Field                 | Required | Default                                      | Description                                                                                                                                              |
| --------------------- | -------- | -------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `driver`              | Yes      | —                                            | Display driver: `ssd1306`, `sh1106`, `sh1107`, `sh1108`, `ssd1309`, or `jd79660`                                                                         |
| `size`                | Yes      | —                                            | Display size. OLED drivers accept the `WIDTHxHEIGHT` values below; `jd79660` accepts `1.54` or its pixel resolution                                     |
| `resolution`          | No       | —                                            | Pixel resolution as `WIDTHxHEIGHT`, matching the physical panel. Defaults to `200x200` for `jd79660`; unused by OLED drivers                              |
| `rotation`            | No       | `0`                                          | Display rotation in degrees: `0`, `90`, `180`, or `270`                                                                                                  |
| `renderer`            | No       | OLED: `"LogoRenderer"`; JD79660: `"Eink4ColorRenderer"` | Renderer to use. Built-in: `"OledRenderer"`, `"LogoRenderer"`, `"Eink4ColorRenderer"`. Custom: full Rust path; the type must implement `Default`   |
| `render_interval`     | No       | — (JD79660: `600000`)                        | Poll interval in ms for periodic redraws (animations). Omit for event-driven only; `jd79660` defaults to a 10-minute battery refresh poll                   |
| `min_render_interval` | No       | `33` (JD79660: `30000`)                      | Minimum time in ms between event-driven renders. Coalesces rapid events; `jd79660` enforces a 30 s minimum                                               |

Supported `size` values per driver:

- `ssd1306`: `128x64`, `128x32`, `96x16`, `72x40`, `64x48`
- `sh1106`: `128x64`
- `sh1107`: `64x128`, `128x128`
- `sh1108`: `64x160`, `96x160`, `128x160`, `160x160`
- `ssd1309`: `128x64`
- `jd79660`: `1.54` or `WIDTHxHEIGHT`; the default panel is `200x200`. The driver supports any positive width that is a multiple of four and any positive height, but the built-in `Eink4ColorRenderer` is laid out for `200x200`.

### `[display.protocol.i2c]`

| Field      | Required | Default | Description                                                    |
| ---------- | -------- | ------- | -------------------------------------------------------------- |
| `instance` | Yes      | —       | I2C peripheral instance (e.g. `"I2C0"`, `"I2C1"`, `"TWISPI0"`) |
| `sda`      | Yes      | —       | SDA pin                                                        |
| `scl`      | Yes      | —       | SCL pin                                                        |
| `address`  | No       | `0x3C`  | 7-bit I2C address                                              |

### `[display.protocol.spi]`

| Field      | Required | Default     | Description                                                       |
| ---------- | -------- | ----------- | ----------------------------------------------------------------- |
| `instance` | Yes      | —           | SPI peripheral instance (e.g. `"SPI2"`)                          |
| `sck`      | Yes      | —           | SCK pin                                                           |
| `mosi`     | Yes      | —           | MOSI pin                                                          |
| `miso`     | Yes      | —           | MISO pin; use `""` when the display does not use it               |
| `cs`       | Yes      | —           | Chip-select pin; required by `jd79660`                            |
| `frequency`| No       | `2000000`   | Bus frequency in Hz, from `78125` through `80000000` on ESP32-C6   |
| `mode`     | No       | `0`         | SPI mode number: `0`, `1`, `2`, or `3`                            |
| `dc`       | Yes      | —           | Data/command pin; required by `jd79660`                           |
| `rst`      | Yes      | —           | Reset pin; required by `jd79660`                                  |
| `busy`     | Yes      | —           | Busy pin; required by `jd79660`                                   |

SPI displays currently support only `jd79660` on ESP32-C6. Enable the `display` and `eink_jd79660` Cargo features for `rmk`.

### Examples

```toml
[display]
driver = "ssd1306"
size = "128x32"
rotation = 0
renderer = "OledRenderer"
min_render_interval = 10

[display.protocol.i2c]
instance = "I2C1"
scl = "PIN_3"
sda = "PIN_2"
```

### STM32

Set `tx_dma`, `rx_dma`, `tx_dma_irq`, and `rx_dma_irq` in `[display.protocol.i2c]` using the Embassy names for your chip. This example uses I2C1 on the STM32F411.

```toml
[display]
driver = "ssd1306"
size = "128x64"

[display.protocol.i2c]
instance = "I2C1"
scl = "PB6"
sda = "PB7"
tx_dma = "DMA1_CH6"
rx_dma = "DMA1_CH0"
tx_dma_irq = "DMA1_STREAM6"
rx_dma_irq = "DMA1_STREAM0"
```

The I2C interrupts default to the instance name with the `_EV` and `_ER` suffixes. Set `event_irq` and `error_irq` in the same table if your chip uses other names. For a shared vector, use the same interrupt name for both handlers.

If you use `#[Override(bind_interrupt)]`, include the I2C event and error handlers and both DMA channel handlers in your override.

### JD79660 e-paper

```toml
[display]
driver = "jd79660"
size = "1.54"
resolution = "200x200"
rotation = 90
min_render_interval = 30000

[display.protocol.spi]
instance = "SPI2"
sck = "GPIO10"
mosi = "GPIO11"
miso = ""
cs = "GPIO12"
frequency = 2_000_000
mode = 0
dc = "GPIO13"
rst = "GPIO14"
busy = "GPIO15"
```

## Split Keyboard Display

In a split keyboard, each half can have its own display. Use `[split.central.display]` and `[split.peripheral.display]` — the fields are the same as `[display]`.

```toml
[split.central.display]
driver = "ssd1306"
size = "128x64"
rotation = 0
render_interval = 33
min_render_interval = 10
renderer = "my_crate::DongleRenderer"

[split.central.display.protocol.i2c]
instance = "TWISPI0"
scl = "P0_17"
sda = "P0_20"

[split.peripheral.display]
driver = "ssd1306"
size = "128x32"
rotation = 90
render_interval = 33
min_render_interval = 10
renderer = "OledRenderer"

[split.peripheral.display.protocol.i2c]
instance = "TWISPI0"
scl = "P0_20"
sda = "P0_17"
```
