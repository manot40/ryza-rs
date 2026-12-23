// Settings tab "Game": player profile, display/performance (rim, max FPS,
// low-RAM texture cap), and gameplay/cheat knobs.
import { linkedSignal, platform, Text, View } from 'nsh';
import { RyzaSettings, type GameSettingsInput } from 'core';
import { t } from '../../i18n';
import { toast } from '../../state/toast';
import { Button, Segmented, Switch, TextField } from '../../ui';
import { Section } from '../ViewPanel';
import { Field, SettingsTabLayout, ToggleSetting } from './Field';
import { parseInteger, parseNumber, type SettingsTabProps } from './types';

type MaxFps = 'auto' | '60' | '120' | 'native';
type TimeMode = 'real' | 'flow' | 'manual';
type NpcFrequency = 'low' | 'normal' | 'high';

const MAX_FPS: readonly MaxFps[] = ['auto', '60', '120', 'native'];
const TIME_MODES: readonly TimeMode[] = ['real', 'flow', 'manual'];

function asMaxFps(raw: string): MaxFps {
  return MAX_FPS.find((value) => value === raw) ?? 'auto';
}

function asTimeMode(raw: string): TimeMode {
  return TIME_MODES.find((value) => value === raw) ?? 'real';
}

function asNpcFrequency(raw: string): NpcFrequency {
  if (raw === 'low' || raw === 'restrained') return 'low';
  if (raw === 'high' || raw === 'frequent' || raw === 'lively') return 'high';
  return 'normal';
}

