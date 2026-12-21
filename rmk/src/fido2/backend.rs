//! Key backend for the CTAP2 authenticator.
//!
//! The firmware key source is the ESP32-C6 eFuse HMAC peripheral. Keeping the
//! HMAC calls behind [`KeyDerivation`] lets host tests exercise the same
//! credential workflow with deterministic key material.

use alloc::string::String;
use alloc::vec::Vec;

use ctap2::{AsyncBackend, Backend, BackendError, NewKey, UvPolicy};
use embedded_storage_async::nor_flash::MultiwriteNorFlash as AsyncMultiwriteNorFlash;
use p256::PublicKey;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use zeroize::Zeroize;

use super::security::{AsyncKeyDerivation, KeyDerivation};
use super::store::{AsyncFidoStore, FidoStore};

const KEY_DERIVATION_DOMAIN: &[u8] = b"rmk-fido2/p256/v1";
const RANDOM_DOMAIN: &[u8] = b"rmk-fido2/random/v1";
const DERIVED_KEY_LEN: usize = 32;

/// CTAP2 backend using derived P-256 scalars and software ECDSA signing.
pub(crate) struct FidoBackend<'flash, F, K>
where
    F: AsyncMultiwriteNorFlash + 'flash,
    K: KeyDerivation,
{
    derivation: K,
    store: FidoStore<'flash, F>,
}

impl<'flash, F, K> FidoBackend<'flash, F, K>
where
    F: AsyncMultiwriteNorFlash + 'flash,
    K: KeyDerivation,
{
    pub(crate) fn new(derivation: K, store: FidoStore<'flash, F>) -> Self {
        Self { derivation, store }
    }

    /// Fill `out` from the persistent HMAC counter, reserving one block per chunk.
    fn fill_random(&mut self, out: &mut [u8]) -> Result<(), BackendError> {
        let blocks = out.len().div_ceil(DERIVED_KEY_LEN).max(1);
        let counter = self
            .store
            .reserve_random_counters(blocks)
            .map_err(|_| BackendError::Failed(String::from("failed to reserve random counter")))?;
        let mut result = Ok(());
        for (chunk_idx, chunk) in out.chunks_mut(DERIVED_KEY_LEN).enumerate() {
            let counter_bytes = (counter.wrapping_add(chunk_idx as u64)).to_be_bytes();
            let mut block = [0u8; DERIVED_KEY_LEN];
            match self.derivation.derive(RANDOM_DOMAIN, &counter_bytes, &[], &mut block) {
                Ok(()) => {
                    chunk.copy_from_slice(&block[..chunk.len()]);
                    block.zeroize();
                }
                Err(e) => {
                    block.zeroize();
                    result = Err(e);
                    break;
                }
            }
        }
        if result.is_err() {
            out.zeroize();
        }
        result
    }

    /// Recreate a private scalar from an opaque key handle.
    fn signing_key(&mut self, handle: &[u8]) -> Result<SigningKey, BackendError> {
        for counter in 0u8..=u8::MAX {
            let mut seed = [0u8; DERIVED_KEY_LEN];
            self.derivation
                .derive(KEY_DERIVATION_DOMAIN, handle, &[counter], &mut seed)?;
            let key = SigningKey::from_slice(&seed).ok();
            seed.zeroize();
            if let Some(key) = key {
                return Ok(key);
            }
        }
        Err(BackendError::Failed(String::from(
            "key derivation did not yield a valid P-256 scalar",
        )))
    }
}

impl<F, K> Backend for FidoBackend<'_, F, K>
where
    F: AsyncMultiwriteNorFlash,
    K: KeyDerivation,
{
    fn random(&mut self, out: &mut [u8]) {
        if self.fill_random(out).is_err() {
            // `Backend::random` cannot return an error. Never continue with
            // deterministic key material after a counter or HMAC failure.
            out.zeroize();
            panic!("FIDO2 random generation failed");
        }
    }

    fn create_key(&mut self, _rp_id: &str, _user_id: &[u8], _uv: UvPolicy) -> Result<NewKey, BackendError> {
        let mut handle = [0u8; ctap2::CREDENTIAL_ID_LEN];
        self.fill_random(&mut handle)?;
        let signing_key = self.signing_key(&handle)?;
        let public_key = PublicKey::from_sec1_bytes(signing_key.verifying_key().to_encoded_point(false).as_bytes())
            .map_err(|_| BackendError::Failed(String::from("invalid derived public key")))?;
        Ok(NewKey {
            handle: ctap2::Bytes::copy_from_slice(&handle),
            public_key,
        })
    }

    /// ECDSA P-256 SHA-256 over `message`, DER encoded as CTAP2 expects.
    fn sign(&mut self, handle: &[u8], message: &[u8]) -> Result<Vec<u8>, BackendError> {
        let signing_key = self.signing_key(handle)?;
        let signature: DerSignature = signing_key.sign(message);
        Ok(signature.to_bytes().to_vec())
    }

    /// Private keys are derived, so removing the credential is sufficient.
    fn delete_key(&mut self, _handle: &[u8]) -> Result<(), BackendError> {
        Ok(())
    }
}

