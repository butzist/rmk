//! Display support.
//!
//! Provides [`DisplayProcessor`] — a processor that subscribes to keyboard
//! state events and renders them on any display implementing [`DisplayDriver`].
//!
//! # Customization
//!
//! The processor is generic over a [`DisplayDriver`] and a [`DisplayRenderer`].
//! The built-in [`LogoRenderer`] displays the RMK logo on startup.  For a
//! full-featured keyboard status display, use [`OledRenderer`] instead.  To draw your own content implement [`DisplayRenderer<C>`]
//! for your color type and pass it via [`DisplayProcessor::with_renderer`].
//!
//! # Feature flags
//!
//! - `display` — base traits and processor (requires `embedded-graphics`)
//! - `ssd1306` — SSD1306 OLED driver support (implies `display`)
//! - `eink_jd79660` — JD79660 4-color e-paper support on ESP32-C6 (implies `display`)
//!
//! # Example — SSD1306 with default renderer
//!
//! ```rust,ignore
//! use ssd1306::{I2CDisplayInterface, Ssd1306Async, prelude::*};
//! use rmk::display::DisplayProcessor;
//!
//! let interface = I2CDisplayInterface::new(i2c);
//! let display = Ssd1306Async::new(interface, DisplaySize128x32, DisplayRotation::Rotate0)
//!     .into_buffered_graphics_mode();
//!
//! let mut oled = DisplayProcessor::new(display);
//! run_all!(matrix, oled);
//! ```
//!
//! # Example — custom renderer
//!
//! ```rust,ignore
//! use rmk::display::{DisplayRenderer, DisplayProcessor, RenderContext};
//! use embedded_graphics::{prelude::*, pixelcolor::BinaryColor, text::Text,
//!     mono_font::{ascii::FONT_6X10, MonoTextStyle}};
//!
//! struct BigLayer;
//!
//! impl DisplayRenderer<BinaryColor> for BigLayer {
//!     async fn render<D: DrawTarget<Color = BinaryColor>>(
//!         &mut self, ctx: &RenderContext, display: &mut D,
//!     ) {
//!         let style = MonoTextStyle::new(&FONT_6X10, BinaryColor::On);
//!         let mut buf: heapless::String<8> = heapless::String::new();
//!         core::fmt::write(&mut buf, format_args!("L{}", ctx.layer)).ok();
//!         Text::new(&buf, Point::new(0, 12), style).draw(display).ok();
//!     }
//! }
//!
//! let mut oled = DisplayProcessor::with_renderer(display, BigLayer);
//! run_all!(matrix, oled);
//! ```

pub mod drivers;
mod renderers;

#[cfg(feature = "oled_async")]
pub use display_interface_i2c;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_time::{Duration, Instant, Ticker, Timer};
use embedded_graphics::prelude::*;
#[cfg(feature = "lcd_async")]
pub use lcd_async;
#[cfg(feature = "oled_async")]
pub use oled_async;
#[cfg(feature = "eink_jd79660")]
pub use renderers::eink_4color::Eink4ColorRenderer;
pub use renderers::{LogoRenderer, OledRenderer};
use rmk_macro::processor;
#[cfg(feature = "_ble")]
use rmk_types::connection::ConnectionStatus;
use rmk_types::modifier::ModifierCombination;
#[cfg(feature = "ssd1306")]
pub use ssd1306;

use crate::core_traits::{Processor, Runnable};
#[cfg(feature = "_ble")]
use crate::event::ConnectionStatusChangeEvent;
#[cfg(feature = "split")]
use crate::event::PeripheralBatteryEvent;
use crate::event::{
    BatteryStatusEvent, EventSubscriber, KeyboardEvent, LayerChangeEvent, LedIndicatorEvent, ModifierEvent,
    SleepStateEvent, WpmUpdateEvent,
};
#[cfg(feature = "split")]
use crate::event::{CentralConnectedEvent, PeripheralConnectedEvent};
#[cfg(feature = "dongle")]
use crate::event::{DongleState, DongleStateEvent};
#[cfg(feature = "fido2")]
use crate::event::{FidoStatus, FidoStatusEvent};

