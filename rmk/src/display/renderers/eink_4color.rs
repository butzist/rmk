use core::fmt::Write as _;

use embassy_time::Duration;
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::{FONT_5X8, FONT_6X12};
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use embedded_graphics::text::{Baseline, Text};
use rmk_types::battery::{BatteryStatus, ChargeState};
#[cfg(feature = "_ble")]
use rmk_types::ble::BleState;

use super::super::drivers::jd79660::Eink4Color;
use crate::display::{DisplayRenderer, RenderContext};
use crate::event::BatteryStatusEvent;
#[cfg(feature = "fido2")]
use crate::event::FidoStatus;

const DEBOUNCE_INTERVAL: Duration = Duration::from_secs(3);
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const BATTERY_REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);

const CONTENT_KEY_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const CONTENT_KEY_PRIME: u64 = 0x100_0000_01b3;

#[derive(Clone, Copy, Default)]
struct BatteryView {
    level: Option<u8>,
    charging: bool,
}

impl BatteryView {
    fn from_status(status: BatteryStatus) -> Self {
        match status {
            BatteryStatus::Available { charge_state, level } => Self {
                level,
                charging: charge_state == ChargeState::Charging,
            },
            BatteryStatus::Unavailable => Self::default(),
        }
    }

    fn color(self) -> Eink4Color {
        match self.level {
            Some(level) if level <= 20 => Eink4Color::Red,
            Some(level) if level <= 50 => Eink4Color::Yellow,
            _ => Eink4Color::Black,
        }
    }
}

/// Status renderer for 4-color e-paper panels.
///
/// Shows the stable BLE/split connection state, Caps/Num lock, battery levels
/// and charging state, and the sleeping screen. It is designed for slow
/// full-refresh panels: visible-state changes are debounced, refreshes are
/// rate-limited, and battery percentage refreshes are polled slowly.
#[derive(Default)]
pub struct Eink4ColorRenderer;

impl DisplayRenderer<Eink4Color> for Eink4ColorRenderer {
    async fn render<D: DrawTarget<Color = Eink4Color>>(&mut self, ctx: &RenderContext, display: &mut D) {
        display.clear(Eink4Color::White).ok();
        separator(display, 30);

        if ctx.sleeping {
            large_text(display, "SLEEPING", 4, 44, Eink4Color::Black);
            return;
        }

        #[cfg(feature = "_ble")]
        {
            bluetooth_icon(display, 4, 7, Eink4Color::Black);
            let mut profile: heapless::String<8> = heapless::String::new();
            write!(profile, "P{}", ctx.connection.selected.saturating_add(1)).ok();
            large_text(display, &profile, 20, 4, Eink4Color::Black);

            let mut detail: heapless::String<40> = heapless::String::new();
            write_ble_detail(&ctx.connection, &mut detail);
            small_text(display, &detail, 4, 20, Eink4Color::Black);
        }
        #[cfg(not(feature = "_ble"))]
        large_text(display, "WIRED", 4, 4, Eink4Color::Black);

        state_pill(display, 4, 40, "CAPS", ctx.caps_lock);
        state_pill(display, 64, 40, "NUM", ctx.num_lock);

        let central = BatteryView::from_status(*ctx.battery);
        #[cfg(feature = "split")]
        {
            let peripheral = if ctx.peripherals_connected.first().copied().unwrap_or(false) {
                ctx.peripheral_batteries
                    .first()
                    .copied()
                    .map(|event| BatteryView::from_status(*event))
                    .unwrap_or_default()
            } else {
                BatteryView::default()
            };
            draw_battery_section(display, 4, 68, 84, "L", central);
            draw_battery_section(display, 102, 68, 84, "R", peripheral);

            separator(display, 150);
            let mut link: heapless::String<32> = heapless::String::new();
            write_split_detail(ctx, &mut link);
            small_text(display, &link, 4, 162, Eink4Color::Black);
        }
        #[cfg(not(feature = "split"))]
        {
            draw_battery_section(display, 4, 68, 170, "BATTERY", central);
            separator(display, 150);
        }

        #[cfg(feature = "fido2")]
        if let Some((text, color)) = fido_terminal_status(ctx.fido_status) {
            let y = if cfg!(feature = "split") { 174 } else { 162 };
            small_text(display, text, 4, y, color);
        }
    }

