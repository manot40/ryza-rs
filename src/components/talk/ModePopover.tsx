// The conversation-mode picker in the dialogue box header (replaces the old
// mode sheet): the mode rows and voice/text output-style switch, persisted
// through `RyzaRpg` and read back from the shell/config signals.
import { Text, View } from "nsh";
import { RyzaRpg } from "core";
import { t } from "../../i18n";
import { config, shell } from "../../state/game-loop";
import { modePopoverOpen } from "../../state/views";
import { Button, Icon, Popover, type IconName } from "../../ui";
import { toastRejection } from "../../views/rpg-text";

const MODES = ["chat", "story", "immersive", "asmr"] as const;
export type Mode = (typeof MODES)[number];
type Style = "voice" | "text";

const MODE_ICONS: Record<Mode, IconName> = {
  chat: "message-circle",
  story: "book-open",
  immersive: "sparkles",
  asmr: "headphones",
};

const MODE_DESC: Record<Mode, () => string> = {
  chat: () => t("talk.mode_desc_chat"),
  story: () => t("talk.mode_desc_story"),
  immersive: () => t("talk.mode_desc_immersive"),
  asmr: () => t("talk.mode_desc_asmr"),
};

/** Backdrop blur mapped from the mockup's `backdrop-blur-md`. */
const GLASS = { backdropFilter: "blur(12px)" } as const;

/** Localized conversation-mode label. */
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

/** The conversation-mode picker in the dialogue box header. */
export function ModePopover() {
  const mode = () => currentMode(shell().mode);
  const style = (): Style => (config().style === "text" ? "text" : "voice");
  return (
    <Popover
      open={modePopoverOpen()}
      offset={4}
      align="end"
      placement="top"
      testID="mode-popover"
      trigger={
        <Button
          testID="mode-trigger"
          variant="outline"
          size="sm"
          class="h-7 gap-1 rounded-full border border-white/15 bg-black/65 px-2.5 text-slate-200 hover:bg-black/75 active:bg-black/75"
          style={GLASS}
          accessibilityLabel={t("talk.change_mode")}
        >
          <Icon
            name={MODE_ICONS[mode()]}
            size={14}
            color={modePopoverOpen() ? "gold" : "foreground"}
          />
          <Text class="text-xs font-medium text-slate-200">
            {modeLabel(mode())}
          </Text>
          <View
            class="transition-transform duration-200 ease-out"
            style={{ rotate: modePopoverOpen() ? "180deg" : "0deg" }}
          >
            <Icon name="chevron-down" size={12} color="muted-foreground" />
          </View>
        </Button>
      }
      onOpenChange={(e) => modePopoverOpen.set(e.open)}
    >
      <Text class="px-2 py-1 text-xs font-semibold uppercase tracking-wider text-slate-400">
        {t("talk.mode")}
      </Text>
      {MODES.map((entry) => (
        <Button
          testID={`mode-option-${entry}`}
          variant="ghost"
          selected={mode() === entry}
          class={`h-auto w-full justify-start gap-2 rounded-xl px-2 py-1.5 ${
            mode() === entry
              ? "border border-gold/40 bg-gold/15"
              : "border border-transparent hover:bg-white/10 active:bg-white/10"
          }`}
          onPress={() => {
            void RyzaRpg.setMode(entry).catch(toastRejection);
            modePopoverOpen.set(false);
          }}
        >
          <Icon
            name={MODE_ICONS[entry]}
            size={14}
            color={mode() === entry ? "gold" : "muted-foreground"}
          />
          <View class="min-w-0 flex-1 gap-0.5">
            <Text
              class={`text-xs font-medium ${
                mode() === entry ? "text-gold" : "text-slate-100"
              }`}
            >
              {modeLabel(entry)}
            </Text>
            <Text class="line-clamp-1 text-xs text-slate-400">
              {MODE_DESC[entry]()}
            </Text>
          </View>
          <If when={mode() === entry}>
            <View class="size-1.5 shrink-0 rounded-full bg-gold" />
          </If>
        </Button>
      ))}
      <View class="my-1 h-px bg-white/10" />
      <View class="gap-1 px-1 py-0.5">
        <Text class="text-xs mb-1 font-semibold uppercase tracking-wider text-slate-400">
          {t("modesheet.output_style")}
        </Text>
        <View class="flex-row gap-1">
          <Button
            testID="style-option-voice"
            variant={style() === "voice" ? "default" : "outline"}
            selected={style() === "voice"}
            size="sm"
            class="flex-1"
            onPress={() => {
              void RyzaRpg.setStyle("voice").catch(toastRejection);
            }}
          >
            <Text class="text-xs">{t("modesheet.voice")}</Text>
          </Button>
          <Button
            testID="style-option-text"
            variant={style() === "text" ? "default" : "outline"}
            selected={style() === "text"}
            size="sm"
            class="flex-1"
            onPress={() => {
              void RyzaRpg.setStyle("text").catch(toastRejection);
            }}
          >
            <Text class="text-xs">{t("modesheet.text_only")}</Text>
          </Button>
        </View>
      </View>
    </Popover>
  );
}
