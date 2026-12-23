// Settings tab "STT": voice input mode, Whisper-compatible endpoint settings,
// VAD auto-send, and a live microphone test.
import { cleanup, linkedSignal, signal, Text } from 'nsh';
import { RyzaAudio, RyzaSettings, type SttSettingsInput } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Segmented } from '../../ui';
import { Section } from '../ViewPanel';
import { ApiKeyField, keyDraft } from './ApiKeyField';
import { SettingsTabLayout, TextSetting, ToggleSetting } from './Field';
import { parseInteger, type SettingsTabProps } from './types';

type SttMode = 'off' | 'on';

export function SttTab(props: SettingsTabProps) {
  const provider = linkedSignal(() => props.form()?.sttProvider ?? 'whisper');
  const baseUrl = linkedSignal(() => props.form()?.sttBaseUrl ?? '');
  const key = keyDraft(props.form, 'hasSttApiKey');
  const model = linkedSignal(() => props.form()?.sttModel ?? 'whisper-1');
  const sttMode = linkedSignal<SttMode>(() => (props.form()?.sttMode === 'on' ? 'on' : 'off'));
  const autoSend = linkedSignal(() => props.form()?.autoSend ?? false);
  const autoSendDelay = linkedSignal(() => String(props.form()?.autoSendDelay ?? 2000));
  const listening = signal(false);

  cleanup(() => {
    if (listening()) RyzaAudio.stopListening();
  });

  const toggleMic = () => {
    if (listening()) {
      RyzaAudio.stopListening();
      listening.set(false);
      toast.show(t('settings.stt_mic_stopped'));
      return;
    }
    toast.show(t('settings.stt_testing_mic'));
    void RyzaAudio.startListening()
      .then(() => {
        listening.set(RyzaAudio.isListening());
      })
      .catch((error: unknown) => {
        const code = String(error);
        listening.set(false);
        if (code.includes('no-stt')) toast.error(t('talk.no_stt'));
        else if (code.includes('mic-denied')) toast.error(t('talk.mic_denied'));
        else if (code.includes('mic-unavailable')) toast.error(t('talk.mic_unavailable'));
        else toast.error(code);
      });
  };

  const save = () => {
    const input: SttSettingsInput = {
      provider: provider().trim() || 'whisper',
      baseUrl: baseUrl().trim(),
      apiKey: key.value(),
      clearApiKey: key.clearing(),
      model: model().trim() || 'whisper-1',
      stt: sttMode(),
      autoSend: autoSend(),
      autoSendDelay: parseInteger(autoSendDelay(), 2000),
      // No switch: nothing reads it yet (the mic is muted while Ryza speaks).
      bargeIn: props.form()?.bargeIn ?? false,
    };
    void RyzaSettings.saveStt(input)
      .then(() => {
        toast.show(t('settings.saved'));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <SettingsTabLayout
      testID="settings-tab-panel-stt"
      footer={
        <>
          <Button testID="settings-stt-test-mic" variant="outline" onPress={toggleMic}>
            <Text class="text-sm">
              {listening() ? t('settings.stt_stop_mic') : t('settings.stt_test_mic')}
            </Text>
          </Button>
          <Button testID="settings-stt-save" variant="default" onPress={save}>
            <Text class="text-sm font-medium">{t('settings.save')}</Text>
          </Button>
        </>
      }>
      <Section title={t('settings.stt_section')}>
        <Text class="text-xs text-muted-foreground">{t('settings.stt_hint')}</Text>
        <Text class="text-xs font-medium text-foreground">{t('settings.stt_mode')}</Text>
        <Segmented<SttMode>
          testID="settings-stt-mode"
          accessibilityLabel={t('settings.stt_mode')}
          value={sttMode()}
          onChange={(value) => sttMode.set(value)}
          options={[
            { value: 'off', label: t('settings.stt_off'), testID: 'settings-stt-mode-off' },
            { value: 'on', label: t('settings.stt_on'), testID: 'settings-stt-mode-on' },
          ]}
        />
        <TextSetting
          testID="settings-stt-base-url"
          label={t('settings.stt_base_url')}
          placeholder="https://api.openai.com/v1"
          draft={baseUrl}
        />
        <ApiKeyField testID="settings-stt-api-key" label={t('settings.stt_api_key')} draft={key} />
        <TextSetting
          testID="settings-stt-model"
          label={t('settings.stt_model')}
          placeholder="whisper-1"
          draft={model}
        />
        <ToggleSetting
          testID="settings-stt-auto-send"
          label={t('settings.stt_auto_send')}
          hint={t('settings.stt_auto_send_hint')}
          checked={autoSend()}
          onChange={(checked) => autoSend.set(checked)}
        />
        <If when={autoSend()}>
          <TextSetting
            testID="settings-stt-auto-send-delay"
            label={t('settings.stt_auto_send_delay')}
            class="w-36"
            draft={autoSendDelay}
          />
        </If>
      </Section>
    </SettingsTabLayout>
  );
}