    fn min_refresh_interval(&self) -> Option<Duration> {
        Some(MIN_REFRESH_INTERVAL)
    }

    fn refresh_poll_interval(&self) -> Option<Duration> {
        Some(BATTERY_REFRESH_INTERVAL)
    }

    fn debounce_interval(&self) -> Duration {
        DEBOUNCE_INTERVAL
    }

    fn event_key(&self, ctx: &RenderContext) -> Option<u64> {
        Some(content_key(ctx, false))
    }

    fn periodic_key(&self, ctx: &RenderContext) -> Option<u64> {
        Some(content_key(ctx, true))
    }
}

fn content_key(ctx: &RenderContext, include_battery_level: bool) -> u64 {
    let mut hash = CONTENT_KEY_OFFSET;
    mix_bool(&mut hash, ctx.sleeping);
    if ctx.sleeping {
        return hash;
    }

    mix_bool(&mut hash, ctx.caps_lock);
    mix_bool(&mut hash, ctx.num_lock);
    mix_battery(&mut hash, ctx.battery, include_battery_level);

    #[cfg(feature = "_ble")]
    {
        mix_u64(&mut hash, u64::from(ctx.connection.selected));
        for profile in ctx.connection.ble.iter() {
            let state = match profile.state {
                BleState::Advertising => 1,
                BleState::Connected => 2,
                BleState::Inactive => 0,
            };
            mix_u64(&mut hash, state);
            mix_bool(&mut hash, profile.bonded);
        }
    }

    #[cfg(feature = "split")]
    {
        mix_bool(&mut hash, ctx.central_connected);
        for connected in ctx.peripherals_connected.iter() {
            mix_bool(&mut hash, *connected);
        }
        if let Some(battery) = ctx.peripheral_batteries.first() {
            mix_battery(&mut hash, *battery, include_battery_level);
        }
    }

    #[cfg(feature = "fido2")]
    mix_u64(&mut hash, fido_visible_code(ctx.fido_status));

    hash
}

#[cfg(feature = "fido2")]
fn fido_terminal_status(status: FidoStatus) -> Option<(&'static str, Eink4Color)> {
    match status {
        FidoStatus::Success => Some(("FIDO OK", Eink4Color::Black)),
        FidoStatus::Failed => Some(("FIDO FAILED", Eink4Color::Red)),
        FidoStatus::Timeout => Some(("FIDO TIMEOUT", Eink4Color::Red)),
        FidoStatus::Cancelled => Some(("FIDO CANCELLED", Eink4Color::Red)),
        FidoStatus::Idle | FidoStatus::WaitingForPresence | FidoStatus::Working => None,
    }
}

#[cfg(feature = "fido2")]
fn fido_visible_code(status: FidoStatus) -> u64 {
    match status {
        FidoStatus::Success => 1,
        FidoStatus::Failed => 2,
        FidoStatus::Timeout => 3,
        FidoStatus::Cancelled => 4,
        FidoStatus::Idle | FidoStatus::WaitingForPresence | FidoStatus::Working => 0,
    }
}

fn mix_u64(hash: &mut u64, value: u64) {
    *hash = (*hash ^ value).wrapping_mul(CONTENT_KEY_PRIME);
}

fn mix_bool(hash: &mut u64, value: bool) {
    mix_u64(hash, u64::from(value));
}

fn mix_battery(hash: &mut u64, status: BatteryStatusEvent, include_level: bool) {
    let view = BatteryView::from_status(status.0);
    mix_bool(hash, view.level.is_some());
    mix_bool(hash, view.charging);
    if include_level {
        mix_u64(hash, u64::from(view.level.unwrap_or(u8::MAX)));
    } else if let Some(level) = view.level {
        // Keep alert-color threshold changes responsive without refreshing for
        // every 1% ADC step.
        mix_bool(hash, level <= 20);
        mix_bool(hash, level <= 50);
    }
}