/// Async CTAP2 backend for firmware. Flash and HMAC waits can yield here.
pub(crate) struct AsyncFidoBackend<'flash, F, K>
where
    F: AsyncMultiwriteNorFlash + 'flash,
    K: AsyncKeyDerivation,
{
    derivation: K,
    store: AsyncFidoStore<'flash, F>,
}

impl<'flash, F, K> AsyncFidoBackend<'flash, F, K>
where
    F: AsyncMultiwriteNorFlash + 'flash,
    K: AsyncKeyDerivation,
{
    pub(crate) fn new(derivation: K, store: AsyncFidoStore<'flash, F>) -> Self {
        Self { derivation, store }
    }

    /// Async counterpart of [`FidoBackend::fill_random`].
    async fn fill_random(&mut self, out: &mut [u8]) -> Result<(), BackendError> {
        let blocks = out.len().div_ceil(DERIVED_KEY_LEN).max(1);
        let counter = self
            .store
            .reserve_random_counters(blocks)
            .await
            .map_err(|_| BackendError::Failed(String::from("failed to reserve random counter")))?;
        let mut result = Ok(());
        for (chunk_idx, chunk) in out.chunks_mut(DERIVED_KEY_LEN).enumerate() {
            let counter_bytes = (counter.wrapping_add(chunk_idx as u64)).to_be_bytes();
            let mut block = [0u8; DERIVED_KEY_LEN];
            match self
                .derivation
                .derive(RANDOM_DOMAIN, &counter_bytes, &[], &mut block)
                .await
            {
                Ok(()) => {
                    chunk.copy_from_slice(&block[..chunk.len()]);
                    block.zeroize();
                }
                Err(e) => {
                    block.zeroize();
                    result = Err(e);
                    break;
                }
            }
        }
        if result.is_err() {
            out.zeroize();
        }
        result
    }

    async fn signing_key(&mut self, handle: &[u8]) -> Result<SigningKey, BackendError> {
        for counter in 0u8..=u8::MAX {
            let mut seed = [0u8; DERIVED_KEY_LEN];
            self.derivation
                .derive(KEY_DERIVATION_DOMAIN, handle, &[counter], &mut seed)
                .await?;
            let key = SigningKey::from_slice(&seed).ok();
            seed.zeroize();
            if let Some(key) = key {
                return Ok(key);
            }
        }
        Err(BackendError::Failed(String::from(
            "key derivation did not yield a valid P-256 scalar",
        )))
    }
}

impl<F, K> AsyncBackend for AsyncFidoBackend<'_, F, K>
where
    F: AsyncMultiwriteNorFlash,
    K: AsyncKeyDerivation,
{
    async fn random(&mut self, out: &mut [u8]) {
        if self.fill_random(out).await.is_err() {
            out.zeroize();
            panic!("FIDO2 random generation failed");
        }
    }

    async fn create_key(&mut self, _rp_id: &str, _user_id: &[u8], _uv: UvPolicy) -> Result<NewKey, BackendError> {
        let mut handle = [0u8; ctap2::CREDENTIAL_ID_LEN];
        self.fill_random(&mut handle).await?;
        let signing_key = self.signing_key(&handle).await?;
        let public_key = PublicKey::from_sec1_bytes(signing_key.verifying_key().to_encoded_point(false).as_bytes())
            .map_err(|_| BackendError::Failed(String::from("invalid derived public key")))?;
        Ok(NewKey {
            handle: ctap2::Bytes::copy_from_slice(&handle),
            public_key,
        })
    }

    async fn sign(&mut self, handle: &[u8], message: &[u8]) -> Result<Vec<u8>, BackendError> {
        let signing_key = self.signing_key(handle).await?;
        let signature: DerSignature = signing_key.sign(message);
        Ok(signature.to_bytes().to_vec())
    }

    async fn delete_key(&mut self, _handle: &[u8]) -> Result<(), BackendError> {
        Ok(())
    }
}

#[cfg(feature = "esp32c6_ble")]
use super::security::esp32c6::C6KeyDerivation;

#[cfg(feature = "esp32c6_ble")]
pub(crate) type C6Backend<'hmac, 'hw, 'flash, F> = FidoBackend<'flash, F, C6KeyDerivation<'hmac, 'hw>>;

#[cfg(feature = "esp32c6_ble")]
pub(crate) type AsyncC6Backend<'hmac, 'hw, 'flash, F> = AsyncFidoBackend<'flash, F, C6KeyDerivation<'hmac, 'hw>>;