export function GameTab(props: SettingsTabProps) {
  const playerName = linkedSignal(() => props.form()?.playerName ?? '');
  const callMe = linkedSignal(() => props.form()?.callMe ?? '');
  const nsfwEnabled = linkedSignal(() => props.form()?.nsfwEnabled ?? false);
  const rim = linkedSignal(() => props.form()?.rim ?? true);
  const maxFps = linkedSignal<MaxFps>(() => asMaxFps(props.form()?.maxFps ?? 'auto'));
  const lowRamCap = linkedSignal(() => props.form()?.lowRamTextureCap ?? false);
  const cheat = linkedSignal(() => props.form()?.cheat ?? false);
  const timeMode = linkedSignal<TimeMode>(() => asTimeMode(props.form()?.timeMode ?? 'real'));
  const flowSpeed = linkedSignal(() => String(props.form()?.flowSpeed ?? 60));
  const npcFrequency = linkedSignal<NpcFrequency>(() =>
    asNpcFrequency(props.form()?.npcFrequency ?? 'normal')
  );
  const textSpeed = linkedSignal(() => String(props.form()?.textSpeed ?? 30));
  const showBubble = linkedSignal(() => props.form()?.showBubble ?? true);
  const showOriginal = linkedSignal(() => props.form()?.showOriginal ?? false);
  const vibration = linkedSignal(() => props.form()?.vibration ?? true);

  const save = () => {
    const input: GameSettingsInput = {
      playerName: playerName().trim(),
      callMe: callMe().trim(),
      nsfwEnabled: nsfwEnabled(),
      rim: rim(),
      maxFps: maxFps(),
      lowRamTextureCap: lowRamCap(),
      textSpeed: parseInteger(textSpeed(), 30),
      vibration: vibration(),
      showBubble: showBubble(),
      showOriginal: showOriginal(),
      npcFrequency: npcFrequency(),
      timeMode: timeMode(),
      flowSpeed: parseNumber(flowSpeed(), 60),
      cheat: cheat(),
    };
    void RyzaSettings.saveGame(input)
      .then(() => {
        toast.show(t('settings.saved'));
        return props.refresh();
      })
      .catch((error: unknown) => toast.error(String(error)));
  };

  return (
    <SettingsTabLayout
      testID="settings-tab-panel-game"
      footer={
        <Button testID="settings-game-save" variant="default" onPress={save}>
          <Text class="text-sm font-medium">{t('settings.save')}</Text>
        </Button>
      }>
      <Section title={t('settings.game_profile')}>
        <Field label={t('settings.game_player_name')}>
          <TextField
            testID="settings-game-player-name"
            value={playerName()}
            placeholder="Kai"
            accessibilityLabel={t('settings.game_player_name')}
            onChange={(value) => playerName.set(value)}
          />
        </Field>
        <Field label={t('settings.game_call_me')}>
          <TextField
            testID="settings-game-call-me"
            value={callMe()}
            placeholder="君"
            accessibilityLabel={t('settings.game_call_me')}
            onChange={(value) => callMe.set(value)}
          />
        </Field>
      </Section>

      <Section title={t('settings.game_display')}>
        <ToggleSetting
          testID="settings-game-rim"
          label={t('settings.game_rim')}
          hint={t('settings.game_rim_hint')}
          checked={rim()}
          onChange={(checked) => rim.set(checked)}
        />
        <View class="gap-1">
          <Text class="text-xs font-medium text-foreground">{t('settings.game_max_fps')}</Text>
          <Segmented<MaxFps>
            testID="settings-game-max-fps"
            accessibilityLabel={t('settings.game_max_fps')}
            value={maxFps()}
            onChange={(value) => maxFps.set(value)}
            options={[
              { value: 'auto', label: t('settings.game_max_fps_auto'), testID: 'settings-game-max-fps-auto' },
              { value: '60', label: t('settings.game_max_fps_60'), testID: 'settings-game-max-fps-60' },
              { value: '120', label: t('settings.game_max_fps_120'), testID: 'settings-game-max-fps-120' },
              {
                value: 'native',
                label: t('settings.game_max_fps_native'),
                testID: 'settings-game-max-fps-native',
              },
            ]}
          />
        </View>
        <If when={platform.os === 'android'}>
          <ToggleSetting
            testID="settings-game-low-ram-cap"
            label={t('settings.game_low_ram_cap')}
            hint={t('settings.game_low_ram_cap_hint')}
            checked={lowRamCap()}
            onChange={(checked) => lowRamCap.set(checked)}
          />
        </If>
      </Section>

      <Section title={t('settings.game_gameplay')}>
        <ToggleSetting
          testID="settings-game-nsfw"
          label={t('settings.game_nsfw')}
          hint={t('settings.game_nsfw_hint')}
          checked={nsfwEnabled()}
          onChange={(checked) => nsfwEnabled.set(checked)}
        />
        <ToggleSetting
          testID="settings-game-cheat"
          label={t('settings.game_cheat')}
          hint={t('settings.game_cheat_hint')}
          checked={cheat()}
          onChange={(checked) => cheat.set(checked)}
        />
        <View class="gap-1">
          <Text class="text-xs font-medium text-foreground">{t('settings.game_time_mode')}</Text>
          <Segmented<TimeMode>
            testID="settings-game-time-mode"
            accessibilityLabel={t('settings.game_time_mode')}
            value={timeMode()}
            onChange={(value) => timeMode.set(value)}
            options={[
              { value: 'real', label: t('settings.game_time_real'), testID: 'settings-game-time-mode-real' },
              { value: 'flow', label: t('settings.game_time_flow'), testID: 'settings-game-time-mode-flow' },
              {
                value: 'manual',
                label: t('settings.game_time_manual'),
                testID: 'settings-game-time-mode-manual',
              },
            ]}
          />
        </View>
        <If when={timeMode() === 'flow'}>
          <Field label={t('settings.game_flow_speed')} hint={t('settings.game_flow_speed_hint')}>
            <TextField
              class="w-36"
              testID="settings-game-flow-speed"
              value={flowSpeed()}
              accessibilityLabel={t('settings.game_flow_speed')}
              onChange={(value) => flowSpeed.set(value)}
            />
          </Field>
        </If>
        <View class="gap-1">
          <Text class="text-xs font-medium text-foreground">{t('settings.game_npc_frequency')}</Text>
          <Segmented<NpcFrequency>
            testID="settings-game-npc-frequency"
            accessibilityLabel={t('settings.game_npc_frequency')}
            value={npcFrequency()}
            onChange={(value) => npcFrequency.set(value)}
            options={[
              { value: 'low', label: t('settings.game_npc_low'), testID: 'settings-game-npc-low' },
              { value: 'normal', label: t('settings.game_npc_normal'), testID: 'settings-game-npc-normal' },
              { value: 'high', label: t('settings.game_npc_high'), testID: 'settings-game-npc-high' },
            ]}
          />
        </View>
        <Field label={t('settings.game_text_speed')}>
          <TextField
            class="w-36"
            testID="settings-game-text-speed"
            value={textSpeed()}
            accessibilityLabel={t('settings.game_text_speed')}
            onChange={(value) => textSpeed.set(value)}
          />
        </Field>
        <Switch
          testID="settings-game-show-bubble"
          label={t('settings.game_show_bubble')}
          checked={showBubble()}
          onChange={(checked) => showBubble.set(checked)}
        />
        <Switch
          testID="settings-game-show-original"
          label={t('settings.game_show_original')}
          checked={showOriginal()}
          onChange={(checked) => showOriginal.set(checked)}
        />
        <Switch
          testID="settings-game-vibration"
          label={t('settings.game_vibration')}
          checked={vibration()}
          onChange={(checked) => vibration.set(checked)}
        />
      </Section>
    </SettingsTabLayout>
  );
}
