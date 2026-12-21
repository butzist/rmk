//! ESP32-C6 platform integration.
//!
//! Hardware security operations used by the FIDO2 implementation live here, so
//! the generic FIDO2 module in [`crate::fido2`] has no `esp-hal` dependency.

pub mod security;
