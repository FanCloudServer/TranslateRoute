//! Language normalization and provider-specific language-code adapters.
//!
//! The table mirrors `deploy/translate-proxy/src/providers/types.mjs` exactly.
//! The design document calls this a "65 language" table, but the reference
//! implementation currently defines 64 languages; parity with the reference is
//! intentional.

use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
pub struct Language {
    pub canonical: &'static str,
    pub label: &'static str,
    pub azure: &'static str,
    pub volcengine: &'static str,
    pub aliyun: &'static str,
    pub aliases: &'static [&'static str],
}

pub static LANGUAGES: &[Language] = &[
    Language {
        canonical: "zh-Hans",
        label: "简体中文",
        azure: "zh-Hans",
        volcengine: "zh",
        aliyun: "zh",
        aliases: &[
            "中文",
            "汉语",
            "普通话",
            "简体",
            "简体中文",
            "chinese",
            "simplified chinese",
            "chinese simplified",
            "中文简体",
            "中文 简体",
            "zh",
            "zh-cn",
            "zh-hans",
            "zh-sg",
            "zh-hans-cn",
        ],
    },
    Language {
        canonical: "zh-Hant",
        label: "繁体中文",
        azure: "zh-Hant",
        volcengine: "zh-Hant",
        aliyun: "zh-tw",
        aliases: &[
            "繁体",
            "繁体中文",
            "繁體中文",
            "繁體",
            "traditional chinese",
            "chinese traditional",
            "中文繁体",
            "中文 繁体",
            "中文繁體",
            "中文 繁體",
            "zh-tw",
            "zh-hant",
            "zh-hk",
            "zh-mo",
            "zh-hant-tw",
        ],
    },
    Language {
        canonical: "en",
        label: "English",
        azure: "en",
        volcengine: "en",
        aliyun: "en",
        aliases: &[
            "英文", "英语", "english", "en", "en-us", "en-gb", "en-au", "en-ca", "en-nz",
        ],
    },
    Language {
        canonical: "ja",
        label: "Japanese",
        azure: "ja",
        volcengine: "ja",
        aliyun: "ja",
        aliases: &["日语", "日文", "japanese", "ja", "ja-jp", "jp"],
    },
    Language {
        canonical: "ko",
        label: "Korean",
        azure: "ko",
        volcengine: "ko",
        aliyun: "ko",
        aliases: &["韩语", "韩文", "한국어", "korean", "ko", "ko-kr", "kr"],
    },
    Language {
        canonical: "fr",
        label: "French",
        azure: "fr",
        volcengine: "fr",
        aliyun: "fr",
        aliases: &[
            "法语", "法文", "french", "fr", "fr-fr", "fr-ca", "fr-be", "fr-ch",
        ],
    },
    Language {
        canonical: "de",
        label: "German",
        azure: "de",
        volcengine: "de",
        aliyun: "de",
        aliases: &["德语", "德文", "german", "de", "de-de", "de-at", "de-ch"],
    },
    Language {
        canonical: "es",
        label: "Spanish",
        azure: "es",
        volcengine: "es",
        aliyun: "es",
        aliases: &[
            "西班牙语",
            "西语",
            "spanish",
            "es",
            "es-es",
            "es-mx",
            "es-ar",
            "es-us",
        ],
    },
    Language {
        canonical: "ru",
        label: "Russian",
        azure: "ru",
        volcengine: "ru",
        aliyun: "ru",
        aliases: &["俄语", "俄文", "russian", "ru", "ru-ru"],
    },
    Language {
        canonical: "pt",
        label: "Portuguese",
        azure: "pt",
        volcengine: "pt",
        aliyun: "pt",
        aliases: &["葡萄牙语", "葡语", "portuguese", "pt", "pt-br", "pt-pt"],
    },
    Language {
        canonical: "it",
        label: "Italian",
        azure: "it",
        volcengine: "it",
        aliyun: "it",
        aliases: &["意大利语", "意语", "italian", "it", "it-it"],
    },
    Language {
        canonical: "ar",
        label: "Arabic",
        azure: "ar",
        volcengine: "ar",
        aliyun: "ar",
        aliases: &[
            "阿拉伯语",
            "阿语",
            "arabic",
            "ar",
            "ar-sa",
            "ar-eg",
            "ar-ae",
        ],
    },
    Language {
        canonical: "th",
        label: "Thai",
        azure: "th",
        volcengine: "th",
        aliyun: "th",
        aliases: &["泰语", "泰文", "thai", "th", "th-th"],
    },
    Language {
        canonical: "vi",
        label: "Vietnamese",
        azure: "vi",
        volcengine: "vi",
        aliyun: "vi",
        aliases: &["越南语", "越语", "vietnamese", "vi", "vi-vn"],
    },
    Language {
        canonical: "id",
        label: "Indonesian",
        azure: "id",
        volcengine: "id",
        aliyun: "id",
        aliases: &["印尼语", "印度尼西亚语", "indonesian", "id", "id-id"],
    },
    Language {
        canonical: "ms",
        label: "Malay",
        azure: "ms",
        volcengine: "ms",
        aliyun: "ms",
        aliases: &["马来语", "malay", "ms", "ms-my"],
    },
    Language {
        canonical: "tr",
        label: "Turkish",
        azure: "tr",
        volcengine: "tr",
        aliyun: "tr",
        aliases: &["土耳其语", "turkish", "tr", "tr-tr"],
    },
    Language {
        canonical: "nl",
        label: "Dutch",
        azure: "nl",
        volcengine: "nl",
        aliyun: "nl",
        aliases: &["荷兰语", "dutch", "nl", "nl-nl", "nl-be"],
    },
    Language {
        canonical: "pl",
        label: "Polish",
        azure: "pl",
        volcengine: "pl",
        aliyun: "pl",
        aliases: &["波兰语", "polish", "pl", "pl-pl"],
    },
    Language {
        canonical: "uk",
        label: "Ukrainian",
        azure: "uk",
        volcengine: "uk",
        aliyun: "uk",
        aliases: &["乌克兰语", "ukrainian", "uk", "uk-ua"],
    },
    Language {
        canonical: "cs",
        label: "Czech",
        azure: "cs",
        volcengine: "cs",
        aliyun: "cs",
        aliases: &["捷克语", "czech", "cs", "cs-cz"],
    },
    Language {
        canonical: "sv",
        label: "Swedish",
        azure: "sv",
        volcengine: "sv",
        aliyun: "sv",
        aliases: &["瑞典语", "swedish", "sv", "sv-se"],
    },
    Language {
        canonical: "da",
        label: "Danish",
        azure: "da",
        volcengine: "da",
        aliyun: "da",
        aliases: &["丹麦语", "danish", "da", "da-dk"],
    },
    Language {
        canonical: "fi",
        label: "Finnish",
        azure: "fi",
        volcengine: "fi",
        aliyun: "fi",
        aliases: &["芬兰语", "finnish", "fi", "fi-fi"],
    },
    Language {
        canonical: "no",
        label: "Norwegian",
        azure: "nb",
        volcengine: "no",
        aliyun: "no",
        aliases: &["挪威语", "norwegian", "no", "nb", "nn", "nb-no", "nn-no"],
    },
    Language {
        canonical: "el",
        label: "Greek",
        azure: "el",
        volcengine: "el",
        aliyun: "el",
        aliases: &["希腊语", "greek", "el", "el-gr"],
    },
    Language {
        canonical: "he",
        label: "Hebrew",
        azure: "he",
        volcengine: "he",
        aliyun: "he",
        aliases: &["希伯来语", "hebrew", "he", "he-il", "iw"],
    },
    Language {
        canonical: "hi",
        label: "Hindi",
        azure: "hi",
        volcengine: "hi",
        aliyun: "hi",
        aliases: &["印地语", "hindi", "hi", "hi-in"],
    },
    Language {
        canonical: "bn",
        label: "Bengali",
        azure: "bn",
        volcengine: "bn",
        aliyun: "bn",
        aliases: &["孟加拉语", "bengali", "bn", "bn-bd", "bn-in"],
    },
    Language {
        canonical: "ta",
        label: "Tamil",
        azure: "ta",
        volcengine: "ta",
        aliyun: "ta",
        aliases: &["泰米尔语", "tamil", "ta", "ta-in"],
    },
    Language {
        canonical: "ur",
        label: "Urdu",
        azure: "ur",
        volcengine: "ur",
        aliyun: "ur",
        aliases: &["乌尔都语", "urdu", "ur", "ur-pk"],
    },
    Language {
        canonical: "fa",
        label: "Persian",
        azure: "fa",
        volcengine: "fa",
        aliyun: "fa",
        aliases: &["波斯语", "persian", "farsi", "fa", "fa-ir"],
    },
    Language {
        canonical: "fil",
        label: "Filipino",
        azure: "fil",
        volcengine: "fil",
        aliyun: "tl",
        aliases: &["菲律宾语", "他加禄语", "filipino", "tagalog", "fil", "tl"],
    },
    Language {
        canonical: "km",
        label: "Khmer",
        azure: "km",
        volcengine: "km",
        aliyun: "km",
        aliases: &["高棉语", "柬埔寨语", "khmer", "km", "km-kh"],
    },
    Language {
        canonical: "lo",
        label: "Lao",
        azure: "lo",
        volcengine: "lo",
        aliyun: "lo",
        aliases: &["老挝语", "lao", "lo", "lo-la"],
    },
    Language {
        canonical: "my",
        label: "Burmese",
        azure: "my",
        volcengine: "my",
        aliyun: "my",
        aliases: &["缅甸语", "burmese", "my", "my-mm"],
    },
    Language {
        canonical: "ne",
        label: "Nepali",
        azure: "ne",
        volcengine: "ne",
        aliyun: "ne",
        aliases: &["尼泊尔语", "nepali", "ne", "ne-np"],
    },
    Language {
        canonical: "si",
        label: "Sinhala",
        azure: "si",
        volcengine: "si",
        aliyun: "si",
        aliases: &["僧伽罗语", "sinhala", "si", "si-lk"],
    },
    Language {
        canonical: "ro",
        label: "Romanian",
        azure: "ro",
        volcengine: "ro",
        aliyun: "ro",
        aliases: &["罗马尼亚语", "romanian", "ro", "ro-ro"],
    },
    Language {
        canonical: "hu",
        label: "Hungarian",
        azure: "hu",
        volcengine: "hu",
        aliyun: "hu",
        aliases: &["匈牙利语", "hungarian", "hu", "hu-hu"],
    },
    Language {
        canonical: "bg",
        label: "Bulgarian",
        azure: "bg",
        volcengine: "bg",
        aliyun: "bg",
        aliases: &["保加利亚语", "bulgarian", "bg", "bg-bg"],
    },
    Language {
        canonical: "hr",
        label: "Croatian",
        azure: "hr",
        volcengine: "hr",
        aliyun: "hr",
        aliases: &["克罗地亚语", "croatian", "hr", "hr-hr"],
    },
    Language {
        canonical: "sr",
        label: "Serbian",
        azure: "sr",
        volcengine: "sr",
        aliyun: "sr",
        aliases: &["塞尔维亚语", "serbian", "sr", "sr-rs"],
    },
    Language {
        canonical: "sk",
        label: "Slovak",
        azure: "sk",
        volcengine: "sk",
        aliyun: "sk",
        aliases: &["斯洛伐克语", "slovak", "sk", "sk-sk"],
    },
    Language {
        canonical: "sl",
        label: "Slovenian",
        azure: "sl",
        volcengine: "sl",
        aliyun: "sl",
        aliases: &["斯洛文尼亚语", "slovenian", "sl", "sl-si"],
    },
    Language {
        canonical: "ca",
        label: "Catalan",
        azure: "ca",
        volcengine: "ca",
        aliyun: "ca",
        aliases: &["加泰罗尼亚语", "catalan", "ca", "ca-es"],
    },
    Language {
        canonical: "et",
        label: "Estonian",
        azure: "et",
        volcengine: "et",
        aliyun: "et",
        aliases: &["爱沙尼亚语", "estonian", "et", "et-ee"],
    },
    Language {
        canonical: "lv",
        label: "Latvian",
        azure: "lv",
        volcengine: "lv",
        aliyun: "lv",
        aliases: &["拉脱维亚语", "latvian", "lv", "lv-lv"],
    },
    Language {
        canonical: "lt",
        label: "Lithuanian",
        azure: "lt",
        volcengine: "lt",
        aliyun: "lt",
        aliases: &["立陶宛语", "lithuanian", "lt", "lt-lt"],
    },
    Language {
        canonical: "is",
        label: "Icelandic",
        azure: "is",
        volcengine: "is",
        aliyun: "is",
        aliases: &["冰岛语", "icelandic", "is", "is-is"],
    },
    Language {
        canonical: "sq",
        label: "Albanian",
        azure: "sq",
        volcengine: "sq",
        aliyun: "sq",
        aliases: &["阿尔巴尼亚语", "albanian", "sq", "sq-al"],
    },
    Language {
        canonical: "mk",
        label: "Macedonian",
        azure: "mk",
        volcengine: "mk",
        aliyun: "mk",
        aliases: &["马其顿语", "macedonian", "mk", "mk-mk"],
    },
    Language {
        canonical: "bs",
        label: "Bosnian",
        azure: "bs",
        volcengine: "bs",
        aliyun: "bs",
        aliases: &["波斯尼亚语", "bosnian", "bs", "bs-ba"],
    },
    Language {
        canonical: "be",
        label: "Belarusian",
        azure: "be",
        volcengine: "be",
        aliyun: "be",
        aliases: &["白俄罗斯语", "belarusian", "be", "be-by"],
    },
    Language {
        canonical: "hy",
        label: "Armenian",
        azure: "hy",
        volcengine: "hy",
        aliyun: "hy",
        aliases: &["亚美尼亚语", "armenian", "hy", "hy-am"],
    },
    Language {
        canonical: "ka",
        label: "Georgian",
        azure: "ka",
        volcengine: "ka",
        aliyun: "ka",
        aliases: &["格鲁吉亚语", "georgian", "ka", "ka-ge"],
    },
    Language {
        canonical: "az",
        label: "Azerbaijani",
        azure: "az",
        volcengine: "az",
        aliyun: "az",
        aliases: &["阿塞拜疆语", "azerbaijani", "az", "az-az"],
    },
    Language {
        canonical: "kk",
        label: "Kazakh",
        azure: "kk",
        volcengine: "kk",
        aliyun: "kk",
        aliases: &["哈萨克语", "kazakh", "kk", "kk-kz"],
    },
    Language {
        canonical: "ky",
        label: "Kyrgyz",
        azure: "ky",
        volcengine: "ky",
        aliyun: "ky",
        aliases: &["吉尔吉斯语", "kyrgyz", "ky", "ky-kg"],
    },
    Language {
        canonical: "uz",
        label: "Uzbek",
        azure: "uz",
        volcengine: "uz",
        aliyun: "uz",
        aliases: &["乌兹别克语", "uzbek", "uz", "uz-uz"],
    },
    Language {
        canonical: "mn",
        label: "Mongolian",
        azure: "mn",
        volcengine: "mn",
        aliyun: "mn",
        aliases: &["蒙古语", "mongolian", "mn", "mn-mn"],
    },
    Language {
        canonical: "bo",
        label: "Tibetan",
        azure: "bo",
        volcengine: "bo",
        aliyun: "bo",
        aliases: &["藏语", "tibetan", "bo", "bo-cn"],
    },
    Language {
        canonical: "ug",
        label: "Uyghur",
        azure: "ug",
        volcengine: "ug",
        aliyun: "ug",
        aliases: &["维吾尔语", "uyghur", "ug", "ug-cn"],
    },
    Language {
        canonical: "yue",
        label: "Cantonese",
        azure: "yue",
        volcengine: "yue",
        aliyun: "yue",
        aliases: &["粤语", "cantonese", "yue", "zh-yue"],
    },
];