/// Snapshot of keyboard state passed to renderers on every redraw.
///
/// Third-party renderers that access these fields must enable the
/// corresponding features in their `Cargo.toml` dependency on `rmk`,
/// and guard access with matching `#[cfg]` attributes.
pub struct RenderContext {
    /// Current active layer index.
    pub layer: u8,
    /// Current words-per-minute estimate.
    pub wpm: u16,
    /// Whether Caps Lock is active.
    pub caps_lock: bool,
    /// Whether Num Lock is active.
    pub num_lock: bool,
    /// Current battery status.
    pub battery: BatteryStatusEvent,
    /// Whether the keyboard is sleeping.
    pub sleeping: bool,
    /// Current connection status: USB, every BLE profile, and the selected profile.
    #[cfg(feature = "_ble")]
    pub connection: ConnectionStatus,
    /// Whether the central is connected (only meaningful on peripherals).
    #[cfg(feature = "split")]
    pub central_connected: bool,
    /// Per-peripheral connection state, indexed by peripheral id.
    #[cfg(feature = "split")]
    pub peripherals_connected: [bool; crate::NUM_SPLIT_PERIPHERALS],
    /// Per-peripheral battery status, indexed by peripheral id.
    #[cfg(feature = "split")]
    pub peripheral_batteries: [BatteryStatusEvent; crate::NUM_SPLIT_PERIPHERALS],
    /// The dongle's link to its keyboard (only meaningful on a dongle).
    #[cfg(feature = "dongle")]
    pub dongle_state: DongleState,
    /// Last visible FIDO2 status; transient in-progress states are ignored.
    #[cfg(feature = "fido2")]
    pub fido_status: FidoStatus,
    /// Currently active modifier keys (Shift, Ctrl, Alt, GUI).
    pub modifiers: ModifierCombination,
    /// Whether a key is currently held down.
    pub key_pressed: bool,
    /// Latched true when a key press event arrives, cleared after each render.
    ///
    /// Use this instead of `key_pressed` for detecting new presses in renderers —
    /// it persists even if the key was released before the next render ran.
    pub key_press_latch: bool,
}

impl Default for RenderContext {
    fn default() -> Self {
        Self {
            layer: 0,
            wpm: 0,
            caps_lock: false,
            num_lock: false,
            battery: BatteryStatusEvent(rmk_types::battery::BatteryStatus::Unavailable),
            sleeping: false,
            #[cfg(feature = "_ble")]
            connection: ConnectionStatus::new(),
            #[cfg(feature = "split")]
            central_connected: false,
            #[cfg(feature = "split")]
            peripherals_connected: [false; crate::NUM_SPLIT_PERIPHERALS],
            #[cfg(feature = "split")]
            peripheral_batteries: [BatteryStatusEvent(rmk_types::battery::BatteryStatus::Unavailable);
                crate::NUM_SPLIT_PERIPHERALS],
            #[cfg(feature = "dongle")]
            dongle_state: DongleState::default(),
            #[cfg(feature = "fido2")]
            fido_status: FidoStatus::Idle,
            modifiers: ModifierCombination::new(),
            key_pressed: false,
            key_press_latch: false,
        }
    }
}

/// Async display driver trait.
///
/// Extends [`DrawTarget`] with the async I/O operations (`init` and `flush`)
/// that are driver-specific and not covered by `embedded-graphics`.
///
/// RMK provides built-in implementations behind feature flags (e.g. `ssd1306`).
pub trait DisplayDriver: DrawTarget {
    /// Initialize the display hardware.
    fn init(&mut self) -> impl core::future::Future<Output = ()>;
    /// Flush the framebuffer to the display.
    fn flush(&mut self) -> impl core::future::Future<Output = ()>;
}

/// Trait for custom display renderers.
///
/// Generic over the pixel color type `C`, so it works with both monochrome
/// OLEDs (`BinaryColor`) and color LCDs (`Rgb565`, etc.).
///
/// # Example
///
/// ```rust,ignore
/// use rmk::display::{DisplayRenderer, RenderContext};
/// use embedded_graphics::{
///     prelude::*, pixelcolor::BinaryColor, text::Text,
///     mono_font::{ascii::FONT_6X10, MonoTextStyle},
/// };
///
/// struct MyRenderer;
///
/// impl DisplayRenderer<BinaryColor> for MyRenderer {
///     async fn render<D: DrawTarget<Color = BinaryColor>>(
///         &mut self,
///         ctx: &RenderContext,
///         display: &mut D,
///     ) {
///         let style = MonoTextStyle::new(&FONT_6X10, BinaryColor::On);
///         let mut buf: heapless::String<16> = heapless::String::new();
///         core::fmt::write(&mut buf, format_args!("L{} W{}", ctx.layer, ctx.wpm)).ok();
///         Text::new(&buf, Point::new(0, 12), style).draw(display).ok();
///     }
/// }
/// ```
pub trait DisplayRenderer<C: PixelColor> {
    /// Draw the current keyboard state on the display.
    ///
    /// The renderer is responsible for clearing the display if needed.
    /// After this method returns, the caller flushes the display buffer.
    async fn render<D: DrawTarget<Color = C>>(&mut self, ctx: &RenderContext, display: &mut D);

    /// Minimum interval between refreshes imposed by the renderer itself.
    ///
    /// Defaults to no additional limit.
    fn min_refresh_interval(&self) -> Option<Duration> {
        None
    }

