// Adventure status (legacy `StatusSheet.svelte`): level, stamina, exp, gold,
// the day and place, the active quest, who Ryza has met, and a shortcut to
// sleep at home. Everything reads Rust-owned signals; the quest line is a
// live query because the board is computed by Rust.
import { Text, View } from 'nsh';
import { RyzaRpg, type QuestBoard } from 'core';
import { t } from '../../i18n';
import { config, game, quests, shell } from '../../state/game-loop';
import { liveQuery } from '../../state/live-query';
import { toast } from '../../state/toast';
import { Button, Icon, Progress } from '../../ui';
import { toastRejection } from '../../views/rpg-text';
import { StaminaAppleRow } from '../StaminaAppleRow';
import { SheetRow } from './SheetRow';

const EMPTY_BOARD: QuestBoard = { chainComplete: false, sailed: false };

export function StatusSheet(props: { onClose: () => void }) {
  const board = liveQuery(
    () => RyzaRpg.questBoard(),
    EMPTY_BOARD,
    () => [quests(), shell().lang]
  );
  const active = () => board.value().main ?? board.value().side;
  const cheat = () => config().cheat;
  const exhausted = () => game().stamina < game().maxStamina;

  const sleep = () => {
    void RyzaRpg.sleepHome()
      .then((result) => {
        toast.show(t('gamecontent.rested_safely_at_home_stamina_fully_restored'));
        toast.show(t('rpg.day_0_begins', { p0: result.day }));
        props.onClose();
      })
      .catch(toastRejection);
  };

  return (
    <View testID="sheet-status" class="gap-3">
      <View class="gap-2 rounded-(--radius) border border-border p-3">
        <SheetRow
          label={t('statussheet.level')}
          value={t('statussheet.lv_0', { p0: game().level })}
          testID="status-level"
        />
        <SheetRow
          label={t('statussheet.stamina')}
          value={cheat() ? '∞' : `${game().stamina}/${game().maxStamina}`}
          testID="status-stamina"
        />
        <View class="flex-row justify-end">
          <StaminaAppleRow fills={game().appleFills} size={22} testID="status-stamina-apples" />
        </View>
        <SheetRow
          label={t('statussheet.exp_progress')}
          value={t('statussheet.0_1_total_2', {
            p0: game().expInto,
            p1: game().expSpan,
            p2: game().expTotal,
          })}
          testID="status-exp"
        />
        <Progress value={game().expInto} max={game().expSpan} testID="status-exp-bar" />
        <SheetRow
          label={t('statussheet.gold')}
          value={cheat() ? '∞' : `${game().money.toLocaleString()} G`}
          testID="status-gold"
        />
      </View>
      <View class="gap-2 rounded-(--radius) border border-border p-3">
        <SheetRow
          label={t('sheet.day_0', { p0: shell().day })}
          value={shell().stageName || t('topbar.hideout')}
          testID="status-stage"
        />
        <SheetRow
          label={t('statussheet.active_quest')}
          value={
            active() ? `${active()?.title} (${active()?.step}/${active()?.need})` : t('statussheet.none')
          }
          testID="status-quest"
        />
        <SheetRow
          label={t('statussheet.people_met')}
          value={`${game().metCharas.length}`}
          testID="status-met"
        />
        <SheetRow
          label={t('statussheet.ship_construction')}
          value={game().sailed ? t('sheet.sailed') : t('sheet.not_sailed')}
          testID="status-sailed"
        />
      </View>
      <If when={exhausted()}>
        <View class="gap-2">
          <Text class="text-xs text-muted-foreground">{t('sheet.rest_here')}</Text>
          <Button testID="status-sleep" variant="secondary" class="w-full" onPress={sleep}>
            <Icon name="bed" size={16} color="secondary-foreground" />
            <Text class="text-sm font-medium">{t('faintoverlay.go_home_and_sleep')}</Text>
          </Button>
        </View>
      </If>
    </View>
  );
}
