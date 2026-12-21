use core::ops::Range;

use crate::KeyboardTomlConfig;
use crate::resolved::hardware::{BoardConfig, ChipModel, ChipSeries, CommunicationConfig, Storage};

/// Flash erase sector size for the ESP32-C6 internal flash.
pub const FLASH_SECTOR_SIZE: u32 = 4096;

/// Resolved FIDO2/WebAuthn authenticator configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fido2Config {
    pub hmac_key_id: u8,
    pub presence_keys: [[u8; 2]; 2],
    pub allow_silent_auth: bool,
    pub flash: Fido2FlashConfig,
}

/// Resolved FIDO2 credential partition in internal flash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fido2FlashConfig {
    pub start_addr: u32,
    pub num_sectors: u16,
}

impl Fido2FlashConfig {
    pub fn range(&self) -> Range<u32> {
        let len = u32::from(self.num_sectors) * FLASH_SECTOR_SIZE;
        self.start_addr..self.start_addr + len
    }
}

impl KeyboardTomlConfig {
    pub(crate) fn resolve_fido2(
        &self,
        board: &BoardConfig,
        chip: &ChipModel,
        communication: &CommunicationConfig,
        storage: Option<&Storage>,
    ) -> Result<Option<Fido2Config>, String> {
        let (configured, section) = match board {
            BoardConfig::UniBody(_) => (self.fido2.as_ref(), "[fido2]"),
            BoardConfig::Split(split) => {
                if self.fido2.is_some() {
                    return Err(
                        "[fido2] is only supported on unibody keyboards; use [split.central.fido2] for split keyboards"
                            .into(),
                    );
                }
                if split.peripheral.iter().any(|peripheral| peripheral.fido2.is_some()) {
                    return Err("[fido2] is supported only on unibody keyboards or the split central".into());
                }
                (split.central.fido2.as_ref(), "[split.central.fido2]")
            }
        };

        let Some(raw) = configured else {
            return Ok(None);
        };
        if !raw.enabled {
            return Ok(None);
        }

        if chip.series != ChipSeries::Esp32 || !chip.chip.eq_ignore_ascii_case("esp32c6") {
            return Err(format!("{section} requires chip = \"esp32c6\""));
        }
        if !communication.ble_enabled() {
            return Err(format!("{section} requires BLE ([ble] enabled = true)"));
        }
        if self.host.rynk_enabled {
            return Err(format!("{section} is not compatible with host.rynk_enabled"));
        }

        let hmac_key_id = raw.hmac_key_id.unwrap_or(0);
        if hmac_key_id > 5 {
            return Err(format!("{section}.hmac_key_id must be between 0 and 5"));
        }

        let layout = self
            .layout
            .as_ref()
            .ok_or_else(|| "keyboard.toml: [layout] is required when FIDO2 is enabled".to_string())?;
        let presence_keys = raw
            .presence_keys
            .as_deref()
            .ok_or_else(|| format!("{section}.presence_keys must list exactly two distinct (row, col) positions"))?;
        if presence_keys.len() != 2 || presence_keys[0] == presence_keys[1] {
            return Err(format!(
                "{section}.presence_keys must list exactly two distinct (row, col) positions"
            ));
        }
        for &[row, col] in presence_keys {
            if row >= layout.rows || col >= layout.cols {
                return Err(format!(
                    "{section}.presence_keys position ({row}, {col}) is outside the {}x{} matrix",
                    layout.rows, layout.cols
                ));
            }
        }

        let flash = raw
            .flash
            .as_ref()
            .ok_or_else(|| format!("{section}.flash is required when FIDO2 is enabled"))?;
        if flash.start_addr % FLASH_SECTOR_SIZE != 0 {
            return Err(format!(
                "{section}.flash.start_addr must be aligned to a {FLASH_SECTOR_SIZE}-byte sector"
            ));
        }
        if flash.num_sectors == 0 {
            return Err(format!("{section}.flash.num_sectors must be greater than zero"));
        }
        let flash_len = u32::from(flash.num_sectors)
            .checked_mul(FLASH_SECTOR_SIZE)
            .ok_or_else(|| format!("{section}.flash partition is too large"))?;
        let flash_end = flash
            .start_addr
            .checked_add(flash_len)
            .ok_or_else(|| format!("{section}.flash partition exceeds the 32-bit address space"))?;

        let storage = storage.ok_or_else(|| format!("{section} requires [storage] to be enabled"))?;
        if storage.start_addr == 0 {
            return Err(format!(
                "{section} requires an explicit [storage].start_addr so the FIDO2 flash range can be checked for overlap"
            ));
        }
        let storage_start = storage.start_addr as u64;
        let storage_end = storage_start + u64::from(storage.num_sectors) * u64::from(FLASH_SECTOR_SIZE);
        if u64::from(flash.start_addr) < storage_end && storage_start < u64::from(flash_end) {
            return Err(format!(
                "{section}.flash (0x{:x}..0x{:x}) overlaps [storage] (0x{:x}..0x{:x})",
                flash.start_addr, flash_end, storage_start, storage_end
            ));
        }

        Ok(Some(Fido2Config {
            hmac_key_id,
            presence_keys: [presence_keys[0], presence_keys[1]],
            allow_silent_auth: raw.allow_silent_auth,
            flash: Fido2FlashConfig {
                start_addr: flash.start_addr,
                num_sectors: flash.num_sectors,
            },
        }))
    }

    pub(crate) fn fido2_presence_keys(&self) -> Option<[[u8; 2]; 2]> {
        let configured = match self.split.as_ref() {
            Some(split) => split.central.fido2.as_ref(),
            None => self.fido2.as_ref(),
        }?;
        if !configured.enabled {
            return None;
        }
        let keys = configured.presence_keys.as_deref()?;
        (keys.len() == 2 && keys[0] != keys[1]).then_some([keys[0], keys[1]])
    }
}
