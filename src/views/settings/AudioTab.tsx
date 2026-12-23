// Settings tab "Audio": voice-reply master switch and the five 0–100% volume
// sliders. Changes persist immediately through `RyzaSettings.saveAudio` (which
// also applies gains to a live mixer).
import { linkedSignal, Text } from 'nsh';
import { RyzaSettings, type AudioSettingsInput } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Slider, Switch } from '../../ui';
import { Section } from '../ViewPanel';
import { SettingsTabLayout } from './Field';
import type { SettingsTabProps } from './types';

function percent(volume: number): number {
  return Math.round(volume * 100);
}

export function AudioTab(props: SettingsTabProps) {
  const voice = linkedSignal(() => props.form()?.voice ?? true);
  const master = linkedSignal(() => percent(props.form()?.volume ?? 0.9));
  const bgm = linkedSignal(() => percent(props.form()?.bgm ?? 0.55));
  const ambient = linkedSignal(() => percent(props.form()?.ambient ?? 0.45));
  const voiceVolume = linkedSignal(() => percent(props.form()?.voiceVolume ?? 1));
  const se = linkedSignal(() => percent(props.form()?.se ?? 0.85));

  const buildInput = (): AudioSettingsInput => ({
    voice: voice(),
    volume: master() / 100,
    bgm: bgm() / 100,
    ambient: ambient() / 100,
    voiceVolume: voiceVolume() / 100,
    se: se() / 100,
  });

  const persist = () => {
    void RyzaSettings.saveAudio(buildInput()).catch((error: unknown) => {
      toast.error(String(error));
    });
  };

  const save = () => {
    void RyzaSettings.saveAudio(buildInput())
      .then(() => {
        toast.show(t('settings.saved'));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <SettingsTabLayout
      testID="settings-tab-panel-audio"
      footer={
        <Button testID="settings-audio-save" variant="default" onPress={save}>
          <Text class="text-sm font-medium">{t('settings.save')}</Text>
        </Button>
      }>
      <Section title={t('settings.audio_section')}>
        <Switch
          testID="settings-audio-voice"
          label={t('settings.audio_voice_replies')}
          checked={voice()}
          onChange={(checked) => {
            voice.set(checked);
            persist();
          }}
        />
        <Slider
          testID="settings-audio-master"
          label={t('settings.audio_master_volume')}
          value={master()}
          min={0}
          max={100}
          step={1}
          format={(value) => `${Math.round(value)}%`}
          onChange={(value) => {
            master.set(value);
            persist();
          }}
        />
        <Slider
          testID="settings-audio-bgm"
          label={t('settings.audio_bgm')}
          value={bgm()}
          min={0}
          max={100}
          step={1}
          format={(value) => `${Math.round(value)}%`}
          onChange={(value) => {
            bgm.set(value);
            persist();
          }}
        />
        <Slider
          testID="settings-audio-ambient"
          label={t('settings.audio_ambient')}
          value={ambient()}
          min={0}
          max={100}
          step={1}
          format={(value) => `${Math.round(value)}%`}
          onChange={(value) => {
            ambient.set(value);
            persist();
          }}
        />
        <Slider
          testID="settings-audio-voice-volume"
          label={t('settings.audio_voice_volume')}
          value={voiceVolume()}
          min={0}
          max={100}
          step={1}
          format={(value) => `${Math.round(value)}%`}
          onChange={(value) => {
            voiceVolume.set(value);
            persist();
          }}
        />
        <Slider
          testID="settings-audio-se"
          label={t('settings.audio_se')}
          value={se()}
          min={0}
          max={100}
          step={1}
          format={(value) => `${Math.round(value)}%`}
          onChange={(value) => {
            se.set(value);
            persist();
          }}
        />
      </Section>
    </SettingsTabLayout>
  );
}
