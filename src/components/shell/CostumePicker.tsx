// The studio dock's costume tab (legacy `SkinView.svelte`): a horizontal run of
// portrait cards for the built-in outfits and the user's imported `.crf`
// outfits, then an import card. Pressing a card equips it through
// `RyzaCore.setSkin`; imported outfits carry a delete button (behind a
// confirmation). Built-in cards show the preview portrait the skin index lists,
// loaded lazily and cached; outfits without one show a placeholder.
import { cn } from 'cn';
import { createMotion, effect, Image, Picker, reduceMotion, signal, Text, untracked, View } from 'nsh';
import { RyzaCore, RyzaRpg } from 'core';
import { RyzaAvatar, type CrfOutfit } from 'avatar';
import { t } from '../../i18n';
import { shell } from '../../state/game-loop';
import { confirmDialog } from '../../state/confirm';
import { liveQuery } from '../../state/live-query';
import { toast } from '../../state/toast';
import { toastRejection } from '../../views/rpg-text';
import { Button, CARD_PICK, Icon, LINE_REVEAL } from '../../ui';
import { HUD_GLASS } from './hud';

/** `.crf` archives are capped at 64 MB natively; larger files are not read. */
const MAX_CRF_BYTES = 64 * 1024 * 1024;

/** One card: a 7:9 portrait over its label. */
const CARD_WIDTH = 'w-[88px]';
const CARD =
  'h-auto w-full flex-col items-stretch justify-start gap-0 overflow-hidden rounded-xl border border-white/15 bg-black/55 p-0 hover:bg-black/70 active:bg-black/70 selected:border-gold selected:bg-black/55';

/** `crf_skn_002_0001` → `Outfit 0001`; other ids as they are. */
function outfitLabel(id: string): string {
  const match = /^crf_skn_\d+_(\d+)$/.exec(id);
  return match ? t('rpg.outfit_0', { p0: match[1] ?? id }) : id;
}

function equip(id: string): void {
  void RyzaCore.setSkin(id)
    .then(() => {
      void RyzaRpg.playSfx('skin_change');
      toast.show(t('rpg.wearing_0', { p0: outfitLabel(id) }));
    })
    .catch(toastRejection);
}

/** Preview data URIs by outfit id: each portrait is read from the asset store once. */
const previews = new Map<string, Promise<string | null>>();
function previewOf(id: string): Promise<string | null> {
  let hit = previews.get(id);
  if (!hit) {
    hit = RyzaRpg.skinPreview(id).catch(() => null);
    previews.set(id, hit);
  }
  return hit;
}

/** The outfit's portrait, or a shirt icon while it loads and when there is none. */
function Portrait(props: { id: string; builtin: boolean }) {
  const src = signal<string | null>(null);
  if (props.builtin) void previewOf(props.id).then((uri) => src.set(uri));
  return (
    <View class="h-28 w-full items-center justify-center bg-white/5">
      <If when={src()} else={<Icon name="shirt" size={22} color="muted-foreground" />}>
        {(uri) => <Image src={uri()} fadeDuration={200} class="size-full object-cover" />}
      </If>
    </View>
  );
}

