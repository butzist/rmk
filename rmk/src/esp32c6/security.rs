//! ESP32-C6 security backend.
//!
//! The chip keeps the FIDO2 root HMAC key in a read-protected eFuse key block.
//! This module exposes key derivation, Secure Boot state, and token-gated JTAG
//! control behind the platform-neutral traits in
//! [`crate::fido2::security`].

use alloc::string::String;

use ctap2::BackendError;
use embassy_time::Timer;
use esp_hal::efuse::{self, DIS_PAD_JTAG, DIS_USB_JTAG, SECURE_BOOT_EN};
use esp_hal::hmac::{Hmac, HmacPurpose, KeyId};

use crate::fido2::security::{AsyncKeyDerivation, JtagError, JtagReenable, KeyDerivation, SecureBoot};

const HMAC_POLL_LIMIT: usize = 1024;

// ROM helper block number for Key0; `ets_jtag_enable_temporarily` expects the
// absolute eFuse key block number, so Key3 is block 4 + 3 = 7.
const ROM_BLOCK_KEY0: u32 = 4;
const JTAG_KEY_BLOCK: u32 = ROM_BLOCK_KEY0 + KeyId::Key3 as u32;

// ESP32-C6 HMAC set-invalidate-JTAG register.
const HMAC_SET_INVALIDATE_JTAG: *mut u32 = 0x6008_d060 as *mut u32;

// Provided by esp-rom-sys' ESP32-C6 linker script.
unsafe extern "C" {
    fn ets_jtag_enable_temporarily(token: *const u8, key_block: u32) -> i32;
    fn ets_hmac_enable();
    fn ets_hmac_disable();
}

/// ESP32-C6 eFuse HMAC key source for the FIDO2 backend.
pub struct C6KeyDerivation<'hw> {
    hmac: Hmac<'hw>,
    key_id: KeyId,
}

impl<'hw> C6KeyDerivation<'hw> {
    pub fn new(hmac: Hmac<'hw>, key_id: KeyId) -> Self {
        Self { hmac, key_id }
    }

    /// Create a key source from the ESP32-C6 HMAC and SHA peripherals and
    /// configured `hmac_key_id` (`0` through `5`).
    pub fn from_peripheral(
        peripheral: esp_hal::peripherals::HMAC<'hw>,
        sha: esp_hal::peripherals::SHA<'hw>,
        key_id: u8,
    ) -> Self {
        let key_id = match key_id {
            0 => KeyId::Key0,
            1 => KeyId::Key1,
            2 => KeyId::Key2,
            3 => KeyId::Key3,
            4 => KeyId::Key4,
            5 => KeyId::Key5,
            _ => panic!("ESP32-C6 HMAC key id must be between 0 and 5"),
        };
        Self::new(Hmac::new(peripheral, sha), key_id)
    }

    /// HMAC-SHA256 with the eFuse key, split into up to three message parts.
    fn hmac3(&mut self, a: &[u8], b: &[u8], c: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        self.hmac.init();
        if self.hmac.configure(HmacPurpose::ToUser, self.key_id).is_err() {
            return Err(BackendError::Failed(String::from(
                "HMAC eFuse key is missing or has the wrong purpose",
            )));
        }
        for part in [a, b, c] {
            if part.is_empty() {
                continue;
            }
            let mut remaining = part;
            for _ in 0..HMAC_POLL_LIMIT {
                match self.hmac.update(remaining) {
                    Ok(rest) => {
                        remaining = rest;
                        if remaining.is_empty() {
                            break;
                        }
                    }
                    Err(_) => core::hint::spin_loop(),
                }
            }
            if !remaining.is_empty() {
                return Err(BackendError::Failed(String::from("HMAC busy timeout")));
            }
        }
        for _ in 0..HMAC_POLL_LIMIT {
            if self.hmac.finalize(out).is_ok() {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(BackendError::Failed(String::from("HMAC busy timeout")))
    }

    async fn hmac3_async(&mut self, a: &[u8], b: &[u8], c: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        self.hmac.init();
        if self.hmac.configure(HmacPurpose::ToUser, self.key_id).is_err() {
            return Err(BackendError::Failed(String::from(
                "HMAC eFuse key is missing or has the wrong purpose",
            )));
        }
        for part in [a, b, c] {
            if part.is_empty() {
                continue;
            }
            let mut remaining = part;
            for _ in 0..HMAC_POLL_LIMIT {
                match self.hmac.update(remaining) {
                    Ok(rest) => {
                        remaining = rest;
                        if remaining.is_empty() {
                            break;
                        }
                    }
                    Err(_) => {}
                }
                Timer::after_micros(10).await;
            }
            if !remaining.is_empty() {
                return Err(BackendError::Failed(String::from("HMAC busy timeout")));
            }
        }
        for _ in 0..HMAC_POLL_LIMIT {
            if self.hmac.finalize(out).is_ok() {
                return Ok(());
            }
            Timer::after_micros(10).await;
        }
        Err(BackendError::Failed(String::from("HMAC busy timeout")))
    }
}

impl KeyDerivation for C6KeyDerivation<'_> {
    fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        self.hmac3(domain, a, b, out)
    }
}

impl AsyncKeyDerivation for C6KeyDerivation<'_> {
    async fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        self.hmac3_async(domain, a, b, out).await
    }
}

/// ESP32-C6 security queries and JTAG controls.
#[derive(Clone, Copy, Debug, Default)]
pub struct Esp32c6Security;

impl Esp32c6Security {
    pub const fn new() -> Self {
        Self
    }
}

impl SecureBoot for Esp32c6Security {
    fn enabled(&self) -> bool {
        efuse::read_bit(SECURE_BOOT_EN)
    }
}

impl JtagReenable for Esp32c6Security {
    fn hard_disabled(&self) -> bool {
        efuse::read_bit(DIS_PAD_JTAG) || efuse::read_bit(DIS_USB_JTAG)
    }

    fn reenable(&mut self, token: &[u8; crate::fido2::security::DEBUG_TOKEN_LEN]) -> Result<(), JtagError> {
        if self.hard_disabled() {
            return Err(JtagError::HardDisabled);
        }
        let status = unsafe { ets_jtag_enable_temporarily(token.as_ptr(), JTAG_KEY_BLOCK) };
        unsafe { ets_hmac_disable() };
        if status == 0 {
            Ok(())
        } else {
            Err(JtagError::HardwareSequenceFailed)
        }
    }

    fn disable(&mut self) {
        unsafe {
            ets_hmac_enable();
            core::ptr::write_volatile(HMAC_SET_INVALIDATE_JTAG, 1);
            ets_hmac_disable();
        }
    }
}