#[cfg(feature = "_ble")]
fn write_ble_detail(connection: &rmk_types::connection::ConnectionStatus, out: &mut heapless::String<40>) {
    let selected = connection.selected as usize;
    let mut any = false;

    for (index, profile) in connection.ble.iter().enumerate() {
        if index != selected && profile.state == BleState::Inactive && !profile.bonded {
            continue;
        }

        let state = match profile.state {
            BleState::Advertising => "ADV",
            BleState::Connected => "CONN",
            BleState::Inactive => "IDLE",
        };
        let mut entry: heapless::String<16> = heapless::String::new();
        write!(entry, "P{} {}", index.saturating_add(1), state).ok();
        if profile.bonded {
            entry.push_str(" B").ok();
        }

        let extra = entry.len() + usize::from(any);
        if out.len() + extra > 34 {
            break;
        }
        if any {
            out.push(' ').ok();
        }
        out.push_str(&entry).ok();
        any = true;
    }

    if !any {
        write!(out, "P{} IDLE", connection.selected.saturating_add(1)).ok();
    }
}

#[cfg(feature = "split")]
fn write_split_detail(ctx: &RenderContext, out: &mut heapless::String<32>) {
    write!(out, "SPLIT C:{}", if ctx.central_connected { "OK" } else { "--" }).ok();
    for (index, connected) in ctx.peripherals_connected.iter().enumerate() {
        write!(
            out,
            " P{}:{}",
            index.saturating_add(1),
            if *connected { "OK" } else { "--" }
        )
        .ok();
    }
}

fn draw_battery_section<D>(display: &mut D, x: i32, y: i32, width: i32, label: &str, battery: BatteryView)
where
    D: DrawTarget<Color = Eink4Color>,
{
    let color = battery.color();
    small_text(display, label, x, y, Eink4Color::Black);

    let (value, value_color) = match battery.level {
        Some(level) => {
            let mut text: heapless::String<8> = heapless::String::new();
            write!(text, "{level}%").ok();
            (text, color)
        }
        None if battery.charging => {
            let mut text: heapless::String<8> = heapless::String::new();
            text.push_str("CHG").ok();
            (text, Eink4Color::Yellow)
        }
        None => {
            let mut text: heapless::String<8> = heapless::String::new();
            text.push_str("N/A").ok();
            (text, Eink4Color::Black)
        }
    };
    large_text(display, &value, x, y + 12, value_color);
    if battery.charging {
        small_text(display, "CHARGING", x, y + 28, Eink4Color::Yellow);
    }
    battery_icon(
        display,
        x,
        y + 44,
        width,
        battery.level.unwrap_or(0),
        color,
        battery.charging,
    );
}

fn state_pill<D>(display: &mut D, x: i32, y: i32, label: &str, active: bool)
where
    D: DrawTarget<Color = Eink4Color>,
{
    let style = if active {
        PrimitiveStyle::with_fill(Eink4Color::Yellow)
    } else {
        PrimitiveStyle::with_stroke(Eink4Color::Black, 1)
    };
    Rectangle::new(Point::new(x, y), Size::new(52, 16))
        .into_styled(style)
        .draw(display)
        .ok();
    small_text(display, label, x + 16, y + 4, Eink4Color::Black);
}

fn small_text<D>(display: &mut D, value: &str, x: i32, y: i32, color: Eink4Color)
where
    D: DrawTarget<Color = Eink4Color>,
{
    Text::with_baseline(
        value,
        Point::new(x, y),
        MonoTextStyle::new(&FONT_5X8, color),
        Baseline::Top,
    )
    .draw(display)
    .ok();
}

fn large_text<D>(display: &mut D, value: &str, x: i32, y: i32, color: Eink4Color)
where
    D: DrawTarget<Color = Eink4Color>,
{
    Text::with_baseline(
        value,
        Point::new(x, y),
        MonoTextStyle::new(&FONT_6X12, color),
        Baseline::Top,
    )
    .draw(display)
    .ok();
}

