use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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

    /// Strict parser for API input validation; rejects unknown values.
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zh" | "cn" | "中文" | "chinese" => Some(Self::Chinese),
            "en" | "english" | "英文" => Some(Self::English),
            _ => None,
        }
    }

    /// Lenient parser for persisted configuration; defaults missing/unknown values to English.
    pub fn parse(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self::English)
    }
}

#[derive(RustEmbed)]
#[folder = "../gortex/gortex母本提示词/中文"]
struct ChinesePromptAssets;

#[derive(RustEmbed)]
#[folder = "../gortex/gortex母本提示词/English"]
struct EnglishPromptAssets;

/// Stable logical IDs are independent from localized output filenames.
///
/// [Filename-sync review warning]
/// When editing prompt content, verify this filename mapping first. If any Chinese or English
/// filename changes, update `PROMPT_DOC_TABLE`, release scripts (`publish_release.ps1` and
/// `.github/workflows/release.yml`), and every embedded/rendered reference before changing body text.
/// Any human or AI reviewing prompt edits MUST explicitly call out filename changes and impacted code.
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

pub const PROMPT_DOC_TABLE: &[(&str, &str, &str)] = &[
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

pub fn default_all_prompt_doc_keys() -> BTreeSet<String> {
    PROMPT_DOC_KEYS.iter().map(|&k| k.to_string()).collect()
}

pub fn prompt_doc_filenames(language: PromptLanguage) -> impl Iterator<Item = &'static str> {
    PROMPT_DOC_KEYS
        .iter()
        .filter_map(move |key| prompt_doc_filename(language, key))
}

pub fn all_filenames_for_key(key: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (id, zh, en) in PROMPT_DOC_TABLE {
        if *id == key {
            out.push(*zh);
            if *en != *zh {
                out.push(*en);
            }
            break;
        }
    }
    out
}

pub fn all_prompt_doc_filenames() -> impl Iterator<Item = &'static str> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (_, zh, en) in PROMPT_DOC_TABLE {
        if seen.insert(*zh) {
            out.push(*zh);
        }
        if seen.insert(*en) {
            out.push(*en);
        }
    }
    out.into_iter()
}

/// Checks whether a logical document key is enabled in a set that stores logical keys
/// (or localized filenames when called directly by tests).
pub fn doc_enabled_by_key(enabled_docs: &BTreeSet<String>, key: &str) -> bool {
    if enabled_docs.contains(key) {
        return true;
    }
    enabled_docs
        .iter()
        .any(|entry| prompt_doc_key_from_name(entry) == Some(key))
}

pub fn is_all_prompt_doc_keys_enabled(enabled_docs: &BTreeSet<String>) -> bool {
    PROMPT_DOC_KEYS
        .iter()
        .all(|&key| doc_enabled_by_key(enabled_docs, key))
}

pub fn enabled_prompt_doc_keys_from_config(cfg: &AppConfig) -> BTreeSet<String> {
    PROMPT_DOC_KEYS
        .iter()
        .filter(|&&key| {
            let explicit = cfg.gortex_prompt_doc_switches.iter().find_map(|(k, &v)| {
                if prompt_doc_key_from_name(k) == Some(key) {
                    Some(v)
                } else {
                    None
                }
            });
            explicit.unwrap_or(true)
        })
        .map(|&key| key.to_string())
        .collect()
}

/// Reads `(prompt_language, enabled_doc_keys)` from `cfg_path` strictly read-only.
/// Never writes a default `config.yaml` when the file is missing or temporarily unreadable.
pub fn read_prompt_config_readonly(cfg_path: &Path) -> (PromptLanguage, BTreeSet<String>) {
    if !cfg_path.is_file() {
        return (PromptLanguage::English, default_all_prompt_doc_keys());
    }
    let Ok(content) = fs::read_to_string(cfg_path) else {
        return (PromptLanguage::English, default_all_prompt_doc_keys());
    };
    let Ok(mut cfg) = serde_yaml::from_str::<AppConfig>(&content) else {
        return (PromptLanguage::English, default_all_prompt_doc_keys());
    };
    cfg.normalize_gortex_switches();
    (
        PromptLanguage::parse(&cfg.gortex_prompt_language),
        enabled_prompt_doc_keys_from_config(&cfg),
    )
}

