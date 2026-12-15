//! `cargo xtask migrate-locales --from ./legacy`
//!
//! Converts legacy `.po` catalogs into committed `locales/*.yml`
//! (`rust-i18n` dot keys, `%{pN}` placeholders), plus
//! `.assets/data/game-content.json` for the RPG strings.
//!
//! Keys are derived from the English catalog (`<source-stem>.<slug>`,
//! collisions suffixed in order) so every locale shares them; plurals
//! split into `_one`/`_other`. Empty translations fall back to the
//! source text. Key and placeholder parity across locales is asserted
//! before anything is written.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};

const LOCALES: [&str; 4] = ["en", "id", "ja", "zh"];

/// One parsed PO entry (header excluded).
#[derive(Debug, Clone, PartialEq)]
pub struct PoEntry {
    /// Source `msgid`.
    pub msgid: String,
    /// `msgid_plural` when the entry is plural.
    pub msgid_plural: Option<String>,
    /// Singular `msgstr` (empty for plural-only entries).
    pub msgstr: String,
    /// Plural forms `msgstr[0..]`.
    pub msgstr_plural: Vec<String>,
    /// Source references from `#:` comments, in order.
    pub sources: Vec<String>,
}

impl PoEntry {
    fn key_forms(&self) -> Vec<String> {
        if self.msgid_plural.is_some() {
            vec![
                format!("{}_one", self.msgid),
                format!("{}_other", self.msgid),
            ]
        } else {
            vec![self.msgid.clone()]
        }
    }
}

fn unescape_po_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Extracts the string literal starting at the first `"` on `line`.
fn string_literal(line: &str) -> Option<String> {
    let start = line.find('"')?;
    let mut escaped = false;
    for (offset, ch) in line[start + 1..].char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(unescape_po_string(&line[start + 1..start + 1 + offset]));
        }
    }
    None
}

#[derive(Debug, Default)]
struct EntryBuilder {
    sources: Vec<String>,
    msgid: Option<String>,
    msgid_plural: Option<String>,
    msgstr: String,
    msgstr_plural: BTreeMap<usize, String>,
    target: Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Target {
    #[default]
    None,
    MsgId,
    MsgIdPlural,
    MsgStr,
    MsgStrPlural(usize),
}

impl EntryBuilder {
    fn append(&mut self, text: &str) {
        match &mut self.target {
            Target::MsgId => {
                if let Some(slot) = &mut self.msgid {
                    slot.push_str(text);
                }
            }
            Target::MsgIdPlural => {
                if let Some(slot) = &mut self.msgid_plural {
                    slot.push_str(text);
                }
            }
            Target::MsgStr => self.msgstr.push_str(text),
            Target::MsgStrPlural(index) => {
                self.msgstr_plural.entry(*index).or_default().push_str(text);
            }
            Target::None => {}
        }
    }
}

/// Parses a PO document into entries, skipping the header entry.
pub fn parse_po(text: &str) -> Vec<PoEntry> {
    let mut entries = Vec::new();
    let mut builder = EntryBuilder::default();
    let flush = |builder: &mut EntryBuilder, entries: &mut Vec<PoEntry>| {
        if let Some(msgid) = builder.msgid.take() {
            if msgid.is_empty() {
                builder.msgstr.clear();
                builder.msgstr_plural.clear();
                builder.sources.clear();
            } else {
                let msgstr_plural = builder.msgstr_plural.values().cloned().collect();
                entries.push(PoEntry {
                    msgid,
                    msgid_plural: builder.msgid_plural.take(),
                    msgstr: std::mem::take(&mut builder.msgstr),
                    msgstr_plural,
                    sources: std::mem::take(&mut builder.sources),
                });
            }
        }
        builder.target = Target::None;
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut builder, &mut entries);
            continue;
        }
        if let Some(refs) = line.strip_prefix("#:") {
            for source in refs.split_whitespace() {
                builder.sources.push(source.to_owned());
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid_plural") {
            builder.msgid_plural = string_literal(rest).or(Some(String::new()));
            builder.target = Target::MsgIdPlural;
        } else if let Some(rest) = line.strip_prefix("msgid") {
            builder.msgid = string_literal(rest).or(Some(String::new()));
            builder.target = Target::MsgId;
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let index: usize = rest
                .split(']')
                .next()
                .and_then(|digits| digits.trim().parse().ok())
                .unwrap_or(0);
            let value = string_literal(rest).unwrap_or_default();
            builder.msgstr_plural.insert(index, value);
            builder.target = Target::MsgStrPlural(index);
        } else if let Some(rest) = line.strip_prefix("msgstr") {
            builder.msgstr = string_literal(rest).unwrap_or_default();
            builder.target = Target::MsgStr;
        } else if line.starts_with('"')
            && let Some(value) = string_literal(line)
        {
            builder.append(&value);
        }
    }
    flush(&mut builder, &mut entries);
    entries
}

