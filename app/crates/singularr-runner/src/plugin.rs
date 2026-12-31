//! The plugin of a Tdarr node, and how the rules get into it.

/// The plugin's source, with a place for the version and for the rules.
pub const PLUGIN: &str = include_str!("../plugin/index.js");

/// The folder of the plugin among Tdarr's own flow plugins.
pub const NAME: &str = singularr_core::flow::compile::STEP_PLUGIN;

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three
            .iter()
            .enumerate()
            .fold(0_u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= three.len() {
                LETTERS[((n >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// The plugin as a Tdarr server takes it: one file, with the rules built to WebAssembly inside.
pub fn plugin(rules: &[u8]) -> String {
    PLUGIN
        .replacen("@VERSION@", crate::VERSION, 1)
        .replacen("@RULES@", &base64(rules), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rules_are_in_the_plugin_as_text() {
        assert_eq!(base64(b"Singularr"), "U2luZ3VsYXJy");
        assert_eq!(base64(b"\0asm\xff"), "AGFzbf8=");
        assert_eq!(base64(b"a"), "YQ==");
        let text = plugin(b"\0asm");
        assert!(text.contains("const RULES = 'AGFzbQ==';"));
        assert!(text.contains(&format!("const VERSION = '{}';", crate::VERSION)));
    }
}
