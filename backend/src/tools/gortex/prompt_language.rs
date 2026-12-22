use std::collections::BTreeMap;

use rust_embed::RustEmbed;

use crate::common::config::{default_config_path, AppConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Ord, PartialOrd, Default)]
pub enum PromptLanguage {
    Chinese,
    #[default]
    English,
}

impl PromptLanguage {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Chinese => "zh",
            Self::English => "en",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Chinese => "中文",
            Self::English => "英文",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zh" | "cn" | "中文" | "chinese" => Self::Chinese,
            _ => Self::English,
        }
    }
}

#[derive(RustEmbed)]
#[folder = "../gortex/gortex母本提示词/中文"]
struct ChinesePromptAssets;

#[derive(RustEmbed)]
#[folder = "../gortex/gortex母本提示词/English"]
struct EnglishPromptAssets;

/// Stable logical IDs are deliberately independent from localized output filenames.
/// When editing prompt content, first verify the localized filename mapping below. If a filename changes,
/// update this table and every embedded/output route before changing the body; any human or AI review must
/// explicitly call out the filename change and its code references instead of silently accepting drift.
pub const PROMPT_DOC_KEYS: &[&str] = &[
    "required",
    "search",
    "read",
    "edit",
    "refactor",
    "change",
    "analyze",
    "relations",
    "trace",
    "other",
];

const PROMPT_DOC_TABLE: &[(&str, &str, &str)] = &[
    ("required", "使用gortex-mcp前必读内容.md", "before-using-gortex-mcp.md"),
    ("search", "search.md", "search.md"),
    ("read", "read.md", "read.md"),
    ("edit", "edit.md", "edit.md"),
    ("refactor", "refactor.md", "refactor.md"),
    ("change", "change.md", "change.md"),
    ("analyze", "analyze.md", "analyze.md"),
    ("relations", "relations.md", "relations.md"),
    ("trace", "trace.md", "trace.md"),
    ("other", "其他.md", "other.md"),
];

pub fn prompt_doc_key_from_name(raw: &str) -> Option<&'static str> {
    let target = raw.trim().to_ascii_lowercase();
    PROMPT_DOC_TABLE.iter().find_map(|(key, zh, en)| {
        if target == *key || target == zh.to_ascii_lowercase() || target == en.to_ascii_lowercase() {
            Some(*key)
        } else {
            None
        }
    })
}

pub fn prompt_doc_filename(language: PromptLanguage, key: &str) -> Option<&'static str> {
    PROMPT_DOC_TABLE.iter().find_map(|(id, zh, en)| {
        if *id == key {
            Some(match language {
                PromptLanguage::Chinese => *zh,
                PromptLanguage::English => *en,
            })
        } else {
            None
        }
    })
}

pub fn prompt_doc_key_for_filename(language: PromptLanguage, filename: &str) -> Option<&'static str> {
    let target = filename.trim().to_ascii_lowercase();
    PROMPT_DOC_TABLE.iter().find_map(|(key, zh, en)| {
        let candidate = match language {
            PromptLanguage::Chinese => *zh,
            PromptLanguage::English => *en,
        };
        if target == candidate.to_ascii_lowercase() {
            Some(*key)
        } else {
            None
        }
    })
}

pub fn prompt_doc_keys() -> impl Iterator<Item = &'static str> {
    PROMPT_DOC_KEYS.iter().copied()
}

pub fn prompt_doc_filenames(language: PromptLanguage) -> impl Iterator<Item = &'static str> {
    PROMPT_DOC_KEYS
        .iter()
        .filter_map(move |key| prompt_doc_filename(language, key))
}

pub fn all_prompt_doc_filenames() -> impl Iterator<Item = &'static str> {
    PROMPT_DOC_TABLE
        .iter()
        .flat_map(|(_, zh, en)| [*zh, *en])
}