    /// Default periodic polling interval for slow-changing content.
    ///
    /// `None` keeps periodic polling disabled unless configured explicitly.
    fn refresh_poll_interval(&self) -> Option<Duration> {
        None
    }

    /// Quiet time after the last visible state change before rendering.
    ///
    /// Only used when [`event_key`](Self::event_key) is implemented.
    fn debounce_interval(&self) -> Duration {
        Duration::MIN
    }

    /// Digest of displayed state for event-driven refreshes.
    ///
    /// `None` preserves the default behavior of rendering on every subscribed
    /// event. Returning `Some` lets the display processor skip events that do
    /// not change visible content and debounce the rest.
    fn event_key(&self, _ctx: &RenderContext) -> Option<u64> {
        None
    }

    /// Digest used on periodic polling ticks.
    ///
    /// `None` preserves periodic redraw-on-every-tick behavior.
    fn periodic_key(&self, _ctx: &RenderContext) -> Option<u64> {
        None
    }
}

/// Processor that renders keyboard state on a display.
///
/// Subscribes to [`LayerChangeEvent`], [`WpmUpdateEvent`], [`LedIndicatorEvent`],
/// and [`BatteryStatusEvent`], redrawing the screen whenever any of these change.
///
/// The rendering is delegated to a [`DisplayRenderer`].  Use [`new`](Self::new)
/// for the built-in [`LogoRenderer`], or [`with_renderer`](Self::with_renderer)
/// for a custom one.
///
/// # Generics
///
/// - `D` — display driver, must implement [`DisplayDriver`].
/// - `R` — the renderer, defaults to [`LogoRenderer`].
#[processor(subscribe = [KeyboardEvent, LayerChangeEvent, WpmUpdateEvent, LedIndicatorEvent, ModifierEvent, BatteryStatusEvent, SleepStateEvent])]
#[cfg_attr(feature = "_ble", processor(subscribe = [ConnectionStatusChangeEvent]))]
#[cfg_attr(feature = "split", processor(subscribe = [PeripheralConnectedEvent, CentralConnectedEvent]))]
#[cfg_attr(feature = "split", processor(subscribe = [PeripheralBatteryEvent]))]
#[cfg_attr(feature = "dongle", processor(subscribe = [DongleStateEvent]))]
#[cfg_attr(feature = "fido2", processor(subscribe = [FidoStatusEvent]))]
#[::rmk::macros::runnable_generated]
pub struct DisplayProcessor<D, R = LogoRenderer>
where
    D: DisplayDriver,
    R: DisplayRenderer<D::Color>,
{
    display: Option<D>,
    renderer: R,
    ctx: RenderContext,
    initialized: bool,
    has_rendered: bool,
    last_render: Instant,
    pending_render: bool,
    last_event_key: Option<u64>,
    last_periodic_key: Option<u64>,
    pending_event_key: Option<u64>,
    debounce_deadline: Option<Instant>,
    /// Minimum time between renders (rate-limiter for event-driven renders).
    min_render_interval: Duration,
    /// Poll interval for animations. `None` disables polling (event-driven only).
    render_interval: Option<Duration>,
}

impl<D> DisplayProcessor<D, LogoRenderer>
where
    D: DisplayDriver,
    LogoRenderer: DisplayRenderer<D::Color>,
{
    /// Create a new display processor with the built-in [`LogoRenderer`].
    ///
    /// Polling is disabled by default — the display only redraws on events.
    /// Use [`with_render_interval`](Self::with_render_interval) to enable
    /// periodic redraws for animations.
    pub fn new(display: D) -> Self {
        Self::with_renderer(display, LogoRenderer)
    }
}

