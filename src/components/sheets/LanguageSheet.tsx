// Quick language picker (legacy `LanguageSheet.svelte`): the same four
// independent selectors as Settings > Language (UI, recorded voice, Ryza's
// replies, TTS speech). A change saves all four through `RyzaSettings.saveLang`
// and, for the UI language, switches the catalog immediately.
import { Text, View } from "nsh";
import { RyzaSettings } from "core";
import { t, setLocale } from "../../i18n";
import { config, shell } from "../../state/game-loop";
import { toast } from "../../state/toast";
import {
  asOption,
  ChoiceGroup,
  langOptions,
  LLM_LANGS,
  TTS_LANGS,
  UI_LANGS,
  VOICE_LANGS,
  type LlmLang,
  type TtsLang,
  type UiLang,
  type VoiceLang,
} from "../lang-choices";

interface Languages {
  uiLang: UiLang;
  voiceLang: VoiceLang;
  llmLang: LlmLang;
  ttsLang: TtsLang;
}

export function LanguageSheet() {
  const current = (): Languages => ({
    uiLang: asOption(shell().lang, UI_LANGS, "en"),
    voiceLang: asOption(config().voiceLang, VOICE_LANGS, "auto"),
    llmLang: asOption(config().llmLang, LLM_LANGS, "auto"),
    ttsLang: asOption(config().ttsLang, TTS_LANGS, "auto"),
  });
  const options = () => langOptions("lang-sheet");

  // Saves run one after another so two quick taps never write an older
  // selection over a newer one.
  let queue: Promise<void> = Promise.resolve();
  const save = (change: Partial<Languages>) => {
    const next = { ...current(), ...change };
    if (change.uiLang) setLocale(change.uiLang);
    queue = queue
      .catch(() => undefined)
      .then(() => RyzaSettings.saveLang(next))
      .then(() => {
        toast.show(t("settings.lang_saved"));
      })
      .catch((error: unknown) => {
        toast.error(String(error));
      });
  };

  return (
    <View testID="sheet-language" class="gap-3">
      <Text class="text-xs text-muted-foreground">
        {t("settings.lang_hint")}
      </Text>
      <ChoiceGroup<UiLang>
        label={t("settings.lang_ui")}
        value={current().uiLang}
        options={options().ui}
        onChange={(uiLang) => save({ uiLang })}
      />
      <ChoiceGroup<VoiceLang>
        label={t("settings.lang_voice")}
        value={current().voiceLang}
        options={options().voice}
        onChange={(voiceLang) => save({ voiceLang })}
      />
      <ChoiceGroup<LlmLang>
        label={t("settings.lang_llm")}
        value={current().llmLang}
        options={options().llm}
        onChange={(llmLang) => save({ llmLang })}
      />
      <ChoiceGroup<TtsLang>
        label={t("settings.lang_tts")}
        value={current().ttsLang}
        options={options().tts}
        onChange={(ttsLang) => save({ ttsLang })}
      />
    </View>
  );
}
