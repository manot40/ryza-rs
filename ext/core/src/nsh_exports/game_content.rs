//! Localized stage, quest and item names from the `gamecontent` section of
//! the committed `locales/*.yml`.

use std::sync::OnceLock;

/// `msgid` translated into `lang` by `catalog` (`{lang: {msgid: text}}`).
fn catalog_lookup(catalog: &serde_json::Value, lang: &str, msgid: &str) -> Option<String> {
    catalog
        .get(lang)?
        .get(msgid)?
        .as_str()
        .map(ToOwned::to_owned)
}

/// Localized game-content string for `msgid`: `locale`, then English, then
/// the source text itself.
pub(crate) fn localized_game_content(locale: &str, msgid: &str) -> String {
    localize_msgid(game_content_catalog(), locale, msgid)
}

fn localize_msgid(catalog: &serde_json::Value, locale: &str, msgid: &str) -> String {
    catalog_lookup(catalog, locale, msgid)
        .or_else(|| catalog_lookup(catalog, "en", msgid))
        .unwrap_or_else(|| msgid.to_owned())
}

/// Localized display name of a stage given its canonical (Japanese) name.
///
/// The world index names stages in Japanese while the catalog is keyed by
/// English msgid, so the canonical name is mapped back to its msgid through
/// the `ja` entries first. Stages without a catalog entry keep the canonical
/// name.
fn localized_stage_name(catalog: &serde_json::Value, locale: &str, canonical: &str) -> String {
    let msgid = catalog
        .get("ja")
        .and_then(serde_json::Value::as_object)
        .and_then(|entries| {
            entries
                .iter()
                .find(|(_, text)| text.as_str() == Some(canonical))
                .map(|(msgid, _)| msgid.as_str())
        });
    msgid.map_or_else(
        || canonical.to_owned(),
        |msgid| localize_msgid(catalog, locale, msgid),
    )
}

/// Localized display text for a canonical (Japanese) game string (stage,
/// area, quest or item names) in `locale`, else the canonical text.
#[must_use]
pub(crate) fn localize_canonical(locale: &str, canonical: &str) -> String {
    localized_stage_name(game_content_catalog(), locale, canonical)
}

/// `key -> text` entries of a locale YAML's flat `gamecontent:` section, as
/// `cargo xtask migrate-locales` or the formatter writes it (two-space indent,
/// quoted values), without pulling in a YAML dependency.
fn gamecontent_entries(yaml: &str) -> impl Iterator<Item = (&str, String)> {
    yaml.lines()
        .skip_while(|line| line.trim_end() != "gamecontent:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| {
            let (key, value) = line.trim().split_once(": ")?;
            Some((key, unquote(value)?))
        })
}

/// Text of a double-quoted (JSON) or single-quoted (`''` escapes `'`) YAML scalar.
fn unquote(value: &str) -> Option<String> {
    match value.strip_prefix('\'') {
        Some(rest) => Some(rest.strip_suffix('\'')?.replace("''", "'")),
        None => serde_json::from_str(value).ok(),
    }
}

/// `{locale: {english_msgid: text}}` from the committed `locales/*.yml`,
/// keyed by the English text of each shared `gamecontent` key.
fn load_game_content_catalog() -> serde_json::Value {
    const LOCALES: [(&str, &str); 4] = [
        ("en", include_str!("../../../../locales/en.yml")),
        ("id", include_str!("../../../../locales/id.yml")),
        ("ja", include_str!("../../../../locales/ja.yml")),
        ("zh", include_str!("../../../../locales/zh.yml")),
    ];
    let msgids: std::collections::HashMap<&str, String> =
        gamecontent_entries(LOCALES[0].1).collect();
    let catalog = LOCALES
        .iter()
        .map(|&(locale, yaml)| {
            let entries = gamecontent_entries(yaml)
                .filter_map(|(key, text)| {
                    Some((msgids.get(key)?.clone(), serde_json::Value::String(text)))
                })
                .collect();
            (locale.to_owned(), serde_json::Value::Object(entries))
        })
        .collect();
    serde_json::Value::Object(catalog)
}

/// Game-content catalog built once from the committed `locales/*.yml` files.
fn game_content_catalog() -> &'static serde_json::Value {
    static CATALOG: OnceLock<serde_json::Value> = OnceLock::new();
    CATALOG.get_or_init(load_game_content_catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage_catalog() -> serde_json::Value {
        serde_json::json!({
            "en": {"Ryza’s Home": "Ryza’s Home"},
            "id": {"Ryza’s Home": "Rumah Ryza"},
            "ja": {"Ryza’s Home": "ライザの家", "Goat Pasture": "ヤギの放牧地"},
            "zh": {"Ryza’s Home": "莱莎的家"}
        })
    }

    #[test]
    fn every_main_quest_text_localizes_in_every_language() {
        for def in crate::state::quests::CHAIN {
            for text in [def.title, def.desc, def.goal] {
                for locale in ["en", "id", "zh"] {
                    assert_ne!(
                        localize_canonical(locale, text),
                        text,
                        "quest #{} in {locale}",
                        def.no
                    );
                }
            }
        }
    }

    #[test]
    fn stage_name_localizes_the_japanese_canonical_name_per_locale() {
        let catalog = stage_catalog();
        for (locale, expected) in [
            ("en", "Ryza’s Home"),
            ("id", "Rumah Ryza"),
            ("zh", "莱莎的家"),
            ("ja", "ライザの家"),
        ] {
            assert_eq!(
                localized_stage_name(&catalog, locale, "ライザの家"),
                expected,
                "locale {locale}"
            );
        }
    }

    #[test]
    fn stage_name_falls_back_to_english_then_canonical() {
        let catalog = stage_catalog();
        assert_eq!(
            localized_stage_name(&catalog, "zh", "ヤギの放牧地"),
            "Goat Pasture",
            "msgid known only in ja falls back to the English source text"
        );
        assert_eq!(
            localized_stage_name(&catalog, "en", "魔石の灯台"),
            "魔石の灯台",
            "unmapped stage keeps the canonical name"
        );
    }

    #[test]
    fn unquote_reads_both_yaml_quote_styles() {
        assert_eq!(
            unquote("'Ryza''s \"Home\"'").as_deref(),
            Some("Ryza's \"Home\"")
        );
        assert_eq!(
            unquote(r#""Ryza's \"Home\"""#).as_deref(),
            Some("Ryza's \"Home\"")
        );
    }

    #[test]
    fn bundled_locale_catalog_localizes_quests_and_world_names() {
        assert_eq!(
            localize_canonical("en", "まずは会話をしてみよう"),
            "Let’s Talk First"
        );
        assert_eq!(
            localize_canonical("en", "クーケン島周辺地域"),
            "Kurken Island Area"
        );
        assert_eq!(localize_canonical("en", "ライザの家"), "Ryza’s Home");
        assert_eq!(localize_canonical("id", "ライザの家"), "Rumah Ryza");
        assert_eq!(localize_canonical("zh", "ライザの家"), "莱莎的家");
        assert_eq!(localized_game_content("ja", "Ryza’s Home"), "ライザの家");
    }
}