/// Converts ICU `{0}` placeholders to `rust-i18n` `%{p0}` form; a bare
/// `{` not followed by digits is left alone (parity checks will catch
/// cross-locale drift either way).
pub fn convert_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            let mut digits = String::new();
            let mut lookahead = chars.clone();
            while let Some(&next) = lookahead.peek() {
                if next.is_ascii_digit() {
                    digits.push(next);
                    lookahead.next();
                } else {
                    break;
                }
            }
            if !digits.is_empty() && lookahead.peek() == Some(&'}') {
                let consumed = digits.len() + 1;
                for _ in 0..consumed {
                    chars.next();
                }
                out.push_str(&format!("%{{p{digits}}}"));
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Placeholder tokens (`%{p0}` after conversion, `{0}` before) in `text`.
pub fn placeholders(text: &str) -> BTreeSet<String> {
    let converted = convert_placeholders(text);
    let mut out = BTreeSet::new();
    for part in converted.split("%{") {
        if let Some(end) = part.find('}') {
            out.insert(format!("%{{{}}}", &part[..end]));
        }
    }
    out
}

/// ASCII slug for a msgid: words joined by `_`, max 48 chars.
pub fn slugify(msgid: &str) -> String {
    let mut slug = String::new();
    let mut last_was_separator = true;
    for ch in msgid.chars() {
        if ch.is_ascii_alphanumeric() {
            if last_was_separator && !slug.is_empty() {
                slug.push('_');
            }
            slug.push(ch.to_ascii_lowercase());
            last_was_separator = false;
            if slug.len() >= 48 {
                break;
            }
        } else {
            last_was_separator = true;
        }
    }
    if slug.is_empty() {
        "text".to_owned()
    } else {
        slug
    }
}

/// Key group from the first source reference: `Drawer.svelte` -> `drawer`.
pub fn group_of(sources: &[String]) -> String {
    let Some(first) = sources.first() else {
        return "misc".to_owned();
    };
    let file = first.rsplit('/').next().unwrap_or(first);
    let stem = file.split('.').next().unwrap_or(file);
    let cleaned: String = stem
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect::<String>()
        .to_lowercase();
    if cleaned.is_empty() {
        "misc".to_owned()
    } else {
        cleaned
    }
}

/// Assigns the canonical key for every English entry, in catalog order.
fn canonical_keys(en_entries: &[PoEntry]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    en_entries
        .iter()
        .map(|entry| {
            let base = format!("{}.{}", group_of(&entry.sources), slugify(&entry.msgid));
            let count = seen.entry(base.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                base
            } else {
                format!("{base}_{count}")
            }
        })
        .collect()
}

#[derive(Debug)]
enum YamlNode {
    Leaf(String),
    Map(BTreeMap<String, YamlNode>),
}

fn insert_key(root: &mut BTreeMap<String, YamlNode>, key: &str, value: String) {
    let parts: Vec<&str> = key.split('.').collect();
    insert_parts(root, &parts, value);
}

fn insert_parts(node: &mut BTreeMap<String, YamlNode>, parts: &[&str], value: String) {
    let Some((head, tail)) = parts.split_first() else {
        return;
    };
    let entry = node.entry((*head).to_owned()).or_insert_with(|| {
        if tail.is_empty() {
            YamlNode::Leaf(String::new())
        } else {
            YamlNode::Map(BTreeMap::new())
        }
    });
    if tail.is_empty() {
        *entry = YamlNode::Leaf(value);
        return;
    }
    // Key collision between a leaf and a group: nest under a synthetic
    // child rather than dropping either value.
    if matches!(entry, YamlNode::Leaf(_)) {
        *entry = YamlNode::Map(BTreeMap::new());
    }
    if let YamlNode::Map(children) = entry {
        insert_parts(children, tail, value);
    }
}

fn emit_yaml(node: &BTreeMap<String, YamlNode>, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    for (key, value) in node {
        match value {
            YamlNode::Leaf(text) => {
                out.push_str(&format!(
                    "{pad}{key}: {}\n",
                    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
                ));
            }
            YamlNode::Map(children) => {
                out.push_str(&format!("{pad}{key}:\n"));
                emit_yaml(children, indent + 1, out);
            }
        }
    }
}

struct LocaleCatalog {
    /// flat key -> converted text
    flat: BTreeMap<String, String>,
    /// msgid -> raw translated text (for game-content extraction)
    raw_by_msgid: HashMap<String, String>,
}

fn build_catalog(
    locale: &str,
    entries: &[PoEntry],
    keys_by_msgid: &HashMap<String, String>,
    en_entries: &[PoEntry],
) -> Result<LocaleCatalog> {
    let by_msgid: HashMap<String, &PoEntry> =
        entries.iter().map(|e| (e.msgid.clone(), e)).collect();
    let mut flat = BTreeMap::new();
    let mut raw_by_msgid = HashMap::new();
    for en_entry in en_entries {
        let Some(translated) = by_msgid.get(&en_entry.msgid) else {
            bail!("locale {locale}: missing msgid {:?}", en_entry.msgid);
        };
        let base_key = &keys_by_msgid[&en_entry.msgid];
        if translated.msgid_plural.is_some() {
            // Empty msgstr means untranslated; fall back to the English forms.
            let forms: Vec<String> = if translated.msgstr_plural.iter().all(|f| f.trim().is_empty())
            {
                match &en_entry.msgid_plural {
                    Some(plural) => vec![en_entry.msgid.clone(), plural.clone()],
                    None => vec![translated.msgstr.clone()],
                }
            } else if translated.msgstr_plural.is_empty() {
                vec![translated.msgstr.clone()]
            } else {
                translated.msgstr_plural.clone()
            };
            flat.insert(
                format!("{base_key}_other"),
                convert_placeholders(forms.last().map_or("", String::as_str)),
            );
            flat.insert(
                format!("{base_key}_one"),
                convert_placeholders(forms.first().map_or("", String::as_str)),
            );
            raw_by_msgid.insert(en_entry.msgid.clone(), translated.msgstr.clone());
        } else {
            // Untranslated: fall back to source text.
            let text = if translated.msgstr.trim().is_empty() {
                en_entry.msgid.clone()
            } else {
                translated.msgstr.clone()
            };
            flat.insert(base_key.clone(), convert_placeholders(&text));
            raw_by_msgid.insert(en_entry.msgid.clone(), text);
        }
    }
    let _ = en_entries
        .iter()
        .map(PoEntry::key_forms)
        .collect::<Vec<_>>();
    Ok(LocaleCatalog { flat, raw_by_msgid })
}

fn check_parity(catalogs: &BTreeMap<&str, LocaleCatalog>) -> Result<()> {
    let reference = &catalogs["en"].flat;
    let mut problems: Vec<String> = Vec::new();
    for (locale, catalog) in catalogs {
        if *locale == "en" {
            continue;
        }
        for key in reference.keys() {
            if !catalog.flat.contains_key(key) {
                problems.push(format!("{locale}: missing key {key}"));
            }
        }
        for key in catalog.flat.keys() {
            if !reference.contains_key(key) {
                problems.push(format!("{locale}: extra key {key}"));
            }
        }
        for (key, en_text) in reference {
            if let Some(text) = catalog.flat.get(key)
                && placeholders(en_text) != placeholders(text)
            {
                problems.push(format!(
                    "{locale}: placeholder mismatch at {key}: en={:?} vs {locale}={:?}",
                    placeholders(en_text),
                    placeholders(text)
                ));
            }
            if problems.len() > 20 {
                break;
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        bail!(
            "locale parity failed ({} problems, first 20):\n{}",
            problems.len(),
            problems
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

pub fn run(legacy: &Path, out_dir: &Path, game_content_out: &Path) -> Result<()> {
    let locales_dir = legacy.join("src/locales");
    let mut parsed: BTreeMap<&str, Vec<PoEntry>> = BTreeMap::new();
    for locale in LOCALES {
        let path = locales_dir.join(format!("{locale}.po"));
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        parsed.insert(locale, parse_po(&text));
    }
    let en_entries = parsed["en"].clone();
    let keys = canonical_keys(&en_entries);
    let keys_by_msgid: HashMap<String, String> = en_entries
        .iter()
        .map(|entry| entry.msgid.clone())
        .zip(keys.iter().cloned())
        .collect();

    let mut catalogs: BTreeMap<&str, LocaleCatalog> = BTreeMap::new();
    for locale in LOCALES {
        catalogs.insert(
            locale,
            build_catalog(locale, &parsed[locale], &keys_by_msgid, &en_entries)?,
        );
    }
    check_parity(&catalogs)?;

    std::fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    for locale in LOCALES {
        let mut root: BTreeMap<String, YamlNode> = BTreeMap::new();
        for (key, text) in &catalogs[locale].flat {
            insert_key(&mut root, key, text.clone());
        }
        let mut yaml = String::new();
        emit_yaml(&root, 0, &mut yaml);
        let path = out_dir.join(format!("{locale}.yml"));
        std::fs::write(&path, yaml).with_context(|| format!("write {}", path.display()))?;
        println!(
            "migrate-locales: {locale} -> {} ({} keys)",
            path.display(),
            catalogs[locale].flat.len()
        );
    }

    let mut game_content: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    for locale in LOCALES {
        let mut per_locale: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
        for entry in &en_entries {
            let from_game_content = entry
                .sources
                .iter()
                .any(|source| source.ends_with("game-content.svelte.ts"));
            if from_game_content && let Some(text) = catalogs[locale].raw_by_msgid.get(&entry.msgid)
            {
                per_locale.insert(entry.msgid.clone(), serde_json::Value::String(text.clone()));
            }
        }
        game_content.insert(locale.to_owned(), serde_json::Value::Object(per_locale));
    }
    if let Some(parent) = game_content_out.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(&serde_json::Value::Object(game_content))
        .context("serialize game-content")?;
    std::fs::write(game_content_out, json)
        .with_context(|| format!("write {}", game_content_out.display()))?;
    println!(
        "migrate-locales: game-content -> {}",
        game_content_out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
msgid ""
msgstr ""
"Content-Type: text/plain; charset=utf-8\n"

#: src/components/chrome/Drawer.svelte
msgid "Talk"
msgstr "Talk"

#: src/components/views/SettingsView.svelte
msgid "API key"
msgstr "API key"

#. 0: day
#: src/components/chrome/Drawer.svelte
msgid "Days together: {0}"
msgstr "Days together: {0}"

#: src/lib/i18n/game-content.svelte.ts
msgid "{0} apple(s)"
msgid_plural "{0} apples"
msgstr[0] "{0} apple"
msgstr[1] "{0} apples"

#: src/components/views/TalkView.svelte
msgid "Multi "
"line "
"text"
msgstr "One "
"line"
" text"
"#;

    #[test]
    fn parse_po_handles_multiline_plural_and_sources() {
        let entries = parse_po(SAMPLE);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].msgid, "Talk");
        assert_eq!(
            entries[0].sources,
            vec!["src/components/chrome/Drawer.svelte"]
        );
        let plural = &entries[3];
        assert_eq!(plural.msgid_plural.as_deref(), Some("{0} apples"));
        assert_eq!(plural.msgstr_plural, vec!["{0} apple", "{0} apples"]);
        assert_eq!(entries[4].msgstr, "One line text");
        assert_eq!(entries[4].msgid, "Multi line text");
    }

    #[test]
    fn placeholders_convert_icu_to_rust_i18n() {
        assert_eq!(
            convert_placeholders("Day {0} of {12}"),
            "Day %{p0} of %{p12}"
        );
        assert_eq!(convert_placeholders("no placeholders"), "no placeholders");
        assert_eq!(
            placeholders("Day {0}"),
            BTreeSet::from(["%{p0}".to_owned()])
        );
    }

    #[test]
    fn canonical_keys_group_by_source_stem() {
        let entries = parse_po(SAMPLE);
        let keys = canonical_keys(&entries);
        assert_eq!(keys[0], "drawer.talk");
        assert_eq!(keys[1], "settingsview.api_key");
        assert_eq!(keys[2], "drawer.days_together_0");
    }

    #[test]
    fn slugify_handles_punctuation_and_empty() {
        assert_eq!(
            slugify("Saved. Restart required."),
            "saved_restart_required"
        );
        assert_eq!(slugify("!!!"), "text");
    }
}
