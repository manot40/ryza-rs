// Settings tab "STT": voice input mode, Whisper-compatible endpoint settings,
// VAD auto-send, barge-in, and a live microphone test.
import { cleanup, linkedSignal, signal, Text, View } from "nsh";
import { RyzaAudio, RyzaSettings, type SttSettingsInput } from "core";
import { t } from "../../i18n";
import { toast } from "../../state/toast";
import { Button, Segmented, Switch, TextField } from "../../ui";
import { Section } from "../ViewPanel";
import { Field } from "./Field";
import { parseInteger, type SettingsTabProps } from "./types";

type SttMode = "off" | "on";

export function SttTab(props: SettingsTabProps) {
  const provider = linkedSignal(() => props.form()?.sttProvider ?? "whisper");
  const baseUrl = linkedSignal(() => props.form()?.sttBaseUrl ?? "");
  const apiKey = linkedSignal<string>(() => {
    props.form();
    return "";
  });
  const clearingKey = linkedSignal(() => {
    props.form();
    return false;
  });
  const model = linkedSignal(() => props.form()?.sttModel ?? "whisper-1");
  const sttMode = linkedSignal<SttMode>(() => (props.form()?.sttMode === "on" ? "on" : "off"));
  const autoSend = linkedSignal(() => props.form()?.autoSend ?? false);
  const autoSendDelay = linkedSignal(() => String(props.form()?.autoSendDelay ?? 2000));
  const bargeIn = linkedSignal(() => props.form()?.bargeIn ?? false);
  const listening = signal(false);

  cleanup(() => {
    if (listening()) RyzaAudio.stopListening();
  });

  const changeApiKey = (value: string) => {
    apiKey.set(value);
    if (value.length > 0) clearingKey.set(false);
  };
  const clearApiKey = () => {
    apiKey.set("");
    clearingKey.set(true);
  };
  const savedKey = () => {
    const snapshot = props.form();
    return (!clearingKey() && snapshot?.hasSttApiKey) ?? false;
  };

  const toggleMic = () => {
    if (listening()) {
      RyzaAudio.stopListening();
      listening.set(false);
      toast.show(t("settings.stt_mic_stopped"));
      return;
    }
    toast.show(t("settings.stt_testing_mic"));
    void RyzaAudio.startListening()
      .then(() => {
        listening.set(RyzaAudio.isListening());
      })
      .catch((error: unknown) => {
        const code = String(error);
        listening.set(false);
        if (code.includes("no-stt")) toast.error(t("talk.no_stt"));
        else if (code.includes("mic-denied")) toast.error(t("talk.mic_denied"));
        else if (code.includes("mic-unavailable")) toast.error(t("talk.mic_unavailable"));
        else toast.error(code);
      });
  };

  const save = () => {
    const input: SttSettingsInput = {
      provider: provider().trim() || "whisper",
      baseUrl: baseUrl().trim(),
      apiKey: apiKey().trim(),
      clearApiKey: clearingKey(),
      model: model().trim() || "whisper-1",
      stt: sttMode(),
      autoSend: autoSend(),
      autoSendDelay: parseInteger(autoSendDelay(), 2000),
      bargeIn: bargeIn(),
    };
    void RyzaSettings.saveStt(input)
      .then(() => {
        toast.show(t("settings.saved"));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <View testID="settings-tab-panel-stt" class="gap-3">
      <Section title={t("settings.stt_section")}>
        <Text class="text-xs text-muted-foreground">{t("settings.stt_hint")}</Text>
        <Text class="text-xs font-medium text-foreground">{t("settings.stt_mode")}</Text>
        <Segmented<SttMode>
          testID="settings-stt-mode"
          accessibilityLabel={t("settings.stt_mode")}
          value={sttMode()}
          onChange={(value) => sttMode.set(value)}
          options={[
            { value: "off", label: t("settings.stt_off"), testID: "settings-stt-mode-off" },
            { value: "on", label: t("settings.stt_on"), testID: "settings-stt-mode-on" },
          ]}
        />
        <Field label={t("settings.stt_base_url")}>
          <TextField
            testID="settings-stt-base-url"
            value={baseUrl()}
            placeholder="https://api.openai.com/v1"
            accessibilityLabel={t("settings.stt_base_url")}
            onChange={(value) => baseUrl.set(value)}
          />
        </Field>
        <View class="gap-1">
          <View class="flex-row items-center gap-2">
            <Text class="text-xs font-medium text-foreground">{t("settings.stt_api_key")}</Text>
            <If when={savedKey()}>
              <Text
                testID="settings-stt-api-key-status"
                class="rounded-full bg-muted px-2 py-0.5 text-xs text-gold"
              >
                {t("settings.api_key_saved")}
              </Text>
            </If>
          </View>
          <View class="flex-row items-center gap-1">
            <TextField
              class="flex-1"
              testID="settings-stt-api-key"
              value={apiKey()}
              placeholder={savedKey() ? t("settings.saved_key_placeholder") : "sk-..."}
              accessibilityLabel={t("settings.stt_api_key")}
              onChange={changeApiKey}
            />
            <Button
              testID="settings-stt-api-key-clear"
              size="sm"
              variant="outline"
              disabled={!savedKey()}
              onPress={clearApiKey}
            >
              <Text class="text-xs">{t("settings.api_key_clear")}</Text>
            </Button>
          </View>
        </View>
        <Field label={t("settings.stt_model")}>
          <TextField
            testID="settings-stt-model"
            value={model()}
            placeholder="whisper-1"
            accessibilityLabel={t("settings.stt_model")}
            onChange={(value) => model.set(value)}
          />
        </Field>
        <Switch
          testID="settings-stt-auto-send"
          label={t("settings.stt_auto_send")}
          checked={autoSend()}
          onChange={(checked) => autoSend.set(checked)}
        />
        <Text class="text-xs text-muted-foreground">{t("settings.stt_auto_send_hint")}</Text>
        <Field label={t("settings.stt_auto_send_delay")}>
          <TextField
            class="w-36"
            testID="settings-stt-auto-send-delay"
            value={autoSendDelay()}
            accessibilityLabel={t("settings.stt_auto_send_delay")}
            onChange={(value) => autoSendDelay.set(value)}
          />
        </Field>
        <Switch
          testID="settings-stt-barge-in"
          label={t("settings.stt_barge_in")}
          checked={bargeIn()}
          onChange={(checked) => bargeIn.set(checked)}
        />
        <Text class="text-xs text-muted-foreground">{t("settings.stt_barge_in_hint")}</Text>
      </Section>

      <View class="flex-row gap-2">
        <Button testID="settings-stt-test-mic" variant="outline" onPress={toggleMic}>
          <Text class="text-sm">
            {listening() ? t("settings.stt_stop_mic") : t("settings.stt_test_mic")}
          </Text>
        </Button>
        <Button testID="settings-stt-save" variant="default" onPress={save}>
          <Text class="text-sm font-medium">{t("settings.save")}</Text>
        </Button>
      </View>
    </View>
  );
}
