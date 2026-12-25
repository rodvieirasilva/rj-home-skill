use std::collections::HashMap;
use std::sync::OnceLock;

const EN_US_JSON: &str = include_str!("../../assets/locales/en-US.json");
const PT_BR_JSON: &str = include_str!("../../assets/locales/pt-BR.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    EnUs,
    PtBr,
}

impl Locale {
    pub fn from_tag(tag: Option<&str>, default_tag: &str) -> Self {
        let candidate = tag.unwrap_or(default_tag).to_ascii_lowercase();
        if candidate.starts_with("pt") {
            Self::PtBr
        } else {
            Self::EnUs
        }
    }
}

/// Externalized localized speech lookup with `{key}` template substitution.
#[derive(Debug, Clone, Copy)]
pub struct LocalizedSpeech {
    locale: Locale,
}

impl LocalizedSpeech {
    pub fn new(locale_tag: Option<&str>, default_tag: &str) -> Self {
        Self {
            locale: Locale::from_tag(locale_tag, default_tag),
        }
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn get(&self, key: &str) -> String {
        let map = match self.locale {
            Locale::EnUs => en_us_map(),
            Locale::PtBr => pt_br_map(),
        };
        map.get(key)
            .cloned()
            .or_else(|| en_us_map().get(key).cloned())
            .unwrap_or_else(|| key.to_string())
    }

    pub fn render(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let mut text = self.get(key);
        for (k, v) in vars {
            text = text.replace(&format!("{{{k}}}"), v);
        }
        text
    }
}

fn en_us_map() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(EN_US_JSON).expect("valid en-US.json"))
}

fn pt_br_map() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(PT_BR_JSON).expect("valid pt-BR.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_english_and_portuguese_templates() {
        let en = LocalizedSpeech::new(Some("en-US"), "en-US");
        assert_eq!(
            en.render(
                "playing",
                &[("title", "Get Lucky"), ("artist", "Daft Punk")]
            ),
            "Playing Get Lucky by Daft Punk."
        );

        let pt = LocalizedSpeech::new(Some("pt-BR"), "en-US");
        assert_eq!(
            pt.render(
                "playing",
                &[("title", "Garota de Ipanema"), ("artist", "Tom Jobim")]
            ),
            "Tocando Garota de Ipanema de Tom Jobim."
        );
    }
}