fn alias_map() -> &'static HashMap<String, usize> {
    static MAP: OnceLock<HashMap<String, usize>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for (index, language) in LANGUAGES.iter().enumerate() {
            map.insert(language.canonical.to_lowercase(), index);
            map.insert(language.label.to_lowercase(), index);
            for alias in language.aliases {
                map.insert((*alias).to_lowercase(), index);
            }
        }
        map
    })
}

fn clean_input(input: &str) -> String {
    let mut text = input
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || "\"'“”‘’".contains(c))
        .to_string();
    while let Some(last) = text.chars().last() {
        if ".,;:!?。；：！？".contains(last) {
            text.pop();
        } else {
            break;
        }
    }
    let text: String = text
        .chars()
        .filter(|c| !"()（）[]{}".contains(*c))
        .collect();
    let text = text.replace('_', "-");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.to_lowercase()
}

fn split_parenthesized(raw: &str) -> Option<(&str, &str)> {
    let raw = raw.trim();
    let last = raw.chars().last()?;
    if last != ')' && last != '）' {
        return None;
    }
    let close_start = raw.len() - last.len_utf8();
    for (index, ch) in raw.char_indices() {
        if ch != '(' && ch != '（' {
            continue;
        }
        let inside = &raw[index + ch.len_utf8()..close_start];
        if inside.is_empty() || inside.contains(['(', ')', '（', '）']) {
            continue;
        }
        let before = &raw[..index];
        if !before.trim().is_empty() {
            return Some((before.trim(), inside));
        }
    }
    None
}

