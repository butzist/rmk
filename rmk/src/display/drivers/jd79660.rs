//! SPI driver for JD79660AA four-color e-paper panels.
//!
//! Command sequences come from the [`epdsi`] crate; this module adapts its
//! async SPI device requirements, maps draw calls, and packs RMK's framebuffer
//! into the panel's 2-bits-per-pixel format.

use core::convert::Infallible;
use core::fmt::Debug;

use embedded_graphics::pixelcolor::PixelColor;
use embedded_graphics::pixelcolor::raw::RawU2;
use embedded_graphics::prelude::*;
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal::spi::{ErrorKind, Operation};
use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::{ErrorType, SpiBus as AsyncSpiBus, SpiDevice};
use epdsi::controllers::Jd79660Controller;
use epdsi::{ColorChannel, ColorMode, EpdBuilder, EpdDriver, EpdPanel, SpiBusWrapper};

use super::super::DisplayDriver;

/// Pixel colors supported by the quad-color panel.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub enum Eink4Color {
    /// Black, raw panel code `0b00`.
    Black,
    /// White, raw panel code `0b01`.
    #[default]
    White,
    /// Yellow, raw panel code `0b10`.
    Yellow,
    /// Red, raw panel code `0b11`.
    Red,
}

impl Eink4Color {
    const fn code(self) -> u8 {
        match self {
            Self::Black => 0b00,
            Self::White => 0b01,
            Self::Yellow => 0b10,
            Self::Red => 0b11,
        }
    }
}

impl PixelColor for Eink4Color {
    type Raw = RawU2;
}

impl From<RawU2> for Eink4Color {
    fn from(raw: RawU2) -> Self {
        match raw.into_inner() {
            0b00 => Self::Black,
            0b10 => Self::Yellow,
            0b11 => Self::Red,
            _ => Self::White,
        }
    }
}

impl From<Eink4Color> for RawU2 {
    fn from(color: Eink4Color) -> Self {
        RawU2::new(color.code())
    }
}

/// Default panel width in pixels.
pub const WIDTH: usize = 200;
/// Default panel height in pixels.
pub const HEIGHT: usize = 200;
/// Bytes needed for one default 2-bits-per-pixel frame.
pub const FRAMEBUFFER_LEN: usize = WIDTH * HEIGHT / 4;
const WHITE_BYTE: u8 = 0x55;

/// Rotation applied to draws before they reach the panel framebuffer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Jd79660Rotation {
    /// No rotation.
    #[default]
    Rotate0,
    /// Rotate draws 90 degrees clockwise.
    Rotate90,
    /// Rotate draws 180 degrees.
    Rotate180,
    /// Rotate draws 270 degrees clockwise.
    Rotate270,
}

const INIT_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(10);
const REFRESH_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(35);

/// Static panel geometry for a JD79660AA quad-color panel.
struct Jd79660Panel<const W: usize, const H: usize>;

impl<const W: usize, const H: usize> EpdPanel for Jd79660Panel<W, H> {
    const WIDTH: u32 = W as u32;
    const HEIGHT: u32 = H as u32;
    const COLOR_MODE: ColorMode = ColorMode::QuadColor;
}

type PanelDriver<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize> =
    EpdDriver<SpiBusWrapper<CsSpi<SPI, CS>, DC, RST, BUSY>, Jd79660Controller, Jd79660Panel<W, H>>;

/// JD79660 e-paper driver using an async SPI bus and discrete control pins.
///
/// `SPI` must implement [`embedded_hal_async::spi::SpiBus`] with `u8` words.
/// This driver takes ownership of the SPI bus and its chip-select pin.
pub struct Jd79660Eink<
    SPI,
    CS,
    DC,
    RST,
    BUSY,
    const W: usize = WIDTH,
    const H: usize = HEIGHT,
    const LEN: usize = FRAMEBUFFER_LEN,
> {
    epd: PanelDriver<SPI, CS, DC, RST, BUSY, W, H>,
    frame: [u8; LEN],
    rotation: Jd79660Rotation,
}

impl<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize, const LEN: usize>
    Jd79660Eink<SPI, CS, DC, RST, BUSY, W, H, LEN>
{
    /// Set the rotation used when mapping draw calls to panel pixels.
    pub fn with_rotation(mut self, rotation: Jd79660Rotation) -> Self {
        self.rotation = rotation;
        self
    }

    const fn logical_size(&self) -> (i32, i32) {
        match self.rotation {
            Jd79660Rotation::Rotate0 | Jd79660Rotation::Rotate180 => (W as i32, H as i32),
            Jd79660Rotation::Rotate90 | Jd79660Rotation::Rotate270 => (H as i32, W as i32),
        }
    }

    fn physical_point(&self, x: i32, y: i32) -> (i32, i32) {
        physical_point(self.rotation, W, H, x, y)
    }
}

