// Route `"quest"` (legacy `QuestView.svelte`): the main chain (1-8) and the
// side quest, with progress, rewards and the claim / turn-in actions. Claims
// celebrate with the quest-clear sound, Ryza's "well done", the clear overlay
// and a toast.
import { Text, View, type JSX } from 'nsh';
import { RyzaRpg, type QuestBoard, type QuestInfo } from 'core';
import { t } from '../i18n';
import { config, game, quests, shell } from '../state/game-loop';
import { closeView, setView } from '../state/views';
import { liveQuery } from '../state/live-query';
import { toast } from '../state/toast';
import { Button, Icon } from '../ui';
import { celebrateQuest, toastRejection } from './rpg-text';
import { Section, ViewPanel } from './ViewPanel';

const EMPTY_BOARD: QuestBoard = { chainComplete: false, sailed: false };

function ProgressBar(props: { step: number; need: number; testID?: string }) {
  const percent = () => (props.need > 0 ? Math.min(100, Math.round((props.step / props.need) * 100)) : 0);
  return (
    <View testID={props.testID} class="h-2 w-full overflow-hidden rounded-full bg-muted">
      <View class="h-full rounded-full bg-primary transition-all" style={{ width: `${percent()}%` }} />
    </View>
  );
}

function QuestCard(props: { quest: QuestInfo; onClaim: () => void; children?: JSX.Element }) {
  const quest = () => props.quest;
  return (
    <View testID={`quest-${quest().kind}`} class="gap-2 rounded-(--radius) border border-border p-3">
      <Text class="text-xs font-semibold text-gold">
        {quest().kind === 'main'
          ? t('questview.main_quest_0', { p0: quest().no })
          : t('questview.side_quest')}
      </Text>
      <Text role="header" class="text-base font-semibold text-card-foreground">
        {quest().title}
      </Text>
      <If when={quest().desc}>
        <Text class="text-sm text-muted-foreground">{quest().desc}</Text>
      </If>
      <View class="flex-row items-center gap-2">
        <Icon name="list-checks" size={14} color="muted-foreground" />
        <Text class="flex-1 text-xs text-card-foreground">{quest().goal}</Text>
        <Text testID={`quest-${quest().kind}-progress`} class="text-xs text-muted-foreground">
          {`${quest().step}/${quest().need}`}
        </Text>
      </View>
      <If when={quest().obstacle}>
        <Text testID={`quest-${quest().kind}-obstacle`} class="text-xs text-muted-foreground">
          {`${t('questview.obstacle')} ${quest().obstacle}`}
        </Text>
      </If>
      <ProgressBar step={quest().step} need={quest().need} />
      <View class="flex-row flex-wrap items-center gap-3">
        <Text class="text-xs text-muted-foreground">{t('questview.rewards')}</Text>
        <Text class="text-xs text-leaf">{t('questview.0_exp', { p0: quest().rewardExp })}</Text>
        <Text class="text-xs text-gold">{t('questview.0_g', { p0: quest().rewardMoney })}</Text>
        <Text class="text-xs text-muted-foreground">
          {t('questview.cost_0_stamina', { p0: quest().cost })}
        </Text>
        <If when={quest().goldCost > 0}>
          <Text testID={`quest-${quest().kind}-gold-cost`} class="text-xs text-gold">
            {t('questview.gold_cost_0_g', { p0: quest().goldCost })}
          </Text>
        </If>
      </View>
      <View class="flex-row flex-wrap gap-2">
        <Button
          testID={`claim-${quest().kind}`}
          size="sm"
          variant="default"
          disabled={!quest().ready}
          onPress={props.onClaim}>
          <Icon name="trophy" size={14} color="primary-foreground" />
          <Text class="text-xs">{t('questview.claim_reward_continue')}</Text>
        </Button>
        <If when={!quest().ready && quest().questType === 'explore'}>
          <Button size="sm" variant="outline" onPress={() => setView('world')}>
            <Text class="text-xs">{t('questview.open_world_map')}</Text>
          </Button>
        </If>
        <If when={!quest().ready && quest().questType !== 'explore'}>
          <Button size="sm" variant="outline" onPress={closeView}>
            <Text class="text-xs">{t('questview.ask_ryza')}</Text>
          </Button>
        </If>
        {props.children}
      </View>
    </View>
  );
}

export function QuestView() {
  const board = liveQuery(
    () => RyzaRpg.questBoard(),
    EMPTY_BOARD,
    () => [quests(), game().money, game().sailed, config().cheat, shell().lang]
  );
  const claimMain = () => {
    void RyzaRpg.claimMainQuest().then(celebrateQuest).catch(toastRejection);
  };
  const claimSide = () => {
    void RyzaRpg.claimSideQuest().then(celebrateQuest).catch(toastRejection);
  };
  const reroll = () => {
    void RyzaRpg.rerollSideQuest()
      .then(() => toast.show(t('rpg.new_side_quest_started')))
      .catch(toastRejection);
  };

  return (
    <ViewPanel testID="view-quest" title={t('drawer.quests')}>
      <Section title={t('rpg.main_story')}>
        <If
          when={board.value().main}
          else={
            <Text testID="chain-complete" class="text-sm text-muted-foreground">
              {t('rpg.chain_complete')}
            </Text>
          }>
          {(main) => <QuestCard quest={main()} onClaim={claimMain} />}
        </If>
      </Section>
      <Section title={t('questview.side_quest')}>
        <If
          when={board.value().side}
          else={
            <Button testID="start-side" variant="outline" class="w-full" onPress={reroll}>
              <Icon name="plus" size={14} />
              <Text class="text-sm">{t('rpg.start_side_quest')}</Text>
            </Button>
          }>
          {(side) => (
            <QuestCard quest={side()} onClaim={claimSide}>
              <Button testID="reroll-side" size="sm" variant="ghost" onPress={reroll}>
                <Icon name="shuffle" size={14} color="muted-foreground" />
                <Text class="text-xs">{t('rpg.reroll_side_quest')}</Text>
              </Button>
            </QuestCard>
          )}
        </If>
      </Section>
    </ViewPanel>
  );
}