impl<D, R> DisplayProcessor<D, R>
where
    D: DisplayDriver,
    R: DisplayRenderer<D::Color>,
{
    /// Create a new display processor with a custom [`DisplayRenderer`].
    ///
    /// Polling follows the renderer's [`refresh_poll_interval`](DisplayRenderer::refresh_poll_interval)
    /// and is disabled otherwise. Call
    /// [`with_render_interval`](Self::with_render_interval) to override it.
    pub fn with_renderer(display: D, renderer: R) -> Self {
        let min_render_interval =
            Duration::from_millis(33).max(renderer.min_refresh_interval().unwrap_or(Duration::MIN));
        let render_interval = renderer.refresh_poll_interval();
        Self {
            display: Some(display),
            renderer,
            ctx: RenderContext::default(),
            initialized: false,
            has_rendered: false,
            last_render: Instant::from_ticks(0),
            pending_render: false,
            last_event_key: None,
            last_periodic_key: None,
            pending_event_key: None,
            debounce_deadline: None,
            min_render_interval,
            render_interval,
        }
    }

    /// Set the poll interval for periodic redraws (animations).
    ///
    /// When set, the display redraws at this interval even without events.
    /// Without this, the display only redraws when keyboard state changes.
    pub fn with_render_interval(mut self, interval: Duration) -> Self {
        self.render_interval = Some(interval);
        self
    }

    /// Set the minimum time between event-driven renders.
    ///
    /// When events arrive faster than this interval, redraws are coalesced
    /// and the latest state is drawn once the interval elapses. A renderer's
    /// own minimum refresh interval is always respected.
    pub fn with_min_render_interval(mut self, interval: Duration) -> Self {
        let policy = self.renderer.min_refresh_interval().unwrap_or(Duration::MIN);
        self.min_render_interval = interval.max(policy);
        self
    }

    /// Periodic poll — drives animations even when no events arrive.
    async fn poll(&mut self) {
        if self.schedule_periodic_poll() {
            self.render().await;
        }
    }

    fn schedule_periodic_poll(&mut self) -> bool {
        if let Some(key) = self.renderer.periodic_key(&self.ctx)
            && self.has_rendered
            && self.last_periodic_key == Some(key)
        {
            return false;
        }
        self.pending_render = true;
        true
    }

    fn next_render_wait(&self) -> Option<Duration> {
        if !self.pending_render {
            return None;
        }
        let mut wait = self
            .min_render_interval
            .checked_sub(self.last_render.elapsed())
            .unwrap_or(Duration::MIN);
        if let Some(deadline) = self.debounce_deadline {
            let debounce_wait = deadline.saturating_duration_since(Instant::now());
            if debounce_wait > wait {
                wait = debounce_wait;
            }
        }
        Some(wait)
    }

    /// Schedule a render after the renderer's debounce interval.
    ///
    /// Renderers without an `event_key` keep the immediate render behavior.
    fn on_context_event(&mut self) {
        let Some(key) = self.renderer.event_key(&self.ctx) else {
            self.pending_render = true;
            self.pending_event_key = None;
            self.debounce_deadline = None;
            return;
        };

        if self.has_rendered && self.last_event_key == Some(key) {
            if self.pending_event_key.take().is_some() {
                // The visible state reverted before the debounce elapsed;
                // periodic-only changes wait for the next poll tick.
                self.pending_render = false;
                self.debounce_deadline = None;
            }
            return;
        }

        if self.pending_event_key == Some(key) {
            return;
        }
        self.pending_event_key = Some(key);
        self.pending_render = true;
        self.debounce_deadline = Some(Instant::now() + self.renderer.debounce_interval());
    }

    /// Draw the current state and return the display to flush.
    ///
    /// The displayed keys are committed before flushing starts so events that
    /// arrive during a slow flush are scheduled relative to what the panel will
    /// actually show.
    async fn start_render(&mut self) -> Option<D> {
        let now = Instant::now();
        if self.has_rendered && now.duration_since(self.last_render) < self.min_render_interval {
            // Keep the newest state dirty so the run loop can flush it later.
            self.pending_render = true;
            return None;
        }
        if let Some(deadline) = self.debounce_deadline
            && now < deadline
        {
            self.pending_render = true;
            return None;
        }

        if self.has_rendered {
            let event_dirty = match self.renderer.event_key(&self.ctx) {
                Some(key) => self.last_event_key != Some(key),
                None => true,
            };
            let periodic_dirty = match self.renderer.periodic_key(&self.ctx) {
                Some(key) => self.last_periodic_key != Some(key),
                None => false,
            };
            if !event_dirty && !periodic_dirty {
                self.pending_render = false;
                self.pending_event_key = None;
                self.debounce_deadline = None;
                return None;
            }
        }

        let display = self.display.as_mut().expect("display is flushing");
        if !self.initialized {
            display.init().await;
            self.initialized = true;
        }

        self.renderer.render(&self.ctx, display).await;
        self.ctx.key_press_latch = false;

        self.has_rendered = true;
        self.last_event_key = self.renderer.event_key(&self.ctx);
        self.last_periodic_key = self.renderer.periodic_key(&self.ctx);
        self.pending_render = false;
        self.pending_event_key = None;
        self.debounce_deadline = None;
        self.display.take()
    }

    fn finish_render(&mut self, display: D) {
        self.display = Some(display);
        self.last_render = Instant::now();
    }

    /// Redraw the display if enough time has passed since the last render.
    async fn render(&mut self) {
        if let Some(mut display) = self.start_render().await {
            display.flush().await;
            self.finish_render(display);
        }
    }

    /// Drive an I/O future while still consuming events.
    ///
    /// A slow flush (such as an e-paper refresh) must not leave this task's
    /// event subscribers unread: a full event channel backpressures every
    /// producer, including input devices and the split peripheral manager.
    async fn drive_io<F, S>(&mut self, io: F, sub: &mut S, ticker: &mut Option<Ticker>)
    where
        F: core::future::Future<Output = ()>,
        S: EventSubscriber<Event = <Self as Processor>::Event>,
    {
        let mut io = core::pin::pin!(io);
        loop {
            let finished = if let Some(ticker) = ticker.as_mut() {
                match select3(io.as_mut(), ticker.next(), sub.next_event()).await {
                    Either3::First(()) => true,
                    Either3::Second(_) => {
                        self.schedule_periodic_poll();
                        false
                    }
                    Either3::Third(event) => {
                        self.process(event).await;
                        false
                    }
                }
            } else {
                match select(io.as_mut(), sub.next_event()).await {
                    Either::First(()) => true,
                    Either::Second(event) => {
                        self.process(event).await;
                        false
                    }
                }
            };
            if finished {
                break;
            }
        }
    }

    async fn render_with_events<S>(&mut self, sub: &mut S, ticker: &mut Option<Ticker>)
    where
        S: EventSubscriber<Event = <Self as Processor>::Event>,
    {
        if let Some(mut display) = self.start_render().await {
            self.drive_io(display.flush(), sub, ticker).await;
            self.finish_render(display);
        }
    }

    async fn poll_with_events<S>(&mut self, sub: &mut S, ticker: &mut Option<Ticker>)
    where
        S: EventSubscriber<Event = <Self as Processor>::Event>,
    {
        if self.schedule_periodic_poll() {
            self.render_with_events(sub, ticker).await;
        }
    }

    async fn on_layer_change_event(&mut self, event: LayerChangeEvent) {
        self.ctx.layer = event.0;
        self.on_context_event();
    }

    async fn on_wpm_update_event(&mut self, event: WpmUpdateEvent) {
        self.ctx.wpm = event.0;
    }

    async fn on_led_indicator_event(&mut self, event: LedIndicatorEvent) {
        self.ctx.caps_lock = event.0.caps_lock();
        self.ctx.num_lock = event.0.num_lock();
        self.on_context_event();
    }

    async fn on_battery_status_event(&mut self, event: BatteryStatusEvent) {
        self.ctx.battery = event;
        self.on_context_event();
    }

    async fn on_keyboard_event(&mut self, event: KeyboardEvent) {
        self.ctx.key_pressed = event.pressed;
        if event.pressed {
            self.ctx.key_press_latch = true;
        }
        self.on_context_event();
    }

    async fn on_modifier_event(&mut self, event: ModifierEvent) {
        self.ctx.modifiers = event.modifier;
        self.on_context_event();
    }

    async fn on_sleep_state_event(&mut self, event: SleepStateEvent) {
        self.ctx.sleeping = event.0;
        self.on_context_event();
    }

    #[cfg(feature = "_ble")]
    async fn on_connection_status_change_event(&mut self, event: ConnectionStatusChangeEvent) {
        self.ctx.connection = event.0;
        self.on_context_event();
    }

    #[cfg(feature = "split")]
    async fn on_peripheral_connected_event(&mut self, event: PeripheralConnectedEvent) {
        if let Some(slot) = self.ctx.peripherals_connected.get_mut(event.id) {
            *slot = event.connected;
        }
        self.on_context_event();
    }

    #[cfg(feature = "split")]
    async fn on_central_connected_event(&mut self, event: CentralConnectedEvent) {
        self.ctx.central_connected = event.connected;
        self.on_context_event();
    }

    #[cfg(feature = "split")]
    async fn on_peripheral_battery_event(&mut self, event: PeripheralBatteryEvent) {
        if let Some(slot) = self.ctx.peripheral_batteries.get_mut(event.id) {
            *slot = event.state;
        }
        self.on_context_event();
    }

    #[cfg(feature = "dongle")]
    async fn on_dongle_state_event(&mut self, event: DongleStateEvent) {
        self.ctx.dongle_state = event.0;
        self.on_context_event();
    }

    #[cfg(feature = "fido2")]
    async fn on_fido_status_event(&mut self, event: FidoStatusEvent) {
        // Slow displays only show terminal outcomes. Keep the last terminal
        // state visible while a new operation is waiting for presence/working.
        if matches!(event.0, FidoStatus::WaitingForPresence | FidoStatus::Working) {
            return;
        }
        self.ctx.fido_status = event.0;
        self.on_context_event();
    }
}

