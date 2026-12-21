# ESP32-C6 security and provisioning

FIDO2 is currently implemented only for ESP32-C6. Security provisioning is
host-side: firmware never burns eFuses or exports the root key. The generic
security boundaries in `rmk::fido2::security` are traits so another platform
can implement them later; the ESP32-C6 implementation lives in
`rmk::esp32c6::security` and is the only place the FIDO2 stack touches `esp-hal`.

The host needs `espefuse`, `espsecure`, and `esptool` from Espressif tooling;
these are not bundled by the repository dev shell (which provides `espflash`
and `just`). All eFuse operations are irreversible. Review the `espefuse`
summary and confirmation prompt before typing `BURN`, and keep generated keys
out of git.

## Key blocks

| Block | Purpose | Material | Notes |
| --- | --- | --- | --- |
| `BLOCK_KEY0` | `HMAC_UP` | 32-byte random HMAC key | FIDO2 root key; selected by `hmac_key_id` (`0` → `KeyId::Key0`), read- and write-protected |
| `BLOCK_KEY1` | `SECURE_BOOT_DIGEST0` | RSA-3072 public-key digest | Secure Boot V2 signing key digest; readable and write-protected |
| `BLOCK_KEY2` | `XTS_AES_128_KEY` | Per-device flash key | Optional flash encryption key; read- and write-protected |
| `BLOCK_KEY3` | `HMAC_DOWN_JTAG` | 32-byte random JTAG token key | Authenticated debug/update profile only; separate from the FIDO2 key |

Do not reuse the FIDO2 HMAC key as a firmware signing key or as the JTAG key.
Do not pass `--no-read-protect`, `--no-write-protect`, or `--force-write-always`.

## FIDO2 root key

Generate a unique 256-bit key for each board:

```sh
umask 077
openssl rand -out fido_hmac.key 32
chmod 600 fido_hmac.key
```

Check that the selected block is unused and unprotected:

```sh
espefuse --port "$PORT" --chip esp32c6 summary --file efuse-before.json
espefuse --port "$PORT" --chip esp32c6 summary KEY_PURPOSE_0 BLOCK_KEY0
```

Burn and verify (for `hmac_key_id = 0`):

```sh
espefuse --port "$PORT" --chip esp32c6 burn-key BLOCK_KEY0 fido_hmac.key HMAC_UP
espefuse --port "$PORT" --chip esp32c6 summary KEY_PURPOSE_0 BLOCK_KEY0
```

The summary must show `KEY_PURPOSE_0 = HMAC_UP` and `BLOCK_KEY0` read-protected
(`??` or masked bytes). If `RD_DIS` is already write-protected the tool cannot
read-protect this key; stop and use a fresh board. Archive `fido_hmac.key`
offline if existing credentials must survive future reflashing; a replacement
key cannot restore credentials created with the old key.

## Secure Boot V2 and flash encryption

Generate a separate RSA-3072 signing key and burn its digest into `BLOCK_KEY1`:

```sh
espsecure generate-signing-key --version 2 --scheme rsa3072 secure_boot_v2.pem
espefuse --port "$PORT" --chip esp32c6 burn-key-digest BLOCK_KEY1 secure_boot_v2.pem SECURE_BOOT_DIGEST0
espefuse --port "$PORT" --chip esp32c6 summary KEY_PURPOSE_1 BLOCK_KEY1
```

Every executable image must be signed with `espsecure sign-data --version 2`;
the bootloader signature and the app signature are separate. The app must be
secure-padded to a 64 KiB boundary before signing. The partition table remains
unsigned. Build, sign, verify, and flash signed plaintext images and confirm
FIDO2 works **before** burning:

```sh
espefuse --port "$PORT" --chip esp32c6 burn-efuse SECURE_BOOT_EN 1
espefuse --port "$PORT" --chip esp32c6 summary SECURE_BOOT_EN SECURE_BOOT_DIGEST0
```

RMK does not provide a generic ESP32 image splitting, signing, or flashing
utility. Those board-specific tools belong with the firmware example; see
[Dried Kumquat firmware provisioning](../../../../../examples/use_config/dried_kumquat/firmware-provisioning.md)
for a complete pipeline that builds, splits, secure-pads, signs, verifies, and
flashes both halves of a split board.

For flash encryption, generate a unique key per device in `BLOCK_KEY2`:

