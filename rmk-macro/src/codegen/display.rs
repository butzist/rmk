use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use rmk_config::parse_display_resolution;
use rmk_config::resolved::hardware::{
    ChipSeries, CommunicationProtocol, DisplayConfig, DisplayDriver, I2cConfig, SpiConfig,
};

/// Generate display initialization, interrupt bindings, and the processor task.
pub(crate) fn expand_display_config(
    chip_series: &ChipSeries,
    config: Option<&DisplayConfig>,
) -> (TokenStream, TokenStream, Option<TokenStream>) {
    let Some(config) = config else {
        return (TokenStream::new(), TokenStream::new(), None);
    };

    let (protocol_init, interrupts) = match &config.protocol {
        CommunicationProtocol::I2c(i2c) => expand_i2c(chip_series, i2c),
        CommunicationProtocol::Spi(spi) => (expand_spi_init(chip_series, spi), TokenStream::new()),
    };
    let driver_init = expand_display_driver_init(config);
    let processor_init = expand_display_processor_init(config);
    let init = quote! {
        #protocol_init
        #driver_init
        #processor_init
    };

    (init, interrupts, Some(quote! { display_processor.run() }))
}

fn expand_i2c(chip_series: &ChipSeries, i2c: &I2cConfig) -> (TokenStream, TokenStream) {
    let instance = format_ident!("{}", i2c.instance.to_uppercase());
    let interrupt_instance = format_ident!("{}", i2c.instance);
    let sda = format_ident!("{}", i2c.sda);
    let scl = format_ident!("{}", i2c.scl);

    match chip_series {
        ChipSeries::Rp2040 => {
            let irq = format_ident!("{}_IRQ", i2c.instance);
            let init = quote! {
                let display_i2c = ::embassy_rp::i2c::I2c::new(
                    p.#instance, p.#scl, p.#sda, Irqs, ::embassy_rp::i2c::Config::default()
                );
            };
            let interrupts = quote! {
                #irq => ::embassy_rp::i2c::InterruptHandler<::embassy_rp::peripherals::#interrupt_instance>;
            };
            (init, interrupts)
        }
        ChipSeries::Nrf52 => {
            let init = quote! {
                static DISPLAY_I2C_BUF: ::static_cell::StaticCell<[u8; 256]> = ::static_cell::StaticCell::new();
                let display_i2c_buf = DISPLAY_I2C_BUF.init([0u8; 256]);
                let display_i2c = ::embassy_nrf::twim::Twim::new(
                    p.#instance, Irqs, p.#sda, p.#scl, ::embassy_nrf::twim::Config::default(), display_i2c_buf
                );
            };
            let interrupts = quote! {
                #interrupt_instance => ::embassy_nrf::twim::InterruptHandler<::embassy_nrf::peripherals::#interrupt_instance>;
            };
            (init, interrupts)
        }
        ChipSeries::Stm32 => {
            let (Some(tx_dma), Some(rx_dma), Some(tx_dma_irq), Some(rx_dma_irq)) =
                (&i2c.tx_dma, &i2c.rx_dma, &i2c.tx_dma_irq, &i2c.rx_dma_irq)
            else {
                panic!(
                    "STM32 I2C displays require `tx_dma`, `rx_dma`, `tx_dma_irq`, and `rx_dma_irq` in the display's `protocol.i2c` table"
                );
            };
            let tx_dma = format_ident!("{}", tx_dma);
            let rx_dma = format_ident!("{}", rx_dma);
            let event_irq = i2c
                .event_irq
                .clone()
                .unwrap_or_else(|| format!("{instance}_EV"));
            let error_irq = i2c
                .error_irq
                .clone()
                .unwrap_or_else(|| format!("{instance}_ER"));

            let init = quote! {
                let display_i2c = ::embassy_stm32::i2c::I2c::new(
                    p.#instance, p.#scl, p.#sda, p.#tx_dma, p.#rx_dma, Irqs,
                    ::embassy_stm32::i2c::Config::default(),
                );
            };

            // A vector can serve multiple DMA channels or both I2C handlers.
            let mut bindings = BTreeMap::<_, Vec<_>>::new();
            for (irq, handler) in [
                (
                    &event_irq,
                    quote! { ::embassy_stm32::i2c::EventInterruptHandler<::embassy_stm32::peripherals::#instance> },
                ),
                (
                    &error_irq,
                    quote! { ::embassy_stm32::i2c::ErrorInterruptHandler<::embassy_stm32::peripherals::#instance> },
                ),
                (
                    tx_dma_irq,
                    quote! { ::embassy_stm32::dma::InterruptHandler<::embassy_stm32::peripherals::#tx_dma> },
                ),
                (
                    rx_dma_irq,
                    quote! { ::embassy_stm32::dma::InterruptHandler<::embassy_stm32::peripherals::#rx_dma> },
                ),
            ] {
                bindings.entry(irq).or_default().push(handler);
            }
            let interrupts = bindings
                .into_iter()
                .map(|(irq, handlers)| {
                    let irq = format_ident!("{}", irq);
                    quote! { #irq => #(#handlers),*; }
                })
                .collect();
            (init, interrupts)
        }
        ChipSeries::Esp32 => {
            // The display drivers need `embedded_hal_async::i2c::I2c`, which esp-hal implements for
            // the async driver only.
            let init = quote! {
                let display_i2c = ::esp_hal::i2c::master::I2c::new(
                    p.#instance, ::esp_hal::i2c::master::Config::default()
                )
                .unwrap()
                .with_sda(p.#sda)
                .with_scl(p.#scl)
                .into_async();
            };
            (init, TokenStream::new())
        }
    }
}


fn expand_spi_init(chip_series: &ChipSeries, spi: &SpiConfig) -> TokenStream {
    if *chip_series != ChipSeries::Esp32 {
        panic!("SPI display interfaces are supported only on ESP32");
    }

    let instance = format_ident!("{}", spi.instance.to_uppercase());
    let sck = format_ident!("{}", spi.sck);
    let mosi = format_ident!("{}", spi.mosi);
    let frequency = spi.frequency.unwrap_or(2_000_000);
    let mode = format_ident!("_{}", spi.mode.unwrap_or(0));

    quote! {
        let display_spi = ::esp_hal::spi::master::Spi::new(
            p.#instance,
            ::esp_hal::spi::master::Config::default()
                .with_frequency(::esp_hal::time::Rate::from_hz(#frequency))
                .with_mode(::esp_hal::spi::Mode::#mode),
        )
        .unwrap()
        .into_async()
        .with_sck(p.#sck)
        .with_mosi(p.#mosi);
    }
}

fn get_i2c_address(config: &DisplayConfig) -> u8 {
    match &config.protocol {
        CommunicationProtocol::I2c(i2c) => i2c.address,
        CommunicationProtocol::Spi(_) => panic!("SPI display driver does not have an I2C address"),
    }
}

fn get_spi_config(config: &DisplayConfig) -> &SpiConfig {
    match &config.protocol {
        CommunicationProtocol::Spi(spi) => spi,
        CommunicationProtocol::I2c(_) => {
            panic!("driver = \"jd79660\" requires [display.protocol.spi]")
        }
    }
}

fn expand_display_driver_init(config: &DisplayConfig) -> TokenStream {
    match &config.driver {
        DisplayDriver::Jd79660 => {
            let spi = get_spi_config(config);
            let cs = format_ident!(
                "{}",
                spi.cs
                    .as_deref()
                    .expect("[display.protocol.spi] cs is required for driver = \"jd79660\"")
            );
            let dc = format_ident!(
                "{}",
                spi.dc
                    .as_deref()
                    .expect("[display.protocol.spi] dc is required for driver = \"jd79660\"")
            );
            let rst = format_ident!(
                "{}",
                spi.rst
                    .as_deref()
                    .expect("[display.protocol.spi] rst is required for driver = \"jd79660\"")
            );
            let busy = format_ident!(
                "{}",
                spi.busy
                    .as_deref()
                    .expect("[display.protocol.spi] busy is required for driver = \"jd79660\"")
            );
            let (width, height) = jd79660_resolution(config);
            let width = width as usize;
            let height = height as usize;
            let framebuffer_len = width * height / 4;
            let rotation = match config.rotation {
                0 => quote! { Rotate0 },
                90 => quote! { Rotate90 },
                180 => quote! { Rotate180 },
                270 => quote! { Rotate270 },
                rotation => panic!(
                    "Unsupported display rotation '{}'. Supported: 0, 90, 180, 270",
                    rotation
                ),
            };

            quote! {
                let display = ::rmk::display::drivers::jd79660::Jd79660Eink::<_, _, _, _, _, #width, #height, #framebuffer_len>::new(
                    display_spi,
                    ::esp_hal::gpio::Output::new(
                        p.#cs,
                        ::esp_hal::gpio::Level::High,
                        ::esp_hal::gpio::OutputConfig::default(),
                    ),
                    ::esp_hal::gpio::Output::new(
                        p.#dc,
                        ::esp_hal::gpio::Level::Low,
                        ::esp_hal::gpio::OutputConfig::default(),
                    ),
                    ::esp_hal::gpio::Output::new(
                        p.#rst,
                        ::esp_hal::gpio::Level::High,
                        ::esp_hal::gpio::OutputConfig::default(),
                    ),
                    ::esp_hal::gpio::Input::new(
                        p.#busy,
                        ::esp_hal::gpio::InputConfig::default().with_pull(::esp_hal::gpio::Pull::Up),
                    ),
                )
                .with_rotation(::rmk::display::drivers::jd79660::Jd79660Rotation::#rotation);
            }
        }
        DisplayDriver::Ssd1306 => {
            let address = get_i2c_address(config);
            let display_size = parse_ssd1306_size(&config.size);
            let rotation = oled_rotation(config.rotation);
            quote! {
                let display_interface = ::rmk::display::ssd1306::I2CDisplayInterface::new_custom_address(display_i2c, #address);
                let display = ::rmk::display::ssd1306::Ssd1306Async::new(
                    display_interface,
                    #display_size,
                    ::rmk::display::ssd1306::prelude::DisplayRotation::#rotation,
                ).into_buffered_graphics_mode();
            }
        }
        driver @ (DisplayDriver::Sh1106
        | DisplayDriver::Sh1107
        | DisplayDriver::Sh1108
        | DisplayDriver::Ssd1309) => {
            let address = get_i2c_address(config);
            let display_variant_path = parse_oled_async_variant(driver, &config.size);
            let rotation = oled_rotation(config.rotation);
            quote! {
                let display_interface = ::rmk::display::display_interface_i2c::I2CInterface::new(display_i2c, #address, 0x40);
                let display: ::rmk::display::oled_async::mode::graphics::GraphicsMode<_, _> =
                    ::rmk::display::oled_async::Builder::new(#display_variant_path {})
                        .with_rotation(::rmk::display::oled_async::displayrotation::DisplayRotation::#rotation)
                        .connect(display_interface)
                        .into();
            }
        }
    }
}

fn expand_display_processor_init(config: &DisplayConfig) -> TokenStream {
    let renderer_path = config.renderer.as_deref().or_else(|| {
        matches!(config.driver, DisplayDriver::Jd79660).then_some("Eink4ColorRenderer")
    });
    let constructor = if let Some(renderer_path) = renderer_path {
        // Allow bare names like "OledRenderer" as shorthand for "::rmk::display::OledRenderer".
        let full_path = if renderer_path.contains("::") {
            renderer_path.to_string()
        } else {
            format!("::rmk::display::{}", renderer_path)
        };
        let renderer_type: syn::Type = syn::parse_str(&full_path)
            .unwrap_or_else(|e| panic!("Invalid renderer type path '{}': {}", renderer_path, e));
        quote! {
            ::rmk::display::DisplayProcessor::with_renderer(
                display,
                #renderer_type::default(),
            )
        }
    } else {
        quote! {
            ::rmk::display::DisplayProcessor::new(display)
        }
    };

    let render_interval = config.render_interval.map(|ms| {
        quote! {
            .with_render_interval(::embassy_time::Duration::from_millis(#ms))
        }
    });

    let min_render_interval = config.min_render_interval.map(|ms| {
        quote! {
            .with_min_render_interval(::embassy_time::Duration::from_millis(#ms))
        }
    });

    quote! {
        let mut display_processor = #constructor
            #render_interval
            #min_render_interval;
    }
}

fn oled_rotation(rotation: u16) -> TokenStream {
    match rotation {
        0 => quote! { Rotate0 },
        90 => quote! { Rotate90 },
        180 => quote! { Rotate180 },
        270 => quote! { Rotate270 },
        rotation => panic!(
            "Unsupported display rotation '{}'. Supported: 0, 90, 180, 270",
            rotation
        ),
    }
}

fn jd79660_resolution(config: &DisplayConfig) -> (u32, u32) {
    match &config.resolution {
        Some(resolution) => {
            parse_display_resolution(resolution).unwrap_or_else(|e| panic!("{}", e))
        }
        None => (200, 200),
    }
}

fn parse_ssd1306_size(size: &str) -> TokenStream {
    match size {
        "128x64" => quote! { ::rmk::display::ssd1306::prelude::DisplaySize128x64 },
        "128x32" => quote! { ::rmk::display::ssd1306::prelude::DisplaySize128x32 },
        "96x16" => quote! { ::rmk::display::ssd1306::prelude::DisplaySize96x16 },
        "72x40" => quote! { ::rmk::display::ssd1306::prelude::DisplaySize72x40 },
        "64x48" => quote! { ::rmk::display::ssd1306::prelude::DisplaySize64x48 },
        _ => panic!(
            "Unsupported SSD1306 display size '{}'. Supported: 128x64, 128x32, 96x16, 72x40, 64x48",
            size
        ),
    }
}

fn parse_oled_async_variant(driver: &DisplayDriver, size: &str) -> TokenStream {
    let (module, variant_name) = match (driver, size) {
        (DisplayDriver::Sh1106, "128x64") => ("sh1106", "Sh1106_128_64"),
        (DisplayDriver::Sh1107, "64x128") => ("sh1107", "Sh1107_64_128"),
        (DisplayDriver::Sh1107, "128x128") => ("sh1107", "Sh1107_128_128"),
        (DisplayDriver::Sh1108, "64x160") => ("sh1108", "Sh1108_64_160"),
        (DisplayDriver::Sh1108, "96x160") => ("sh1108", "Sh1108_96_160"),
        (DisplayDriver::Sh1108, "128x160") => ("sh1108", "Sh1108_128_160"),
        (DisplayDriver::Sh1108, "160x160") => ("sh1108", "Sh1108_160_160"),
        (DisplayDriver::Ssd1309, "128x64") => ("ssd1309", "Ssd1309_128_64"),
        (DisplayDriver::Sh1106, _) => {
            panic!(
                "Unsupported SH1106 display size '{}'. Supported: 128x64",
                size
            )
        }
        (DisplayDriver::Sh1107, _) => {
            panic!(
                "Unsupported SH1107 display size '{}'. Supported: 64x128, 128x128",
                size
            )
        }
        (DisplayDriver::Sh1108, _) => panic!(
            "Unsupported SH1108 display size '{}'. Supported: 64x160, 96x160, 128x160, 160x160",
            size
        ),
        (DisplayDriver::Ssd1309, _) => {
            panic!(
                "Unsupported SSD1309 display size '{}'. Supported: 128x64",
                size
            )
        }
        _ => unreachable!(),
    };

    let module_ident = format_ident!("{}", module);
    let variant_ident = format_ident!("{}", variant_name);

    quote! { ::rmk::display::oled_async::displays::#module_ident::#variant_ident }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eink_config() -> DisplayConfig {
        DisplayConfig {
            driver: DisplayDriver::Jd79660,
            protocol: CommunicationProtocol::Spi(SpiConfig {
                instance: "SPI2".into(),
                sck: "GPIO10".into(),
                mosi: "GPIO11".into(),
                miso: String::new(),
                cs: Some("GPIO12".into()),
                cpi: None,
                tx_dma: None,
                rx_dma: None,
                frequency: Some(1_000_000),
                mode: Some(0),
                dc: Some("GPIO13".into()),
                rst: Some("GPIO14".into()),
                busy: Some("GPIO15".into()),
            }),
            size: "1.54".into(),
            resolution: Some("200x200".into()),
            rotation: 90,
            renderer: None,
            render_interval: None,
            min_render_interval: Some(1000),
        }
    }

    fn compact(tokens: TokenStream) -> String {
        tokens
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    #[test]
    fn expands_eink_spi_bus_with_configured_pins_and_timing() {
        let tokens = compact(expand_spi_init(
            &ChipSeries::Esp32,
            get_spi_config(&eink_config()),
        ));
        assert!(tokens.contains("p.SPI2"), "{tokens}");
        assert!(tokens.contains("Rate::from_hz(1000000u32)"), "{tokens}");
        assert!(tokens.contains("Mode::_0"), "{tokens}");
        assert!(tokens.contains("with_sck(p.GPIO10)"), "{tokens}");
        assert!(tokens.contains("with_mosi(p.GPIO11)"), "{tokens}");
    }

    #[test]
    fn expands_eink_driver_resolution_rotation_and_processor() {
        let config = eink_config();
        let (init, _interrupts, task) = expand_display_config(&ChipSeries::Esp32, Some(&config));
        let init = compact(init);
        let task = compact(task.expect("e-ink display should register a processor task"));

        assert!(
            init.contains("Jd79660Eink::<_,_,_,_,_,200usize,200usize,10000usize>"),
            "{init}"
        );
        assert!(init.contains("p.GPIO12"), "{init}");
        assert!(init.contains("p.GPIO15"), "{init}");
        assert!(init.contains("Pull::Up"), "{init}");
        assert!(init.contains("Jd79660Rotation::Rotate90"), "{init}");
        assert!(
            init.contains("::rmk::display::Eink4ColorRenderer::default()"),
            "{init}"
        );
        assert!(
            init.contains("with_min_render_interval"),
            "{init}"
        );
        assert!(task.contains("display_processor.run()"), "{task}");
    }
}