fn line<D>(display: &mut D, x0: i32, y0: i32, x1: i32, y1: i32, color: Eink4Color)
where
    D: DrawTarget<Color = Eink4Color>,
{
    Line::new(Point::new(x0, y0), Point::new(x1, y1))
        .into_styled(PrimitiveStyle::with_stroke(color, 1))
        .draw(display)
        .ok();
}

fn separator<D>(display: &mut D, y: i32)
where
    D: DrawTarget<Color = Eink4Color>,
{
    line(display, 4, y, 195, y, Eink4Color::Black);
}

fn battery_icon<D>(display: &mut D, x: i32, y: i32, width: i32, level: u8, color: Eink4Color, charging: bool)
where
    D: DrawTarget<Color = Eink4Color>,
{
    Rectangle::new(Point::new(x, y), Size::new(width as u32, 18))
        .into_styled(PrimitiveStyle::with_stroke(Eink4Color::Black, 1))
        .draw(display)
        .ok();
    Rectangle::new(Point::new(x + width + 1, y + 6), Size::new(2, 6))
        .into_styled(PrimitiveStyle::with_fill(Eink4Color::Black))
        .draw(display)
        .ok();
    let filled = ((level as i32 * (width - 4)) + 99) / 100;
    if filled > 0 {
        Rectangle::new(Point::new(x + 2, y + 3), Size::new(filled as u32, 12))
            .into_styled(PrimitiveStyle::with_fill(color))
            .draw(display)
            .ok();
    }
    if charging {
        bolt_icon(display, x + width + 7, y + 2, Eink4Color::Yellow);
    }
}

fn bolt_icon<D>(display: &mut D, x: i32, y: i32, color: Eink4Color)
where
    D: DrawTarget<Color = Eink4Color>,
{
    line(display, x + 4, y, x + 1, y + 6, color);
    line(display, x + 1, y + 6, x + 4, y + 6, color);
    line(display, x + 4, y + 6, x + 2, y + 11, color);
    line(display, x + 2, y + 11, x + 7, y + 4, color);
    line(display, x + 7, y + 4, x + 4, y + 4, color);
    line(display, x + 4, y + 4, x + 6, y, color);
}

