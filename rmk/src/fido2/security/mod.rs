//! Platform security boundaries for the FIDO2 authenticator.
//!
//! The CTAP2 implementation is generic over key material and platform security
//! checks. Platform backends implement these traits without pulling
//! platform-specific HAL dependencies into the FIDO2 module. The ESP32-C6
//! backend lives in [`crate::esp32c6::security`].

use ctap2::BackendError;

/// Number of bytes in an `enable_jtag <hex>` debug token.
pub const DEBUG_TOKEN_LEN: usize = 32;
/// Prefix of the USB Serial/JTAG command that unlocks JTAG.
pub const ENABLE_JTAG_PREFIX: &[u8] = b"enable_jtag ";

/// Parse the `enable_jtag <64 hex chars>` command used by the authenticated USB
/// debug profile.
pub fn parse_debug_token(line: &[u8]) -> Option<[u8; DEBUG_TOKEN_LEN]> {
    let hex = line.strip_prefix(ENABLE_JTAG_PREFIX)?;
    if hex.len() != DEBUG_TOKEN_LEN * 2 {
        return None;
    }

    let mut token = [0u8; DEBUG_TOKEN_LEN];
    for (index, slot) in token.iter_mut().enumerate() {
        *slot = (hex_nibble(hex[index * 2])? << 4) | hex_nibble(hex[index * 2 + 1])?;
    }
    Some(token)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Key-material source for the CTAP2 authenticator.
///
/// Firmware keeps the root key inside a protected hardware key block and only
/// exposes this domain-separated HMAC interface. `domain` separates independent
/// uses (credential scalar derivation and random generation); `a` and `b` are
/// message parts. The output is written to `out` and must be zeroized by the
/// caller when it contains sensitive derived material.
pub trait KeyDerivation {
    fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError>;
}

impl<K: KeyDerivation + ?Sized> KeyDerivation for &mut K {
    fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        (**self).derive(domain, a, b, out)
    }
}

/// Async counterpart of [`KeyDerivation`] for firmware event loops.
#[allow(async_fn_in_trait)]
pub trait AsyncKeyDerivation {
    async fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError>;
}

impl<K: AsyncKeyDerivation + ?Sized> AsyncKeyDerivation for &mut K {
    async fn derive(&mut self, domain: &[u8], a: &[u8], b: &[u8], out: &mut [u8]) -> Result<(), BackendError> {
        (**self).derive(domain, a, b, out).await
    }
}

/// Read-only Secure Boot state check.
pub trait SecureBoot {
    /// Whether Secure Boot is enabled by eFuse.
    fn enabled(&self) -> bool;
}

/// Error returned when a token-gated JTAG re-enable request cannot proceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JtagError {
    /// JTAG was permanently disabled in eFuse and cannot be re-enabled.
    HardDisabled,
    /// The ROM JTAG enable sequence returned an error.
    HardwareSequenceFailed,
}

/// Token-gated JTAG re-enable and disable operations.
///
/// Implementations keep the token handling and ROM sequence platform-specific;
/// callers only pass an already parsed 32-byte token. A successful re-enable
/// response does not prove JTAG is active; verify with a debugger.
pub trait JtagReenable {
    /// Whether JTAG has been permanently disabled in eFuse.
    fn hard_disabled(&self) -> bool;

    /// Enable JTAG using the ROM HMAC/JTAG sequence and the parsed token.
    fn reenable(&mut self, token: &[u8; DEBUG_TOKEN_LEN]) -> Result<(), JtagError>;

    /// Ask the hardware to soft-disable JTAG again.
    fn disable(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_token_parser_accepts_exactly_32_hex_bytes() {
        let hex = b"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let mut line = b"enable_jtag ".to_vec();
        line.extend_from_slice(hex);

        assert_eq!(
            parse_debug_token(&line),
            Some([
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
            ])
        );

        let mut upper = b"enable_jtag ".to_vec();
        upper.extend_from_slice(b"ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789");
        assert!(parse_debug_token(&upper).is_some());
    }

    #[test]
    fn debug_token_parser_rejects_bad_length_and_format() {
        assert_eq!(parse_debug_token(b"enable_jtag 00"), None);
        assert_eq!(parse_debug_token(b"enable_jtag "), None);
        assert_eq!(parse_debug_token(b"jtag "), None);

        let mut invalid = b"enable_jtag ".to_vec();
        invalid.extend_from_slice(b"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeg");
        assert_eq!(parse_debug_token(&invalid), None);
    }

    #[derive(Default)]
    struct TestSecurity {
        secure_boot: bool,
        hard_disabled: bool,
        jtag_enabled: bool,
    }

    impl SecureBoot for TestSecurity {
        fn enabled(&self) -> bool {
            self.secure_boot
        }
    }

    impl JtagReenable for TestSecurity {
        fn hard_disabled(&self) -> bool {
            self.hard_disabled
        }

        fn reenable(&mut self, _token: &[u8; DEBUG_TOKEN_LEN]) -> Result<(), JtagError> {
            if self.hard_disabled {
                return Err(JtagError::HardDisabled);
            }
            self.jtag_enabled = true;
            Ok(())
        }

        fn disable(&mut self) {
            self.jtag_enabled = false;
        }
    }

    #[test]
    fn security_boundaries_are_mockable() {
        let mut security = TestSecurity {
            secure_boot: true,
            ..Default::default()
        };
        assert!(security.enabled());
        let token =
            parse_debug_token(b"enable_jtag 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(security.reenable(&token), Ok(()));
        assert!(security.jtag_enabled);
        security.disable();
        assert!(!security.jtag_enabled);

        security.hard_disabled = true;
        assert_eq!(security.reenable(&token), Err(JtagError::HardDisabled));
    }
}
