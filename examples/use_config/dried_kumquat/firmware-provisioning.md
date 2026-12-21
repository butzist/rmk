# Dried Kumquat firmware provisioning, signing, and flashing

Generic ESP32-C6 eFuse rules, key-block purposes, Secure Boot, flash
encryption, JTAG lockout, and the RMK security traits are documented in
[ESP32-C6 security and provisioning](../../../docs/docs/main/docs/configuration/fido2-security.md).
This runbook is the Dried Kumquat-specific pipeline for both halves:

- Left half (`central`): ESP32-C6 with the FIDO2 master key in eFuse.
- Right half (`peripheral`): ESP32-C6 split peripheral, no FIDO2 master key.
- FIDO2 credential partition: `0x3e0000..0x3f0000`.
- RMK storage partition: `0x3f0000..0x400000`.

All eFuse operations are irreversible. Read the `espefuse` summary and the
confirmation prompt before typing `BURN`, use stable power, and test on a spare
board first. Keep generated keys offline; never commit them.

## Prerequisites

Install `esptool`, `espefuse`, `espsecure`, `cargo espflash`, and `python3`.
`espflash` and `just` are provided by the repository dev shell; `esptool`,
`espefuse`, and `espsecure` must be installed separately on the provisioning
host. The commands below assume the left/central board is at `/dev/ttyACM0` and
the right/peripheral board is at `/dev/ttyACM1`:

```sh
cd examples/use_config/dried_kumquat
export LEFT_PORT=/dev/ttyACM0
export RIGHT_PORT=/dev/ttyACM1
```

## 1. Generate and burn the FIDO2 master key (left half only)

The left half's `[split.central.fido2]` has `hmac_key_id = 0`, which selects
`KeyId::Key0`, i.e. `BLOCK_KEY0` on the ESP32-C6. The key is a 256-bit HMAC key
burned with purpose `HMAC_UP`. Firmware never reads it back; it only asks the
HMAC peripheral to derive per-credential P-256 scalars from it.

Generate a unique key for each board:

```sh
umask 077
openssl rand -out fido_hmac.key 32
chmod 600 fido_hmac.key
```

Inspect `BLOCK_KEY0` and confirm it is unused and unprotected before burning:

```sh
espefuse --port "$LEFT_PORT" --chip esp32c6 summary --file efuse-left-before.json
espefuse --port "$LEFT_PORT" --chip esp32c6 summary KEY_PURPOSE_0 BLOCK_KEY0
```

Burn and verify:

```sh
espefuse --port "$LEFT_PORT" --chip esp32c6 burn-key BLOCK_KEY0 fido_hmac.key HMAC_UP
espefuse --port "$LEFT_PORT" --chip esp32c6 summary KEY_PURPOSE_0 BLOCK_KEY0
```

`espefuse` read- and write-protects `BLOCK_KEY0` by default. Do not pass
`--no-read-protect`, `--no-write-protect`, or `--force-write-always`. The
successful summary must show `KEY_PURPOSE_0 = HMAC_UP` and `BLOCK_KEY0` as
read-protected (`??` or masked bytes). Do not burn a FIDO master key on the
right half; it has no FIDO2 service.

Archive `fido_hmac.key` offline if existing credentials must survive future
reflashing; otherwise delete it after verifying registration. A new key cannot
restore credentials created with the old key. If the firmware instead reports
a `KeyPurposeMismatch`/missing-key error, stop and check the `hmac_key_id` and
eFuse purpose before continuing.

## 2. Generate the Secure Boot signing key

Secure Boot V2 prevents unsigned firmware from running and using the FIDO HMAC
key. Use a separate RSA-3072 signing key; never reuse the FIDO HMAC key as a
firmware signing key.

```sh
umask 077
espsecure generate-signing-key --version 2 --scheme rsa3072 secure_boot_v2.pem
chmod 600 secure_boot_v2.pem
```

Burn the public-key digest into `BLOCK_KEY1` as `SECURE_BOOT_DIGEST0`. Secure
Boot digest blocks are intentionally readable, so do not read-protect them.
Do this on each ESP32-C6 that will enable Secure Boot (both halves if you are
locking both halves; you may use the same signing key for both halves or a
separate signing key per board):

```sh
espefuse --port "$LEFT_PORT" --chip esp32c6 burn-key-digest BLOCK_KEY1 secure_boot_v2.pem SECURE_BOOT_DIGEST0
espefuse --port "$RIGHT_PORT" --chip esp32c6 burn-key-digest BLOCK_KEY1 secure_boot_v2.pem SECURE_BOOT_DIGEST0
espefuse --port "$LEFT_PORT" --chip esp32c6 summary KEY_PURPOSE_1 BLOCK_KEY1
espefuse --port "$RIGHT_PORT" --chip esp32c6 summary KEY_PURPOSE_1 BLOCK_KEY1
```

Do not enable `SECURE_BOOT_EN` yet; first sign and flash images and verify the
keyboard still boots. `SECURE_BOOT_DIGEST0` must be burned before
`SECURE_BOOT_EN`; later changes cannot repair a missing digest without a new
board/digest slot.

## 3. Build, split, sign, and flash firmware

Each half has its own bootloader and application partition. The default
partition layout is:

