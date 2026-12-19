// Route `"skin"` (legacy `SkinView.svelte`): built-in outfits from the skin
// index plus user-imported `.crf` outfits (import via the system file picker,
// delete behind a confirmation), equipping through `RyzaCore.setSkin`, and the
// live alternate-texture toggle. The stage above stays the one `AppShell` owns.
import { Picker, signal, Text, View, type JSX } from "nsh";
import { RyzaCore, RyzaRpg } from "core";
import { RyzaAvatar, type CrfOutfit } from "avatar";
import { t } from "../i18n";
import { shell } from "../state/game-loop";
import { confirmDialog } from "../state/confirm";
import { liveQuery } from "../state/live-query";
import { toast } from "../state/toast";
import { Button, Icon } from "../ui";
import { NsfwSwitch } from "./CharaView";
import { toastRejection } from "./rpg-text";
import { Section, ViewPanel } from "./ViewPanel";

/** `.crf` archives are capped at 64 MB natively; larger files are not read. */
const MAX_CRF_BYTES = 64 * 1024 * 1024;

/** `crf_skn_002_0001` → `Outfit 0001`; other ids as they are. */
function outfitLabel(id: string): string {
  const match = /^crf_skn_\d+_(\d+)$/.exec(id);
  return match ? t("rpg.outfit_0", { p0: match[1] ?? id }) : id;
}

function equip(id: string): void {
  void RyzaCore.setSkin(id)
    .then(() => {
      void RyzaRpg.playSfx("skin_change");
      toast.show(t("rpg.wearing_0", { p0: outfitLabel(id) }));
    })
    .catch(toastRejection);
}

function OutfitCard(props: {
  id: string;
  label: string;
  playable: boolean;
  nsfw: boolean;
  children?: JSX.Element;
}) {
  const equipped = () => shell().skin === props.id;
  return (
    <View
      testID={`outfit-${props.id}`}
      class={`w-[47%] grow gap-1.5 rounded-(--radius) border p-2 ${equipped() ? "border-ring bg-muted" : "border-border"}`}
    >
      <View class="flex-row items-center gap-1">
        <Icon
          name="shirt"
          size={14}
          color={equipped() ? "gold" : "muted-foreground"}
        />
        <Text class="flex-1 text-xs font-semibold text-card-foreground">
          {props.label}
        </Text>
        <If when={props.nsfw}>
          <Icon name="sparkles" size={12} color="ember" />
        </If>
      </View>
      <View class="flex-row items-center gap-1">
        <Button
          testID={`wear-${props.id}`}
          size="sm"
          variant={equipped() ? "ghost" : "default"}
          class="flex-1"
          disabled={equipped() || !props.playable}
          onPress={() => equip(props.id)}
        >
          <Text class="text-xs">
            {equipped()
              ? t("skinview.equipped")
              : props.playable
                ? t("skinview.wear")
                : t("skinview.preview_only")}
          </Text>
        </Button>
        {props.children}
      </View>
    </View>
  );
}

export function SkinView() {
  const builtin = RyzaRpg.skinCatalog();
  const crfTick = signal(0);
  const imported = liveQuery(
    () => RyzaAvatar.listCrfs(),
    [] as CrfOutfit[],
    () => crfTick(),
  );
  const importing = signal(false);

  const importCrf = () => {
    void Picker.pickFiles({
      filters: [{ name: "Costume", extensions: ["crf", "zip"] }],
      maxSize: MAX_CRF_BYTES,
    })
      .then(async (files) => {
        const picked = files[0];
        if (!picked) return;
        if (!picked.file) {
          toast.error(
            t("skinview.import_failed_0", { p0: t("rpg.file_too_large") }),
          );
          return;
        }
        importing.set(true);
        toast.show(t("skinview.importing_costume"));
        const bytes = new Uint8Array(await picked.file.arrayBuffer());
        const outfit = await RyzaAvatar.importCrf(bytes);
        crfTick.update((n) => n + 1);
        toast.show(t("skinview.imported_0", { p0: outfit.id }));
        equip(outfit.id);
      })
      .catch((error: unknown) =>
        toast.error(t("skinview.import_failed_0", { p0: String(error) })),
      )
      .finally(() => importing.set(false));
  };
  const deleteCrf = (outfit: CrfOutfit) => {
    void confirmDialog
      .ask({
        title: t("rpg.delete_outfit_0", { p0: outfit.id }),
        description: t("rpg.delete_outfit_hint"),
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
    <ViewPanel
      testID="view-skin"
      title={t("drawer.costumes")}
      layout="sheet"
      actions={
        <Button
          testID="import-crf"
          size="sm"
          variant="outline"
          disabled={importing()}
          onPress={importCrf}
        >
          <Icon name="upload" size={14} />
          <Text class="text-xs">{t("skinview.import_zip")}</Text>
        </Button>
      }
    >
      <NsfwSwitch testID="skin-nsfw" />
      <Section
        title={t("skinview.0_outfits", {
          p0: builtin.length + imported.value().length,
        })}
      >
        <View class="flex-row flex-wrap gap-2">
          <Each of={builtin} key={(skin) => skin.id}>
            {(skin) => (
              <OutfitCard
                id={skin().id}
                label={outfitLabel(skin().id)}
                playable={skin().hasSpine}
                nsfw={skin().hasNsfw}
              />
            )}
          </Each>
        </View>
      </Section>
      <If when={imported.value().length > 0}>
        <Section title={t("rpg.imported_outfits")} testID="imported-outfits">
          <View class="flex-row flex-wrap gap-2">
            <Each of={imported.value()} key={(outfit) => outfit.id}>
              {(outfit) => (
                <OutfitCard
                  id={outfit().id}
                  label={outfit().id}
                  playable
                  nsfw={false}
                >
                  <Button
                    testID={`delete-crf-${outfit().id}`}
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("rpg.delete")}
                    onPress={() => deleteCrf(outfit())}
                  >
                    <Icon name="trash" size={14} color="destructive" />
                  </Button>
                </OutfitCard>
              )}
            </Each>
          </View>
        </Section>
      </If>
    </ViewPanel>
  );
}
