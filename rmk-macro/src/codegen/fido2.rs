use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use rmk_config::resolved::fido2::Fido2Config;

/// Expand the FIDO2 service initialization for the ESP32-C6 master firmware.
pub(crate) fn expand_fido2_init(config: &Fido2Config) -> TokenStream {
    let key_id = format_ident!("Key{}", config.hmac_key_id);
    let range = config.flash.range();
    let start = range.start;
    let end = range.end;
    let allow_silent_auth = config.allow_silent_auth;

    quote! {
        let mut fido = ::rmk::fido2::FidoService::new(
            &fido_flash,
            #start..#end,
            ::rmk::esp32c6::security::C6KeyDerivation::new(
                ::esp_hal::hmac::Hmac::new(p.HMAC),
                ::esp_hal::hmac::KeyId::#key_id,
            ),
            #allow_silent_auth,
        );
    }
}

#[cfg(test)]
mod tests {
    use rmk_config::resolved::fido2::Fido2FlashConfig;

    use super::*;

    fn compact(tokens: TokenStream) -> String {
        tokens
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    #[test]
    fn expands_configured_flash_range_hmac_key_and_silent_auth() {
        let config = Fido2Config {
            hmac_key_id: 3,
            presence_keys: [[0, 0], [0, 1]],
            allow_silent_auth: true,
            flash: Fido2FlashConfig {
                start_addr: 0x3e_0000,
                num_sectors: 16,
            },
        };

        let tokens = compact(expand_fido2_init(&config));
        assert!(tokens.contains("FidoService::new(&fido_flash"), "{tokens}");
        assert!(tokens.contains("4063232u32..4128768u32"), "{tokens}");
        assert!(tokens.contains("::esp_hal::hmac::KeyId::Key3"), "{tokens}");
        assert!(tokens.contains("Hmac::new(p.HMAC)"), "{tokens}");
        assert!(tokens.ends_with(",true,);"), "{tokens}");
    }
}