fn physical_point(rotation: Jd79660Rotation, width: usize, height: usize, x: i32, y: i32) -> (i32, i32) {
    match rotation {
        Jd79660Rotation::Rotate0 => (x, y),
        Jd79660Rotation::Rotate90 => (width as i32 - 1 - y, x),
        Jd79660Rotation::Rotate180 => (width as i32 - 1 - x, height as i32 - 1 - y),
        Jd79660Rotation::Rotate270 => (y, height as i32 - 1 - x),
    }
}

impl<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize, const LEN: usize>
    Jd79660Eink<SPI, CS, DC, RST, BUSY, W, H, LEN>
where
    SPI: AsyncSpiBus<u8>,
    CS: OutputPin,
    DC: OutputPin,
    RST: OutputPin,
    BUSY: InputPin + Wait,
{
    /// Wrap an SPI bus and the panel's control pins for a `W` x `H` panel.
    ///
    /// `W` must be a positive multiple of four: the controller packs four
    /// 2-bpp pixels into each framebuffer byte. `LEN` must be at least
    /// `W * H / 4`.
    pub fn new(spi: SPI, cs: CS, dc: DC, rst: RST, busy: BUSY) -> Self {
        const {
            assert!(W > 0, "e-paper width must be positive");
            assert!(W.is_multiple_of(4), "e-paper width must be a multiple of four pixels");
            assert!(H > 0, "e-paper height must be positive");
            assert!(LEN >= W * H / 4, "framebuffer is too small for the panel");
        }
        let bus = SpiBusWrapper::new(CsSpi::new(spi, cs), dc, rst, busy);
        let controller = Jd79660Controller::new(W as u32, H as u32);
        let epd = EpdBuilder::<_, Jd79660Panel<W, H>>::new(controller).build(bus);
        Self {
            epd,
            frame: [WHITE_BYTE; LEN],
            rotation: Jd79660Rotation::default(),
        }
    }
}

impl<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize, const LEN: usize> OriginDimensions
    for Jd79660Eink<SPI, CS, DC, RST, BUSY, W, H, LEN>
{
    fn size(&self) -> Size {
        let (width, height) = self.logical_size();
        Size::new(width as u32, height as u32)
    }
}

impl<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize, const LEN: usize> DrawTarget
    for Jd79660Eink<SPI, CS, DC, RST, BUSY, W, H, LEN>
{
    type Color = Eink4Color;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let (width, height) = self.logical_size();
        for Pixel(Point { x, y }, color) in pixels {
            if !(0..width).contains(&x) || !(0..height).contains(&y) {
                continue;
            }
            let (x, y) = self.physical_point(x, y);
            set_pixel(&mut self.frame, W, x as usize, y as usize, color);
        }
        Ok(())
    }
}

impl<SPI, CS, DC, RST, BUSY, const W: usize, const H: usize, const LEN: usize> DisplayDriver
    for Jd79660Eink<SPI, CS, DC, RST, BUSY, W, H, LEN>
