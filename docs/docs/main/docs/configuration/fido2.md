# FIDO2

`[fido2]` configures the built-in FIDO2/WebAuthn authenticator over BLE. It is supported only on ESP32-C6 firmware with the `fido2` and `esp32c6_ble` Cargo features, on unibody keyboards or the central of a split keyboard.

```toml
[fido2]
enabled = true
hmac_key_id = 0
presence_keys = [[3, 1], [3, 2]]
allow_silent_auth = false

[fido2.flash]
start_addr = 0x3e0000
num_sectors = 16
```

## `[fido2]`

| Field                | Required | Default      | Description                                                                                                      |
| -------------------- | -------- | ------------ | ---------------------------------------------------------------------------------------------------------------- |
| `enabled`            | Yes      | —            | Enable the FIDO2 service                                                                                         |
| `hmac_key_id`        | No       | `0`          | eFuse HMAC key slot used to derive credentials, `0` through `5`                                                   |
| `presence_keys`      | Yes      | —            | Two distinct matrix positions `[[row, col], [row, col]]`; these become the two-key user-presence combo            |
| `allow_silent_auth`  | No       | `false`      | Allow CTAP `up=false` assertions when the request includes a non-empty allow list                                  |

The positions in `presence_keys` are reserved for FIDO2 user presence on every keymap layer; their configured key actions are replaced with the reserved action `User(31)`. Do not assign `User(31)` to any other key.

## `[fido2.flash]`

The credential store uses a dedicated internal flash partition. Its range must not overlap RMK's `[storage]` range, so `[storage].start_addr` must be set explicitly (not `0`) when FIDO2 is enabled.

| Field         | Required | Description                                         |
| ------------- | -------- | --------------------------------------------------- |
| `start_addr`  | Yes      | Partition start address; must be 4 KiB aligned      |
| `num_sectors` | Yes      | Number of 4 KiB flash sectors in the partition      |

## Split Keyboards

On a split keyboard, place the configuration under the central side:

```toml
[split.central.fido2]
enabled = true
presence_keys = [[3, 1], [3, 2]]

[split.central.fido2.flash]
start_addr = 0x3e0000
num_sectors = 16
```

Top-level `[fido2]` is rejected on split keyboards, and `[split.peripheral.fido2]` is not supported.

When the `eink_jd79660` feature is also enabled, the 4-color e-paper status renderer shows terminal FIDO2 outcomes (`FIDO OK`, `FIDO FAILED`, `FIDO TIMEOUT`, `FIDO CANCELLED`). Waiting, presence, and working transitions do not trigger e-paper refreshes; idle clears the outcome.

For ESP32-C6 key provisioning, Secure Boot V2, flash encryption, JTAG lockout,
and the `KeyDerivation`/`SecureBoot`/`JtagReenable` interfaces, see
[ESP32-C6 security and provisioning](./fido2-security).