#[cfg(feature = "_ble")]
fn bluetooth_icon<D>(display: &mut D, x: i32, y: i32, color: Eink4Color)
where
    D: DrawTarget<Color = Eink4Color>,
{
    line(display, x + 4, y + 1, x + 4, y + 11, color);
    line(display, x + 4, y + 1, x, y + 5, color);
    line(display, x, y + 5, x + 4, y + 6, color);
    line(display, x + 4, y + 6, x, y + 7, color);
    line(display, x, y + 7, x + 4, y + 11, color);
    line(display, x + 4, y + 6, x + 8, y + 3, color);
    line(display, x + 4, y + 6, x + 8, y + 9, color);
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use embassy_futures::block_on;
    use embedded_graphics::geometry::OriginDimensions;
    use embedded_graphics::mono_font::MonoFont;

    use super::*;
    use crate::display::drivers::jd79660::{HEIGHT, WIDTH};

    struct TestDisplay {
        pixels: [Eink4Color; WIDTH * HEIGHT],
        clears: usize,
    }

    impl Default for TestDisplay {
        fn default() -> Self {
            Self {
                pixels: [Eink4Color::White; WIDTH * HEIGHT],
                clears: 0,
            }
        }
    }

    impl TestDisplay {
        fn region(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<Eink4Color> {
            let mut region = Vec::new();
            for y in y0..y1 {
                for x in x0..x1 {
                    region.push(self.pixels[y as usize * WIDTH + x as usize]);
                }
            }
            region
        }

        fn any_ink(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
            self.region(x0, y0, x1, y1)
                .iter()
                .any(|color| *color != Eink4Color::White)
        }

        fn any_color(&self, color: Eink4Color, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
            self.region(x0, y0, x1, y1).contains(&color)
        }
    }

    impl DrawTarget for TestDisplay {
        type Color = Eink4Color;
        type Error = core::convert::Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(point, color) in pixels {
                if point.x >= 0 && point.x < WIDTH as i32 && point.y >= 0 && point.y < HEIGHT as i32 {
                    self.pixels[point.y as usize * WIDTH + point.x as usize] = color;
                }
            }
            Ok(())
        }

        fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
            self.clears += 1;
            self.pixels.fill(color);
            Ok(())
        }
    }

    impl OriginDimensions for TestDisplay {
        fn size(&self) -> Size {
            Size::new(WIDTH as u32, HEIGHT as u32)
        }
    }

    fn assert_text_on(
        actual: &TestDisplay,
        text: &str,
        point: Point,
        font: &MonoFont<'_>,
        color: Eink4Color,
        background: Eink4Color,
    ) {
        let mut expected = TestDisplay::default();
        expected.pixels.fill(background);
        Text::with_baseline(text, point, MonoTextStyle::new(font, color), Baseline::Top)
            .draw(&mut expected)
            .unwrap();

        let width = text.len() as i32 * font.character_size.width as i32;
        let height = font.character_size.height as i32;
        assert_eq!(
            actual.region(point.x, point.y, point.x + width, point.y + height),
            expected.region(point.x, point.y, point.x + width, point.y + height),
            "text {text:?} at {point:?} on {background:?}"
        );
    }

    fn assert_text(actual: &TestDisplay, text: &str, point: Point, font: &MonoFont<'_>, color: Eink4Color) {
        assert_text_on(actual, text, point, font, color, Eink4Color::White);
    }

    fn assert_small_text(actual: &TestDisplay, text: &str, point: Point, color: Eink4Color) {
        assert_text(actual, text, point, &FONT_5X8, color);
    }

    fn assert_large_text(actual: &TestDisplay, text: &str, point: Point, color: Eink4Color) {
        assert_text(actual, text, point, &FONT_6X12, color);
    }

    fn available(level: u8, charging: bool) -> BatteryStatusEvent {
        BatteryStatusEvent(BatteryStatus::Available {
            charge_state: if charging {
                ChargeState::Charging
            } else {
                ChargeState::Discharging
            },
            level: Some(level),
        })
    }

    #[test]
    fn sleeping_render_shows_only_sleeping_status() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let ctx = RenderContext {
            sleeping: true,
            ..Default::default()
        };

        block_on(renderer.render(&ctx, &mut display));

        assert_eq!(display.clears, 1);
        assert_large_text(&display, "SLEEPING", Point::new(4, 44), Eink4Color::Black);
        assert!(!display.any_ink(4, 8, 100, 20));
        assert!(!display.any_ink(4, 120, 100, 150));
        assert!(display.any_ink(4, 30, 196, 31));
    }

    #[test]
    fn status_render_shows_locks_and_battery_without_layer_or_wpm() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let ctx = RenderContext {
            layer: 2,
            wpm: 7,
            battery: available(42, false),
            caps_lock: true,
            modifiers: rmk_types::modifier::ModifierCombination::new().with_left_shift(true),
            ..Default::default()
        };

        block_on(renderer.render(&ctx, &mut display));

        assert_text_on(
            &display,
            "CAPS",
            Point::new(20, 44),
            &FONT_5X8,
            Eink4Color::Black,
            Eink4Color::Yellow,
        );
        assert!(display.any_color(Eink4Color::Yellow, 4, 40, 56, 56));
        assert_small_text(&display, "NUM", Point::new(80, 44), Eink4Color::Black);
        assert!(!display.any_color(Eink4Color::Yellow, 64, 40, 116, 56));

        #[cfg(not(feature = "split"))]
        {
            assert_small_text(&display, "BATTERY", Point::new(4, 68), Eink4Color::Black);
            assert_large_text(&display, "42%", Point::new(4, 80), Eink4Color::Yellow);
        }
        #[cfg(feature = "split")]
        {
            assert_small_text(&display, "L", Point::new(4, 68), Eink4Color::Black);
            assert_large_text(&display, "42%", Point::new(4, 80), Eink4Color::Yellow);
        }

        #[cfg(not(feature = "split"))]
        assert!(!display.any_ink(4, 152, 196, 190));
        #[cfg(feature = "_ble")]
        {
            assert_large_text(&display, "P1", Point::new(20, 4), Eink4Color::Black);
            assert_small_text(&display, "P1 IDLE", Point::new(4, 20), Eink4Color::Black);
        }
        #[cfg(not(feature = "_ble"))]
        assert_large_text(&display, "WIRED", Point::new(4, 4), Eink4Color::Black);
    }

    #[cfg(not(feature = "split"))]
    #[test]
    fn battery_color_follows_level_thresholds_and_charges() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let mut ctx = RenderContext::default();

        ctx.battery = available(50, false);
        block_on(renderer.render(&ctx, &mut display));
        assert_large_text(&display, "50%", Point::new(4, 80), Eink4Color::Yellow);

        ctx.battery = available(20, false);
        block_on(renderer.render(&ctx, &mut display));
        assert_large_text(&display, "20%", Point::new(4, 80), Eink4Color::Red);

        ctx.battery = available(51, false);
        block_on(renderer.render(&ctx, &mut display));
        assert_large_text(&display, "51%", Point::new(4, 80), Eink4Color::Black);

        ctx.battery = available(20, true);
        block_on(renderer.render(&ctx, &mut display));
        assert_large_text(&display, "20%", Point::new(4, 80), Eink4Color::Red);
        assert_small_text(&display, "CHARGING", Point::new(4, 96), Eink4Color::Yellow);
        assert!(display.any_color(Eink4Color::Yellow, 178, 114, 190, 132));
    }

    #[cfg(feature = "split")]
    #[test]
    fn split_batteries_show_both_halves() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let mut ctx = RenderContext {
            battery: available(80, false),
            ..Default::default()
        };
        ctx.peripherals_connected[0] = true;
        ctx.peripheral_batteries[0] = available(15, true);

        block_on(renderer.render(&ctx, &mut display));

        assert_large_text(&display, "80%", Point::new(4, 80), Eink4Color::Black);
        assert_large_text(&display, "15%", Point::new(102, 80), Eink4Color::Red);
        assert_small_text(&display, "CHARGING", Point::new(102, 96), Eink4Color::Yellow);
        assert_small_text(&display, "SPLIT C:-- P1:OK", Point::new(4, 162), Eink4Color::Black);
    }

    #[cfg(feature = "_ble")]
    #[test]
    fn ble_detail_shows_profile_state_and_bond() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let mut ctx = RenderContext::default();
        ctx.connection.selected = 0;
        ctx.connection.ble[0].state = BleState::Connected;
        ctx.connection.ble[0].bonded = true;
        let has_second = ctx.connection.ble.len() > 1;
        if has_second {
            ctx.connection.ble[1].state = BleState::Advertising;
        }

        block_on(renderer.render(&ctx, &mut display));

        assert_large_text(&display, "P1", Point::new(20, 4), Eink4Color::Black);
        if has_second {
            assert_small_text(&display, "P1 CONN B P2 ADV", Point::new(4, 20), Eink4Color::Black);
        } else {
            assert_small_text(&display, "P1 CONN B", Point::new(4, 20), Eink4Color::Black);
        }
    }

    #[test]
    fn refresh_policy_matches_panel_limits() {
        let renderer = Eink4ColorRenderer;
        assert_eq!(renderer.min_refresh_interval(), Some(Duration::from_secs(30)));
        assert_eq!(renderer.refresh_poll_interval(), Some(Duration::from_secs(600)));
        assert_eq!(renderer.debounce_interval(), Duration::from_secs(3));
    }

    #[test]
    fn sleeping_key_ignores_hidden_state() {
        let renderer = Eink4ColorRenderer;
        let mut ctx = RenderContext {
            sleeping: true,
            ..Default::default()
        };
        let key = renderer.event_key(&ctx).unwrap();
        ctx.caps_lock = true;
        ctx.battery = available(10, true);
        assert_eq!(renderer.event_key(&ctx), Some(key));
        assert_eq!(renderer.periodic_key(&ctx), Some(key));
        ctx.sleeping = false;
        assert_ne!(renderer.event_key(&ctx), Some(key));
    }

    #[test]
    fn content_keys_ignore_battery_level_until_periodic_tick() {
        let mut ctx = RenderContext {
            battery: available(80, false),
            ..Default::default()
        };
        let renderer = Eink4ColorRenderer;
        let event_before = renderer.event_key(&ctx).unwrap();
        let periodic_before = renderer.periodic_key(&ctx).unwrap();

        ctx.battery = available(79, false);
        assert_eq!(renderer.event_key(&ctx), Some(event_before));
        assert_ne!(renderer.periodic_key(&ctx), Some(periodic_before));

        ctx.battery = available(79, true);
        assert_ne!(renderer.event_key(&ctx), Some(event_before));
    }

    #[cfg(feature = "fido2")]
    #[test]
    fn fido_terminal_states_render_and_idle_clears() {
        let mut renderer = Eink4ColorRenderer;
        let mut display = TestDisplay::default();
        let mut ctx = RenderContext::default();
        let y = if cfg!(feature = "split") { 174 } else { 162 };

        for (status, text, color) in [
            (FidoStatus::Success, "FIDO OK", Eink4Color::Black),
            (FidoStatus::Failed, "FIDO FAILED", Eink4Color::Red),
            (FidoStatus::Timeout, "FIDO TIMEOUT", Eink4Color::Red),
            (FidoStatus::Cancelled, "FIDO CANCELLED", Eink4Color::Red),
        ] {
            ctx.fido_status = status;
            block_on(renderer.render(&ctx, &mut display));
            assert_small_text(&display, text, Point::new(4, y), color);
        }

        ctx.fido_status = FidoStatus::Idle;
        block_on(renderer.render(&ctx, &mut display));
        assert!(!display.any_ink(4, y, 196, y + 8));

        ctx.fido_status = FidoStatus::WaitingForPresence;
        block_on(renderer.render(&ctx, &mut display));
        assert!(!display.any_ink(4, y, 196, y + 8));
    }

    #[cfg(feature = "fido2")]
    #[test]
    fn fido_content_key_tracks_only_terminal_states() {
        let renderer = Eink4ColorRenderer;
        let mut ctx = RenderContext::default();
        let idle = renderer.event_key(&ctx).unwrap();

        ctx.fido_status = FidoStatus::WaitingForPresence;
        assert_eq!(renderer.event_key(&ctx), Some(idle));
        ctx.fido_status = FidoStatus::Working;
        assert_eq!(renderer.event_key(&ctx), Some(idle));

        ctx.fido_status = FidoStatus::Success;
        let success = renderer.event_key(&ctx).unwrap();
        assert_ne!(success, idle);
        ctx.fido_status = FidoStatus::Failed;
        assert_ne!(renderer.event_key(&ctx), Some(success));

        ctx.fido_status = FidoStatus::Idle;
        assert_eq!(renderer.event_key(&ctx), Some(idle));
    }

    #[test]
    fn content_key_ignores_layer_wpm_and_modifiers() {
        let mut ctx = RenderContext::default();
        let renderer = Eink4ColorRenderer;
        let key = renderer.event_key(&ctx).unwrap();
        ctx.layer = 3;
        ctx.wpm = 99;
        ctx.modifiers = rmk_types::modifier::ModifierCombination::new().with_left_shift(true);
        ctx.caps_lock = true;
        assert_ne!(renderer.event_key(&ctx).unwrap(), key);
        ctx.caps_lock = false;
        assert_eq!(renderer.event_key(&ctx).unwrap(), key);
    }
}