where
    SPI: AsyncSpiBus<u8>,
    CS: OutputPin,
    DC: OutputPin,
    RST: OutputPin,
    BUSY: InputPin + Wait,
{
    async fn init(&mut self) {
        let mut delay = EmbassyDelay;
        if !matches!(
            embassy_time::with_timeout(INIT_TIMEOUT, self.epd.init(&mut delay)).await,
            Ok(Ok(()))
        ) {
            warn!("[display] JD79660 init failed or timed out");
        }
    }

    async fn flush(&mut self) {
        let mut delay = EmbassyDelay;
        let epd = &mut self.epd;
        let frame = &self.frame[..W * H / 4];
        // The panel is put into deep sleep after every refresh, so each flush
        // starts with the controller's reset and init sequence.
        let result = embassy_time::with_timeout(REFRESH_TIMEOUT, async {
            epd.init(&mut delay).await?;
            match epd.write_frame(ColorChannel::BlackWhite, frame).await {
                Ok(()) => {
                    let refresh = epd.refresh(&mut delay).await;
                    let sleep = epd.sleep(&mut delay).await;
                    refresh?;
                    sleep
                }
                Err(error) => {
                    let _ = epd.sleep(&mut delay).await;
                    Err(error)
                }
            }
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            warn!("[display] JD79660 refresh failed or timed out");
        }
    }
}

/// Async delay backed by the Embassy timer.
struct EmbassyDelay;

impl DelayNs for EmbassyDelay {
    async fn delay_ns(&mut self, ns: u32) {
        embassy_time::Timer::after(embassy_time::Duration::from_nanos(ns as u64)).await;
    }
}

/// Error returned by [`CsSpi`], keeping SPI and chip-select failures apart.
#[derive(Debug)]
enum CsSpiError<SPIE, CSE> {
    Spi(SPIE),
    Cs(CSE),
}

impl<SPIE, CSE> embedded_hal::spi::Error for CsSpiError<SPIE, CSE>
where
    SPIE: Debug,
    CSE: Debug,
{
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

/// Adapts an exclusive async SPI bus plus a chip-select pin to [`SpiDevice`].
///
/// `embedded-hal-bus` 0.3 only ships blocking `SpiDevice` implementations, so
/// the async path needs a small wrapper that asserts CS around each
/// transaction and flushes the bus before releasing it.
struct CsSpi<SPI, CS> {
    spi: SPI,
    cs: CS,
}

impl<SPI, CS> CsSpi<SPI, CS> {
    fn new(spi: SPI, cs: CS) -> Self {
        Self { spi, cs }
    }
}

impl<SPI, CS> ErrorType for CsSpi<SPI, CS>
where
    SPI: ErrorType,
    CS: OutputPin,
{
    type Error = CsSpiError<SPI::Error, CS::Error>;
}

impl<SPI, CS> SpiDevice<u8> for CsSpi<SPI, CS>
where
    SPI: AsyncSpiBus<u8>,
    CS: OutputPin,
{
    async fn transaction(&mut self, operations: &mut [Operation<'_, u8>]) -> Result<(), Self::Error> {
        self.cs.set_low().map_err(CsSpiError::Cs)?;

        let mut result: Result<(), Self::Error> = Ok(());
        for operation in operations {
            let step = match operation {
                Operation::Read(buf) => self.spi.read(buf).await,
                Operation::Write(buf) => self.spi.write(buf).await,
                Operation::Transfer(read, write) => self.spi.transfer(read, write).await,
                Operation::TransferInPlace(buf) => self.spi.transfer_in_place(buf).await,
                Operation::DelayNs(ns) => {
                    embassy_time::Timer::after(embassy_time::Duration::from_nanos(*ns as u64)).await;
                    Ok(())
                }
            };
            if let Err(error) = step {
                result = Err(CsSpiError::Spi(error));
                break;
            }
        }

        if result.is_ok()
            && let Err(error) = self.spi.flush().await
        {
            result = Err(CsSpiError::Spi(error));
        }

        let released = self.cs.set_high().map_err(CsSpiError::Cs);
        result.and(released)
    }
}

fn set_pixel(buffer: &mut [u8], width: usize, x: usize, y: usize, color: Eink4Color) {
    let index = y * (width / 4) + x / 4;
    let shift = 6 - (x % 4) * 2;
    if let Some(byte) = buffer.get_mut(index) {
        *byte = (*byte & !(0b11 << shift)) | (color.code() << shift);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_packs_two_bits_per_pixel_msb_first() {
        let mut buffer = [0xFFu8; FRAMEBUFFER_LEN];

        set_pixel(&mut buffer, WIDTH, 0, 0, Eink4Color::Black);
        set_pixel(&mut buffer, WIDTH, 1, 0, Eink4Color::White);
        set_pixel(&mut buffer, WIDTH, 2, 0, Eink4Color::Yellow);
        set_pixel(&mut buffer, WIDTH, 3, 0, Eink4Color::Red);
        assert_eq!(buffer[0], 0b00_01_10_11);

        set_pixel(&mut buffer, WIDTH, 199, 199, Eink4Color::Black);
        assert_eq!(buffer[FRAMEBUFFER_LEN - 1], 0b11_11_11_00);
    }

    #[test]
    fn rotation_maps_non_square_logical_points_inside_physical_panel() {
        let width = 200;
        let height = 100;
        assert_eq!(physical_point(Jd79660Rotation::Rotate90, width, height, 0, 0), (199, 0));
        assert_eq!(
            physical_point(Jd79660Rotation::Rotate90, width, height, 99, 199),
            (0, 99)
        );
        assert_eq!(physical_point(Jd79660Rotation::Rotate270, width, height, 0, 0), (0, 99));
        assert_eq!(
            physical_point(Jd79660Rotation::Rotate270, width, height, 99, 199),
            (199, 0)
        );
        assert_eq!(
            physical_point(Jd79660Rotation::Rotate180, width, height, 0, 0),
            (199, 99)
        );
    }

    #[test]
    fn colors_round_trip_through_raw_codes() {
        for color in [
            Eink4Color::Black,
            Eink4Color::White,
            Eink4Color::Yellow,
            Eink4Color::Red,
        ] {
            let raw: RawU2 = color.into();
            assert_eq!(Eink4Color::from(raw), color);
        }
    }
}
