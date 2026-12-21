//! Built-in [`DisplayDriver`](super::DisplayDriver) implementations.

#[cfg(feature = "eink_jd79660")]
pub mod jd79660;
#[cfg(feature = "lcd_async")]
pub mod lcd_async;
#[cfg(feature = "oled_async")]
mod oled_async;
#[cfg(feature = "ssd1306")]
mod ssd1306;
