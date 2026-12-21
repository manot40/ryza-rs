// Wrapper over `nsh/i18n` (catalogs auto-load from `locales/*.yml`).
// Locale switches also persist via Rust so the choice survives restarts.
import { availableLocales, setLocale, t, type TranslationKey } from 'nsh/i18n';
import { RyzaCore } from 'core';

export { availableLocales, setLocale, t };

/**
 * Switches the UI catalog and persists the choice in Rust-owned state.
 */
export function setUiLocale(lang: string): void {
  setLocale(lang);
  void RyzaCore.setUiLanguage(lang).catch(() => undefined);
}

/**
 * Plural-aware lookup: plurals are stored as `<base>_one` / `<base>_other`.
 */
export function plural(baseKey: string, count: number, params?: Record<string, string | number>): string {
  const key = count === 1 ? `${baseKey}_one` : `${baseKey}_other`;
  return t(key as TranslationKey, params);
}

/**
 * Localized RPG string (item/quest/NPC names) by English source text,
 * backed by `RyzaCore.getGameContent()` over the `gamecontent` section of
 * `locales/*.yml`, falling back to the source text.
 */
export async function gameContent(locale: string, msgid: string): Promise<string> {
  try {
    return await RyzaCore.getGameContent(locale, msgid);
  } catch {
    return msgid;
  }
}