pub fn embedded_prompt_docs_for_language(language: PromptLanguage) -> Vec<(String, Vec<u8>)> {
    let mut map = BTreeMap::new();
    for key in PROMPT_DOC_KEYS {
        let Some(filename) = prompt_doc_filename(language, key) else {
            continue;
        };
        let bytes = match language {
            PromptLanguage::Chinese => ChinesePromptAssets::get(filename).map(|asset| asset.data.into_owned()),
            PromptLanguage::English => EnglishPromptAssets::get(filename).map(|asset| asset.data.into_owned()),
        }
        .unwrap_or_default();
        map.insert((*key).to_string(), bytes);
    }
    map.into_iter().collect()
}

pub fn embedded_prompt_doc(language: PromptLanguage, key: &str) -> Vec<u8> {
    embedded_prompt_docs_for_language(language)
        .into_iter()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, bytes)| bytes)
        .unwrap_or_default()
}

pub fn current_prompt_language() -> PromptLanguage {
    let cfg = AppConfig::load_or_default(default_config_path());
    PromptLanguage::parse(&cfg.gortex_prompt_language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_to_english_and_parses_aliases() {
        assert_eq!(PromptLanguage::default(), PromptLanguage::English);
        assert_eq!(PromptLanguage::parse("en"), PromptLanguage::English);
        assert_eq!(PromptLanguage::parse("zh"), PromptLanguage::Chinese);
        assert_eq!(PromptLanguage::parse("中文"), PromptLanguage::Chinese);
        assert_eq!(PromptLanguage::English.code(), "en");
        assert_eq!(PromptLanguage::Chinese.label(), "中文");
    }

    #[test]
    fn filename_mapping_is_stable_and_localized() {
        assert_eq!(
            prompt_doc_filename(PromptLanguage::Chinese, "required"),
            Some("使用gortex-mcp前必读内容.md")
        );
        assert_eq!(
            prompt_doc_filename(PromptLanguage::English, "required"),
            Some("before-using-gortex-mcp.md")
        );
        assert_eq!(prompt_doc_key_from_name("other.md"), Some("other"));
        assert_eq!(prompt_doc_key_from_name("其他.md"), Some("other"));
        assert_eq!(prompt_doc_key_for_filename(PromptLanguage::English, "other.md"), Some("other"));
        assert_eq!(prompt_doc_keys().count(), 10);
    }

    #[test]
    fn both_embedded_languages_contain_ten_non_empty_documents() {
        for language in [PromptLanguage::Chinese, PromptLanguage::English] {
            let docs = embedded_prompt_docs_for_language(language);
            assert_eq!(docs.len(), 10);
            assert!(docs.iter().all(|(_, bytes)| !bytes.is_empty()));
        }
    }

    #[test]
    fn chinese_directory_matches_root_mother_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../gortex");
        let chinese = root.join("gortex母本提示词").join("中文");
        for (_, filename, _) in PROMPT_DOC_TABLE {
            let root_text =
                String::from_utf8(std::fs::read(root.join(filename)).expect("root mother prompt exists"))
                    .expect("root mother prompt is UTF-8")
                    .replace('\r', "")
                    .trim_end_matches('\n')
                    .to_string();
            let chinese_text = String::from_utf8(
                std::fs::read(chinese.join(filename)).expect("Chinese prompt copy exists"),
            )
            .expect("Chinese prompt copy is UTF-8")
            .replace('\r', "")
            .trim_end_matches('\n')
            .to_string();
            assert_eq!(root_text, chinese_text, "Chinese copy diverged for {filename}");
        }
    }

    #[test]
    fn english_documents_use_english_special_filenames() {
        for (_, bytes) in embedded_prompt_docs_for_language(PromptLanguage::English) {
            let text = String::from_utf8(bytes).expect("English prompt is UTF-8");
            assert!(!text.contains("使用gortex-mcp前必读内容.md"));
            assert!(!text.contains("其他.md"));
        }
    }
}