function OutfitCard(props: {
  id: string;
  label: string;
  /** Built-in outfits only: has a portrait to load. */
  builtin: boolean;
  playable: boolean;
  nsfw: boolean;
  onDelete?: () => void;
}) {
  const equipped = () => shell().skin === props.id;
  /** The card settling and its status line arriving when this outfit becomes the worn one. */
  const pick = createMotion();
  const status = createMotion();
  let seen = false;
  effect(() => {
    const worn = equipped();
    // The first run only records the starting state: a card that is already worn does not animate.
    if (!seen) {
      seen = true;
      return;
    }
    if (!worn || untracked(reduceMotion)) return;
    void pick.play(CARD_PICK);
    void status.play(LINE_REVEAL);
  });
  return (
    <View class={cn('relative shrink-0', CARD_WIDTH)} style={pick.style}>
      <Button
        testID={`outfit-${props.id}`}
        selected={equipped()}
        disabled={!props.playable}
        accessibilityLabel={props.label}
        class={CARD}
        style={HUD_GLASS}
        onPress={() => {
          if (!equipped()) equip(props.id);
        }}>
        <Portrait id={props.id} builtin={props.builtin} />
        <View class="gap-0.5 px-2 py-1.5">
          <Text class={cn('line-clamp-1 text-xs font-semibold', equipped() ? 'text-gold' : 'text-slate-200')}>
            {props.label}
          </Text>
          {/* Always this tall, so the worn card never outgrows the rest. */}
          <View class="h-3.5">
            <If when={equipped() || !props.playable}>
              <Text class="line-clamp-1 text-[10px] text-slate-400" style={status.style}>
                {equipped() ? t('skinview.equipped') : t('skinview.preview_only')}
              </Text>
            </If>
          </View>
        </View>
      </Button>
      <If when={props.nsfw}>
        <View class="pointer-events-none absolute left-1.5 top-1.5 rounded-full bg-black/60 p-1">
          <Icon name="sparkles" size={10} color="ember" />
        </View>
      </If>
      <If when={props.onDelete}>
        {(remove) => (
          <Button
            testID={`delete-crf-${props.id}`}
            size="icon"
            accessibilityLabel={t('rpg.delete')}
            class="absolute right-1 top-1 size-6 border border-white/15 bg-black/60 hover:bg-black/80 active:bg-black/80"
            onPress={remove()}>
            <Icon name="trash" size={12} color="destructive" />
          </Button>
        )}
      </If>
    </View>
  );
}

/** The costume tab's cards, to sit in the dock's horizontal pill scroller. */
export function CostumePicker() {
  const builtin = RyzaRpg.skinCatalog();
  const crfTick = signal(0);
  const imported = liveQuery(
    () => RyzaAvatar.listCrfs(),
    [] as CrfOutfit[],
    () => crfTick()
  );
  const importing = signal(false);

  const importCrf = () => {
    void Picker.pickFiles({
      filters: [{ name: 'Costume', extensions: ['crf', 'zip'] }],
      maxSize: MAX_CRF_BYTES,
    })
      .then(async (files) => {
        const picked = files[0];
        if (!picked) return;
        if (!picked.file) {
          toast.error(t('skinview.import_failed_0', { p0: t('rpg.file_too_large') }));
          return;
        }
        importing.set(true);
        toast.show(t('skinview.importing_costume'));
        const bytes = new Uint8Array(await picked.file.arrayBuffer());
        const outfit = await RyzaAvatar.importCrf(bytes);
        crfTick.update((n) => n + 1);
        toast.show(t('skinview.imported_0', { p0: outfit.id }));
        equip(outfit.id);
      })
      .catch((error: unknown) => toast.error(t('skinview.import_failed_0', { p0: String(error) })))
      .finally(() => importing.set(false));
  };
  const deleteCrf = (outfit: CrfOutfit) => {
    void confirmDialog
      .ask({
        title: t('rpg.delete_outfit_0', { p0: outfit.id }),
        description: t('rpg.delete_outfit_hint'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        const wasEquipped = shell().skin === outfit.id;
        void RyzaAvatar.deleteCrf(outfit.id)
          .then(() => {
            crfTick.update((n) => n + 1);
            if (wasEquipped && builtin[0]) equip(builtin[0].id);
          })
          .catch((error: unknown) => toast.error(String(error)));
      });
  };

  return (
    <>
      <Each of={builtin} key={(skin) => skin.id}>
        {(skin) => (
          <OutfitCard
            id={skin().id}
            label={outfitLabel(skin().id)}
            builtin
            playable={skin().hasSpine}
            nsfw={skin().hasNsfw}
          />
        )}
      </Each>
      <Each of={imported.value()} key={(outfit) => outfit.id}>
        {(outfit) => (
          <OutfitCard
            id={outfit().id}
            label={outfit().id}
            builtin={false}
            playable
            nsfw={false}
            onDelete={() => deleteCrf(outfit())}
          />
        )}
      </Each>
      <Button
        testID="import-crf"
        disabled={importing()}
        accessibilityLabel={t('skinview.import_zip')}
        class={cn(
          'h-28 shrink-0 flex-col gap-1.5 rounded-xl border border-dashed border-white/25 bg-transparent px-2 hover:bg-white/10 active:bg-white/10',
          CARD_WIDTH
        )}
        onPress={importCrf}>
        <Icon name="upload" size={18} color="muted-foreground" />
        <Text class="text-center text-xs font-medium text-slate-300">{t('skinview.import_zip')}</Text>
      </Button>
    </>
  );
}