impl<D, R> Runnable for DisplayProcessor<D, R>
where
    D: DisplayDriver,
    R: DisplayRenderer<D::Color>,
{
    async fn run(&mut self) -> ! {
        let mut sub = <Self as Processor>::subscriber();

        // Prime from current state after subscribing, so the first render
        // reflects state that was set before the processor started.
        #[cfg(feature = "_ble")]
        {
            self.ctx.connection = crate::state::current_connection_status();
        }

        self.pending_render = true;
        let mut ticker = self.render_interval.map(Ticker::every);
        self.render_with_events(&mut sub, &mut ticker).await;

        loop {
            if !self.ctx.sleeping {
                if ticker.is_some() {
                    match self.next_render_wait() {
                        // Polling enabled and a redraw is pending: wait for whichever
                        // happens first — the next animation tick, the deferred redraw,
                        // or a new event.
                        Some(wait) => {
                            match select3(ticker.as_mut().unwrap().next(), Timer::after(wait), sub.next_event()).await {
                                Either3::First(_) => self.poll_with_events(&mut sub, &mut ticker).await,
                                Either3::Second(_) => self.render_with_events(&mut sub, &mut ticker).await,
                                Either3::Third(event) => self.process(event).await,
                            }
                        }
                        // Polling enabled and nothing pending: only animation ticks or
                        // new events can wake the loop.
                        None => match select(ticker.as_mut().unwrap().next(), sub.next_event()).await {
                            Either::First(_) => self.poll_with_events(&mut sub, &mut ticker).await,
                            Either::Second(event) => self.process(event).await,
                        },
                    }
                } else {
                    match self.next_render_wait() {
                        // Event-driven mode with a deferred redraw: wait until the
                        // rate-limit window closes, unless a new event arrives first.
                        Some(wait) => match select(Timer::after(wait), sub.next_event()).await {
                            Either::First(_) => self.render_with_events(&mut sub, &mut ticker).await,
                            Either::Second(event) => self.process(event).await,
                        },
                        // Event-driven mode with nothing pending: just block on events.
                        None => {
                            let event = sub.next_event().await;
                            self.process(event).await;
                        }
                    }
                }
            } else {
                // While sleeping, ignore animation ticks. A pending debounced
                // render (for example the sleeping screen itself) still wakes
                // the loop once its quiet period elapses.
                let was_sleeping = self.ctx.sleeping;
                if let Some(wait) = self.next_render_wait() {
                    match select(Timer::after(wait), sub.next_event()).await {
                        Either::First(_) => self.render_with_events(&mut sub, &mut ticker).await,
                        Either::Second(event) => self.process(event).await,
                    }
                } else {
                    let event = sub.next_event().await;
                    self.process(event).await;
                }

                if was_sleeping
                    && !self.ctx.sleeping
                    && let Some(ticker) = ticker.as_mut()
                {
                    // Restart the animation cadence after waking up.
                    ticker.reset();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use core::cell::{Cell, RefCell};
    use core::convert::Infallible;
    use std::rc::Rc;

    use embassy_time::{Duration, MockDriver};
    use embedded_graphics::pixelcolor::BinaryColor;
    use rmk_types::battery::{BatteryStatus, ChargeState};
    use rmk_types::led_indicator::LedIndicator;

    use super::*;
    #[cfg(feature = "fido2")]
    use crate::event::{FidoStatus, FidoStatusEvent};
    use crate::event::{LayerChangeEvent, LedIndicatorEvent, SleepStateEvent};
    use crate::test_support::test_block_on;

    #[derive(Clone, Default)]
    struct FlushCounter {
        inits: Rc<Cell<u32>>,
        flushes: Rc<Cell<u32>>,
    }

    struct TestDisplay {
        counter: FlushCounter,
    }

    impl DrawTarget for TestDisplay {
        type Color = BinaryColor;
        type Error = Infallible;

        fn draw_iter<I>(&mut self, _pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            Ok(())
        }
    }

    impl OriginDimensions for TestDisplay {
        fn size(&self) -> Size {
            Size::new(1, 1)
        }
    }

    impl DisplayDriver for TestDisplay {
        async fn init(&mut self) {
            self.counter.inits.set(self.counter.inits.get() + 1);
        }

        async fn flush(&mut self) {
            self.counter.flushes.set(self.counter.flushes.get() + 1);
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Snapshot {
        caps_lock: bool,
        sleeping: bool,
    }

    struct PolicyRenderer {
        renders: Rc<RefCell<Vec<Snapshot>>>,
        min_refresh: Option<Duration>,
        debounce: Duration,
        poll: Option<Duration>,
    }

    impl PolicyRenderer {
        fn new(renders: Rc<RefCell<Vec<Snapshot>>>) -> Self {
            Self {
                renders,
                min_refresh: None,
                debounce: Duration::from_secs(3),
                poll: None,
            }
        }

        fn status_key(ctx: &RenderContext) -> u64 {
            let mut key = 0;
            key |= u64::from(ctx.sleeping);
            if !ctx.sleeping {
                key |= u64::from(ctx.caps_lock) << 1;
                if let BatteryStatus::Available { charge_state, level } = ctx.battery.0 {
                    key |= 1 << 2;
                    key |= u64::from(charge_state == ChargeState::Charging) << 3;
                    let level = level.unwrap_or(0);
                    key |= u64::from(level <= 20) << 4;
                    key |= u64::from(level <= 50) << 5;
                }
            }
            key
        }

        fn poll_key(ctx: &RenderContext) -> u64 {
            let mut key = Self::status_key(ctx);
            if !ctx.sleeping
                && let BatteryStatus::Available { level, .. } = ctx.battery.0
            {
                key |= u64::from(level.unwrap_or(u8::MAX)) << 8;
            }
            key
        }
    }

    impl DisplayRenderer<BinaryColor> for PolicyRenderer {
        async fn render<D: DrawTarget<Color = BinaryColor>>(&mut self, ctx: &RenderContext, _display: &mut D) {
            self.renders.borrow_mut().push(Snapshot {
                caps_lock: ctx.caps_lock,
                sleeping: ctx.sleeping,
            });
        }

        fn min_refresh_interval(&self) -> Option<Duration> {
            self.min_refresh
        }

        fn refresh_poll_interval(&self) -> Option<Duration> {
            self.poll
        }

        fn debounce_interval(&self) -> Duration {
            self.debounce
        }

        fn event_key(&self, ctx: &RenderContext) -> Option<u64> {
            Some(Self::status_key(ctx))
        }

        fn periodic_key(&self, ctx: &RenderContext) -> Option<u64> {
            Some(Self::poll_key(ctx))
        }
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

    fn test_processor(
        renderer: PolicyRenderer,
    ) -> (
        DisplayProcessor<TestDisplay, PolicyRenderer>,
        FlushCounter,
        Rc<RefCell<Vec<Snapshot>>>,
    ) {
        let counter = FlushCounter::default();
        let renders = Rc::clone(&renderer.renders);
        let display = TestDisplay {
            counter: counter.clone(),
        };
        (DisplayProcessor::with_renderer(display, renderer), counter, renders)
    }

    #[test]
    fn keyed_renderer_debounces_visible_changes_and_skips_invisible_events() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let (mut processor, counter, renders) = test_processor(PolicyRenderer::new(renders));

        test_block_on(async {
            processor.pending_render = true;
            processor.render().await;
            assert_eq!(
                renders.borrow().as_slice(),
                &[Snapshot {
                    caps_lock: false,
                    sleeping: false
                }]
            );
            assert_eq!(counter.flushes.get(), 1);

            processor.on_layer_change_event(LayerChangeEvent::new(2)).await;
            assert!(!processor.pending_render);
            assert_eq!(renders.borrow().len(), 1);

            processor
                .on_led_indicator_event(LedIndicatorEvent::new(LedIndicator::CAPS_LOCK))
                .await;
            assert!(processor.pending_render);
            assert_eq!(renders.borrow().len(), 1);

            MockDriver::get().advance(Duration::from_secs(1));
            processor.render().await;
            assert_eq!(renders.borrow().len(), 1);
            assert!(processor.pending_render);

            MockDriver::get().advance(Duration::from_secs(2));
            processor.render().await;
            assert_eq!(
                renders.borrow().as_slice(),
                &[
                    Snapshot {
                        caps_lock: false,
                        sleeping: false
                    },
                    Snapshot {
                        caps_lock: true,
                        sleeping: false
                    }
                ]
            );
            assert!(!processor.pending_render);
            assert_eq!(counter.flushes.get(), 2);
        });
    }

    #[test]
    fn keyed_renderer_cancels_debounced_render_when_state_reverts() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let (mut processor, counter, renders) = test_processor(PolicyRenderer::new(renders));

        test_block_on(async {
            processor.pending_render = true;
            processor.render().await;

            processor
                .on_led_indicator_event(LedIndicatorEvent::new(LedIndicator::CAPS_LOCK))
                .await;
            assert!(processor.pending_render);
            MockDriver::get().advance(Duration::from_secs(1));

            processor
                .on_led_indicator_event(LedIndicatorEvent::new(LedIndicator::new()))
                .await;
            assert!(!processor.pending_render);
            MockDriver::get().advance(Duration::from_secs(3));
            processor.render().await;

            assert_eq!(renders.borrow().len(), 1);
            assert_eq!(counter.flushes.get(), 1);
        });
    }

    #[test]
    fn periodic_poll_only_renders_changed_content() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let mut renderer = PolicyRenderer::new(renders);
        renderer.poll = Some(Duration::from_secs(600));
        let (mut processor, counter, renders) = test_processor(renderer);
        processor.ctx.battery = available(80, false);

        test_block_on(async {
            processor.pending_render = true;
            processor.render().await;

            processor.on_battery_status_event(available(79, false)).await;
            assert!(!processor.pending_render);

            MockDriver::get().advance(Duration::from_secs(600));
            processor.poll().await;
            assert_eq!(renders.borrow().len(), 2);
            assert_eq!(counter.flushes.get(), 2);
            assert_eq!(
                processor.last_periodic_key,
                Some(PolicyRenderer::poll_key(&processor.ctx))
            );

            processor.poll().await;
            assert_eq!(renders.borrow().len(), 2);

            processor.ctx.battery = available(40, false);
            MockDriver::get().advance(Duration::from_secs(600));
            processor.poll().await;
            assert_eq!(renders.borrow().len(), 3);
        });
    }

    #[test]
    fn sleeping_state_still_flushes_pending_render() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let (mut processor, _counter, renders) = test_processor(PolicyRenderer::new(renders));

        test_block_on(async {
            processor.pending_render = true;
            processor.render().await;

            processor.on_sleep_state_event(SleepStateEvent::new(true)).await;
            assert!(processor.pending_render);
            assert_eq!(processor.next_render_wait(), Some(Duration::from_secs(3)));

            MockDriver::get().advance(Duration::from_secs(3));
            processor.render().await;
            assert_eq!(
                renders.borrow().as_slice(),
                &[
                    Snapshot {
                        caps_lock: false,
                        sleeping: false
                    },
                    Snapshot {
                        caps_lock: false,
                        sleeping: true
                    }
                ]
            );
            assert!(!processor.pending_render);
        });
    }

    #[cfg(feature = "fido2")]
    #[test]
    fn fido_transient_states_do_not_replace_terminal_context() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let (mut processor, _, _) = test_processor(PolicyRenderer::new(renders));

        test_block_on(async {
            processor.pending_render = true;
            processor.render().await;

            processor
                .on_fido_status_event(FidoStatusEvent(FidoStatus::WaitingForPresence))
                .await;
            assert_eq!(processor.ctx.fido_status, FidoStatus::Idle);

            processor
                .on_fido_status_event(FidoStatusEvent(FidoStatus::Success))
                .await;
            assert_eq!(processor.ctx.fido_status, FidoStatus::Success);

            processor
                .on_fido_status_event(FidoStatusEvent(FidoStatus::Working))
                .await;
            assert_eq!(processor.ctx.fido_status, FidoStatus::Success);

            processor.on_fido_status_event(FidoStatusEvent(FidoStatus::Idle)).await;
            assert_eq!(processor.ctx.fido_status, FidoStatus::Idle);
        });
    }

    struct GatedDisplay {
        started: Rc<Cell<bool>>,
        release: Rc<Cell<bool>>,
        finished: Rc<Cell<bool>>,
    }

    impl DrawTarget for GatedDisplay {
        type Color = BinaryColor;
        type Error = Infallible;

        fn draw_iter<I>(&mut self, _pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            Ok(())
        }
    }

    impl OriginDimensions for GatedDisplay {
        fn size(&self) -> Size {
            Size::new(1, 1)
        }
    }

    impl DisplayDriver for GatedDisplay {
        async fn init(&mut self) {}

        async fn flush(&mut self) {
            self.started.set(true);
            while !self.release.get() {
                embassy_futures::yield_now().await;
            }
            self.finished.set(true);
        }
    }

    #[test]
    fn slow_flush_keeps_consuming_events() {
        let started = Rc::new(Cell::new(false));
        let release = Rc::new(Cell::new(false));
        let finished = Rc::new(Cell::new(false));
        let renderer = PolicyRenderer::new(Rc::new(RefCell::new(Vec::new())));
        let mut processor = DisplayProcessor::with_renderer(
            GatedDisplay {
                started: Rc::clone(&started),
                release: Rc::clone(&release),
                finished: Rc::clone(&finished),
            },
            renderer,
        );
        let events = crate::KEYBOARD_EVENT_CHANNEL_SIZE + 2;

        test_block_on(async {
            let driver = async {
                while !started.get() {
                    embassy_futures::yield_now().await;
                }
                for index in 0..events {
                    crate::event::publish_event_async(KeyboardEvent::key(0, (index % 12) as u8, index % 2 == 0)).await;
                }
                assert!(!finished.get(), "flush finished before events were published");
                release.set(true);
                while !finished.get() {
                    embassy_futures::yield_now().await;
                }
            };

            match select(processor.run(), driver).await {
                Either::First(never) => never,
                Either::Second(()) => {}
            }
        });
    }

    #[test]
    fn renderer_min_refresh_interval_cannot_be_lowered_by_config() {
        let renders = Rc::new(RefCell::new(Vec::new()));
        let mut renderer = PolicyRenderer::new(renders);
        renderer.min_refresh = Some(Duration::from_secs(30));
        let (processor, _, _) = test_processor(renderer);

        assert_eq!(processor.min_render_interval, Duration::from_secs(30));
        let processor = processor.with_min_render_interval(Duration::from_secs(1));
        assert_eq!(processor.min_render_interval, Duration::from_secs(30));
        let processor = processor.with_min_render_interval(Duration::from_secs(60));
        assert_eq!(processor.min_render_interval, Duration::from_secs(60));
    }
}