pub fn embedded_prompt_docs_for_language(language: PromptLanguage) -> Vec<(String, Vec<u8>)> {
    let mut map = BTreeMap::new();
    for key in PROMPT_DOC_KEYS {
        let Some(filename) = prompt_doc_filename(language, key) else {
            continue;
        };
        let bytes = match language {
            PromptLanguage::Chinese => {
                ChinesePromptAssets::get(filename).map(|asset| asset.data.into_owned())
            }
            PromptLanguage::English => {
                EnglishPromptAssets::get(filename).map(|asset| asset.data.into_owned())
            }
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
    read_prompt_config_readonly(&default_config_path()).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains_cjk_or_fullwidth(s: &str) -> Option<char> {
        s.chars().find(|&c| {
            matches!(
                c,
                '\u{4E00}'..='\u{9FFF}'
                    | '\u{3000}'..='\u{303F}'
                    | '\u{FF01}'..='\u{FF5E}'
            )
        })
    }

    #[test]
    fn language_defaults_to_english_and_strict_parser_rejects_invalid() {
        assert_eq!(PromptLanguage::default(), PromptLanguage::English);
        assert_eq!(PromptLanguage::parse("en"), PromptLanguage::English);
        assert_eq!(PromptLanguage::parse("zh"), PromptLanguage::Chinese);
        assert_eq!(PromptLanguage::parse("中文"), PromptLanguage::Chinese);
        assert_eq!(PromptLanguage::parse("unknown"), PromptLanguage::English);
        assert_eq!(PromptLanguage::parse_strict("zh"), Some(PromptLanguage::Chinese));
        assert_eq!(PromptLanguage::parse_strict("en"), Some(PromptLanguage::English));
        assert_eq!(PromptLanguage::parse_strict("中文"), Some(PromptLanguage::Chinese));
        assert_eq!(PromptLanguage::parse_strict("English"), Some(PromptLanguage::English));
        assert_eq!(PromptLanguage::parse_strict("fr"), None);
        assert_eq!(PromptLanguage::parse_strict(""), None);
        assert_eq!(PromptLanguage::English.code(), "en");
        assert_eq!(PromptLanguage::Chinese.label(), "中文");
    }

    #[test]
    fn filename_mapping_is_stable_and_deduplicates_filenames() {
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
        assert_eq!(
            prompt_doc_key_for_filename(PromptLanguage::English, "other.md"),
            Some("other")
        );
        assert_eq!(prompt_doc_keys().count(), 10);
        // 8 shared + 2 Chinese-only + 2 English-only = 12 unique filenames.
        assert_eq!(all_prompt_doc_filenames().count(), 12);
        assert_eq!(
            all_filenames_for_key("required"),
            vec!["使用gortex-mcp前必读内容.md", "before-using-gortex-mcp.md"]
        );
        assert_eq!(all_filenames_for_key("search"), vec!["search.md"]);
    }

    #[test]
    fn read_prompt_config_readonly_never_creates_missing_file() {
        let base = std::env::temp_dir().join(format!(
            "gortex_prompt_cfg_readonly_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&base);
        let missing = base.join("config.yaml");
        let (lang, keys) = read_prompt_config_readonly(&missing);
        assert_eq!(lang, PromptLanguage::English);
        assert_eq!(keys.len(), 10);
        assert!(!missing.exists(), "read-only loader must not create config.yaml");

        fs::create_dir_all(&base).unwrap();
        let cfg_file = base.join("config.yaml");
        fs::write(
            &cfg_file,
            "gortex_prompt_language: zh\ngortex_prompt_doc_switches:\n  other.md: false\n  search.md: true\n",
        )
        .unwrap();
        let (lang2, keys2) = read_prompt_config_readonly(&cfg_file);
        assert_eq!(lang2, PromptLanguage::Chinese);
        assert!(!keys2.contains("other"));
        assert!(keys2.contains("search"));
        assert_eq!(keys2.len(), 9);
        let _ = fs::remove_dir_all(&base);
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
    fn chinese_directory_matches_root_mother_files_byte_for_byte() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gortex");
        let chinese = root.join("gortex母本提示词").join("中文");
        for (_, filename, _) in PROMPT_DOC_TABLE {
            let root_bytes = fs::read(root.join(filename)).expect("root mother prompt exists");
            let chinese_bytes = fs::read(chinese.join(filename)).expect("Chinese prompt copy exists");
            assert_eq!(
                root_bytes, chinese_bytes,
                "Chinese copy diverged byte-for-byte for {filename}"
            );
        }
    }

    #[test]
    fn english_documents_are_clean_lf_utf8_with_balanced_markdown() {
        for (key, bytes) in embedded_prompt_docs_for_language(PromptLanguage::English) {
            let text = String::from_utf8(bytes).expect("English prompt is UTF-8");
            assert!(
                !text.contains('\r'),
                "English prompt {key} should use LF line endings"
            );
            assert!(
                text.ends_with('\n'),
                "English prompt {key} must end with a trailing newline"
            );
            assert!(!text.contains("使用gortex-mcp前必读内容.md"));
            assert!(!text.contains("其他.md"));
            if let Some(ch) = contains_cjk_or_fullwidth(&text) {
                panic!("English prompt {key} still contains CJK/fullwidth char {ch:?}");
            }
            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                let backticks = line.matches('`').count();
                assert_eq!(
                    backticks % 2,
                    0,
                    "Unbalanced backticks in English prompt {key} line {line_no}: {line}"
                );
                // Strip inline code spans and JSON string globs (e.g. `"glob":"**/*.rs"`) before counting Markdown `**`.
                let mut prose = String::new();
                let mut parts_for_bold = line.split('`');
                while let Some(outside) = parts_for_bold.next() {
                    prose.push_str(&outside.replace("\"**/", "\""));
                    let _ = parts_for_bold.next();
                }
                let bold_markers = prose.matches("**").count();
                assert_eq!(
                    bold_markers % 2,
                    0,
                    "Unbalanced bold markers (**) in English prompt {key} line {line_no}: {line}"
                );
                // Guard against unclosed `"key` tokens like `"max_lines` inside backticks.
                let mut parts = line.split('`');
                let _ = parts.next();
                while let Some(code_span) = parts.next() {
                    let _ = parts.next();
                    if code_span.starts_with('"')
                        && !code_span.contains(' ')
                        && !code_span.contains(':')
                        && !code_span.contains(',')
                        && !code_span.contains('{')
                    {
                        assert!(
                            code_span.len() > 1 && code_span.ends_with('"'),
                            "Unclosed quote in code span `{code_span}` in English prompt {key} line {line_no}"
                        );
                    }
                }
            }
        }
    }
}