fn lookup(cleaned: &str) -> Option<&'static Language> {
    alias_map().get(cleaned).map(|index| &LANGUAGES[*index])
}

/// Normalize a user-supplied language name or BCP-47 tag.
pub fn normalize_language(input: &str) -> Option<&'static Language> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }

    if let Some((before, inside)) = split_parenthesized(raw) {
        let inside = clean_input(inside);
        if let Some(language) = lookup(&inside) {
            return Some(language);
        }
        let before = clean_input(before);
        if let Some(language) = lookup(&before) {
            return Some(language);
        }
    }

    let cleaned = clean_input(raw);
    if cleaned.is_empty() {
        return None;
    }
    if let Some(language) = lookup(&cleaned) {
        return Some(language);
    }
    let primary = cleaned.split('-').next().unwrap_or("");
    if primary != "zh" {
        if let Some(language) = lookup(primary) {
            return Some(language);
        }
    }
    None
}

pub fn is_supported_language(input: &str) -> bool {
    normalize_language(input).is_some()
}

/// Map a canonical/user language to the code expected by a provider.
pub fn provider_language_code(provider_id: &str, input: &str) -> Option<&'static str> {
    let language = normalize_language(input)?;
    match provider_id {
        "azure" => Some(language.azure),
        "volcengine" => Some(language.volcengine),
        "aliyun-general" | "aliyun-pro" => Some(language.aliyun),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_reference_and_every_language_parses_parenthesized_form() {
        // The reference table defines 64 entries even though the design doc
        // says 65; keep exact reference parity.
        assert_eq!(LANGUAGES.len(), 64);
        for language in LANGUAGES {
            let paren = format!("{} ({})", language.label, language.canonical);
            assert_eq!(
                normalize_language(&paren).map(|item| item.canonical),
                Some(language.canonical),
                "{paren}"
            );
            assert_eq!(
                normalize_language(language.canonical).map(|item| item.canonical),
                Some(language.canonical)
            );
        }
    }

    #[test]
    fn parenthesized_examples_from_plan() {
        assert_eq!(
            normalize_language("Simplified Chinese (zh-Hans)")
                .unwrap()
                .canonical,
            "zh-Hans"
        );
        assert_eq!(normalize_language("English (en)").unwrap().canonical, "en");
        assert_eq!(
            normalize_language("Traditional Chinese (zh-Hant)")
                .unwrap()
                .canonical,
            "zh-Hant"
        );
        assert_eq!(
            normalize_language("Japanese（ja）").unwrap().canonical,
            "ja"
        );
    }

    #[test]
    fn common_names_and_bcp47_tags_match_reference() {
        for input in ["简体中文", "中文", "zh", "zh-CN", "zh-Hans", "zh_hans"] {
            let language = normalize_language(input).unwrap_or_else(|| panic!("{input}"));
            assert_eq!(language.canonical, "zh-Hans", "{input}");
            assert_eq!(language.azure, "zh-Hans");
            assert_eq!(language.volcengine, "zh");
            assert_eq!(language.aliyun, "zh");
        }
        for input in ["繁体中文", "繁體中文", "zh-TW", "zh-Hant"] {
            let language = normalize_language(input).unwrap();
            assert_eq!(language.canonical, "zh-Hant", "{input}");
            assert_eq!(language.azure, "zh-Hant");
            assert_eq!(language.aliyun, "zh-tw");
        }
        assert_eq!(normalize_language("en-US").unwrap().canonical, "en");
        assert_eq!(normalize_language("韩语").unwrap().canonical, "ko");
        assert!(normalize_language("Klingon").is_none());
        assert!(normalize_language("").is_none());
    }

    #[test]
    fn provider_specific_codes() {
        assert_eq!(provider_language_code("azure", "简体中文"), Some("zh-Hans"));
        assert_eq!(provider_language_code("volcengine", "简体中文"), Some("zh"));
        assert_eq!(
            provider_language_code("aliyun-general", "繁体中文"),
            Some("zh-tw")
        );
        assert_eq!(provider_language_code("aliyun-pro", "Filipino"), Some("tl"));
        assert_eq!(provider_language_code("azure", "Norwegian"), Some("nb"));
        assert_eq!(provider_language_code("aliyun-general", "Klingon"), None);
    }
}