| Offset | Image |
| ------ | ----- |
| `0x0` | bootloader (signed) |
| `0x8000` | partition table (plaintext, not signed) |
| `0x10000` | app (secure-padded to 64 KiB and signed) |

Build the merged image for the side being provisioned, then split it into the
three flash images and secure-pad the app:

```sh
# Left / central
cargo espflash save-image --chip esp32c6 --release --bin central --merge \
    target/central-merged.bin
python3 security/split_esp_image.py target/central-merged.bin target/central-images

# Right / peripheral
cargo espflash save-image --chip esp32c6 --release --bin peripheral --merge \
    target/peripheral-merged.bin
python3 security/split_esp_image.py target/peripheral-merged.bin target/peripheral-images
```

Sign the bootloader and the secure-padded app with Secure Boot V2 (`sign-data
--version 2`), then verify both signatures:

```sh
for side in central peripheral; do
    images="target/${side}-images"
    espsecure sign-data --version 2 \
        --keyfile secure_boot_v2.pem \
        --output "$images/bootloader-signed.bin" \
        "$images/bootloader.bin"
    espsecure sign-data --version 2 \
        --keyfile secure_boot_v2.pem \
        --output "$images/app-signed.bin" \
        "$images/app.bin"
    espsecure verify-signature --version 2 \
        --keyfile secure_boot_v2.pem \
        "$images/bootloader-signed.bin"
    espsecure verify-signature --version 2 \
        --keyfile secure_boot_v2.pem \
        "$images/app-signed.bin"
    espsecure signature-info-v2 "$images/bootloader-signed.bin"
    espsecure signature-info-v2 "$images/app-signed.bin"
done
```

`target/central-images/layout.txt` and `target/peripheral-images/layout.txt`
record the offsets and sizes. If the script reports that the app does not fit,
reduce features or adjust the partition table before continuing.

Flash the signed plaintext images first:

```sh
esptool --chip esp32c6 --port "$LEFT_PORT" write-flash \
    0x0 target/central-images/bootloader-signed.bin \
    0x8000 target/central-images/partition-table.bin \
    0x10000 target/central-images/app-signed.bin

esptool --chip esp32c6 --port "$RIGHT_PORT" write-flash \
    0x0 target/peripheral-images/bootloader-signed.bin \
    0x8000 target/peripheral-images/partition-table.bin \
    0x10000 target/peripheral-images/app-signed.bin
```

Boot both halves and verify basic typing, split connectivity, the e-paper
status screen, and a test WebAuthn registration/assertion from the left half.
Do not enable Secure Boot until signed firmware boots correctly.

## 4. Enable Secure Boot V2

After the signed plaintext images boot and FIDO2 works, burn `SECURE_BOOT_EN`
on each chip that has a burned digest:

```sh
espefuse --port "$LEFT_PORT" --chip esp32c6 burn-efuse SECURE_BOOT_EN 1
espefuse --port "$LEFT_PORT" --chip esp32c6 summary SECURE_BOOT_EN SECURE_BOOT_DIGEST0
espefuse --port "$RIGHT_PORT" --chip esp32c6 burn-efuse SECURE_BOOT_EN 1
espefuse --port "$RIGHT_PORT" --chip esp32c6 summary SECURE_BOOT_EN SECURE_BOOT_DIGEST0
```

Reboot and confirm both signed images still boot. From this point on, an
unsigned bootloader or app will be rejected. Every future update must repeat
the build, split, sign, verify, and flash steps above; keep `secure_boot_v2.pem`
offline. The partition table remains unsigned at `0x8000`.

## 5. Optional: flash encryption and JTAG lockout

Secure Boot authenticates firmware but does not encrypt the credential store.
For a production board, also enable flash encryption with a unique per-device
key in a free block (for example `BLOCK_KEY2`):

```sh
espsecure generate-flash-encryption-key flash_encryption.key
espefuse --port "$LEFT_PORT" --chip esp32c6 burn-key BLOCK_KEY2 flash_encryption.key XTS_AES_128_KEY
```

Inspect any existing `SPI_BOOT_CRYPT_CNT` state first. On a fresh board, burn
development mode (`1`) only after signed images are installed, let the board
boot once so flash is encrypted in place, re-test FIDO2, then switch to release
mode (`7`) and write-protect it. In release mode, updates must be pre-encrypted
for each board with `espsecure encrypt-flash-data` at the same offsets before
flashing; keep `flash_encryption.key` archived.

RMK exposes the C6 token-gated JTAG sequence through `rmk::fido2::JtagReenable`
and `parse_debug_token` (`rmk::fido2::security::esp32c6::Esp32c6Security`), but
this example does not wire a USB Serial/JTAG console task. If field debugging
is not required, lock JTAG after verifying signed and encrypted updates on a
spare board:

```sh
espefuse --port "$LEFT_PORT" --chip esp32c6 burn-efuse DIS_PAD_JTAG 1 DIS_USB_JTAG 1 SOFT_DIS_JTAG 1
```

Do not burn `DIS_USB_SERIAL_JTAG`, `DIS_DOWNLOAD_MODE`, or
`ENABLE_SECURITY_DOWNLOAD` while USB flashing/updates are still needed. The
firmware has no OTA update path.

For each board, archive the MAC address, signed image digests, eFuse summary
JSON, and (if used) `flash_encryption.key`; never archive keys in the
repository.