```sh
espsecure generate-flash-encryption-key flash_encryption.key
espefuse --port "$PORT" --chip esp32c6 burn-key BLOCK_KEY2 flash_encryption.key XTS_AES_128_KEY
```

On a fresh board, enable development mode (`SPI_BOOT_CRYPT_CNT = 1`) only after
signed images boot; let the board encrypt flash in place and re-test FIDO2.
Then switch to release mode (`SPI_BOOT_CRYPT_CNT = 7`) and write-protect it.
Release-mode updates must be pre-encrypted for that board with
`espsecure encrypt-flash-data` at the bootloader and app offsets. Archive the
per-device `flash_encryption.key`; it is required for every later update.

## JTAG lockout

For a board that never needs field debugging, burn the hard-lockout fuses only
after signed, encrypted images boot and updates are understood:

```sh
espefuse --port "$PORT" --chip esp32c6 burn-efuse DIS_PAD_JTAG 1 DIS_USB_JTAG 1 SOFT_DIS_JTAG 1
```

For authenticated debug/update, burn a separate `BLOCK_KEY3` with purpose
`HMAC_DOWN_JTAG`, set `SOFT_DIS_JTAG = 1`, and keep `DIS_PAD_JTAG` and
`DIS_USB_JTAG` unset:

```sh
espefuse --port "$PORT" --chip esp32c6 burn-key BLOCK_KEY3 jtag_hmac.key HMAC_DOWN_JTAG
espefuse --port "$PORT" --chip esp32c6 burn-efuse SOFT_DIS_JTAG 1
```

`SOFT_DIS_JTAG` is a 3-bit counter: odd disables JTAG, even enables it. Since
bits only change from 0 to 1, plan re-disable values `1`, `3`, `7` in order.
The token is `HMAC-SHA256(jtag_hmac.key, 32 zero bytes)`, treated as a
password; do not read-protect it via an unreadable path before archiving.

Do not burn `DIS_DOWNLOAD_MODE`, `ENABLE_SECURITY_DOWNLOAD`, or
`DIS_USB_SERIAL_JTAG` while USB flashing or updates are still required. This
firmware has no OTA update path.

## RMK security interfaces

The generic `FidoService` is parameterized by `K: AsyncKeyDerivation` and has no
`esp-hal` dependency; the ESP32-C6 macro codegen injects
`rmk::esp32c6::security::C6KeyDerivation`. The security boundaries in
`rmk::fido2::security` are:

- **`KeyDerivation` / `AsyncKeyDerivation`** — private-key access boundary:
  `derive(domain, a, b, out) -> Result<(), BackendError>`. It exposes only
  domain-separated HMAC output; the root key itself is never readable. The
  CTAP2 backend uses `KEY_DERIVATION_DOMAIN` (`rmk-fido2/p256/v1`) with the
  opaque key handle and retry counter to derive a transient P-256 scalar, and
  `RANDOM_DOMAIN` (`rmk-fido2/random/v1`) with a flash-persisted counter for
  random bytes. `rmk::esp32c6::security::C6KeyDerivation` implements both
  traits with the eFuse HMAC peripheral (`HmacPurpose::ToUser`).
- **`SecureBoot`** — `enabled() -> bool`; the ESP32-C6 implementation
  `Esp32c6Security` reads the `SECURE_BOOT_EN` eFuse bit.
- **`JtagReenable`** — `hard_disabled()`, `reenable(token)`, and `disable()`.
  `parse_debug_token` parses the `enable_jtag <64 hex chars>` command.
  `Esp32c6Security` reads `DIS_PAD_JTAG`/`DIS_USB_JTAG`, runs the ROM
  `ets_jtag_enable_temporarily` sequence with `BLOCK_KEY3`, and uses the
  HMAC invalidate-JTAG register for `disable()`. A successful ROM return does
  not prove JTAG is active; confirm with a debugger.

Credential storage uses RMK's `rmk::storage::FlashMutex` and `SharedFlash` for
shared flash access and implements `ctap2::CredentialStore` /
`ctap2::AsyncCredentialStore` over `FidoStore`, which is generic over
`embedded_storage_async::nor_flash::MultiwriteNorFlash`. Only public credential
metadata, opaque key handles, and counters are stored in flash; no private keys
or root key are persisted.
