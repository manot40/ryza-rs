// Dialogue mode (legacy `ModeSheet.svelte`): the conversation mode, the
// voice/text output style, and where Ryza is with a shortcut to the map.
// Choices persist through `RyzaRpg` and read back from the shell/config signals.
import { Text, View } from "nsh";
import { RyzaRpg } from "core";
import { t } from "../../i18n";
import { setView } from "../../state/views";
import { config, shell } from "../../state/game-loop";
import { Button, Icon, Segmented } from "../../ui";
import { toastRejection } from "../../views/rpg-text";
import { SheetRow } from "./SheetRow";

const MODES = ["chat", "story", "immersive", "asmr"] as const;
export type Mode = (typeof MODES)[number];
type Style = "voice" | "text";

/** Localized conversation-mode label (shared with the dialogue box's mode chip). */
export function modeLabel(mode: Mode): string {
  switch (mode) {
    case "story":
      return t("topbar.story");
    case "immersive":
      return t("topbar.immersive");
    case "asmr":
      return t("sheet.mode_asmr");
    default:
      return t("modesheet.chat");
  }
}

/** Narrows the persisted mode; anything unknown reads as chat, as Rust does. */
export function currentMode(raw: string): Mode {
  return MODES.find((mode) => mode === raw) ?? "chat";
}

export function ModeSheet(props: { onClose: () => void }) {
  const style = (): Style => (config().style === "text" ? "text" : "voice");

  return (
    <View testID="sheet-mode" class="gap-3">
      <View class="gap-1.5">
        <Text class="text-xs font-semibold text-muted-foreground">
          {t("modesheet.mode")}
        </Text>
        <Segmented<Mode>
          testID="mode-options"
          accessibilityLabel={t("modesheet.dialogue_mode")}
          value={currentMode(shell().mode)}
          options={MODES.map((mode) => ({
            value: mode,
            label: modeLabel(mode),
            testID: `mode-${mode}`,
          }))}
          onChange={(mode) => {
            void RyzaRpg.setMode(mode).catch(toastRejection);
          }}
        />
      </View>
      <View class="gap-1.5">
        <Text class="text-xs font-semibold text-muted-foreground">
          {t("modesheet.output_style")}
        </Text>
        <Segmented<Style>
          testID="style-options"
          accessibilityLabel={t("modesheet.output_style")}
          value={style()}
          options={[
            {
              value: "voice",
              label: t("modesheet.voice"),
              testID: "style-voice",
            },
            {
              value: "text",
              label: t("modesheet.text_only"),
              testID: "style-text",
            },
          ]}
          onChange={(next) => {
            void RyzaRpg.setStyle(next).catch(toastRejection);
          }}
        />
      </View>
      <View class="gap-2 border-t border-border pt-3">
        <SheetRow
          label={t("shell.location")}
          value={shell().stageName || t("topbar.hideout")}
          testID="mode-stage"
        />
        <Button
          testID="mode-open-map"
          variant="outline"
          size="sm"
          class="self-end"
          onPress={() => {
            props.onClose();
            setView("world");
          }}
        >
          <Icon name="map" size={14} color="gold" />
          <Text class="text-xs font-medium text-gold">
            {t("modesheet.map")}
          </Text>
        </Button>
      </View>
    </View>
  );
}
