// First-run profile wizard (legacy `OnboardingOverlay.svelte`, modernized from
// nine questions to the three Ryza's prompts depend on): the player's name,
// what Ryza calls them, and their interests. Finishing saves everything in one
// `RyzaRpg.completeOnboarding` call; Skip marks onboarding done without saving.
import { signal, Text, View } from "nsh";
import { RyzaRpg } from "core";
import { t } from "../../i18n";
import { closeOverlay } from "../../state/views";
import { toast } from "../../state/toast";
import { Button, TextField } from "../../ui";
import { toastRejection } from "../../views/rpg-text";
import { OverlayFrame } from "./OverlayFrame";

const STEPS = 3;

export function OnboardingOverlay() {
  const step = signal(0);
  const name = signal("");
  const callMe = signal("");
  const interests = signal("");
  const busy = signal(false);
  const last = () => step() === STEPS - 1;

  const finish = () => {
    if (busy()) return;
    busy.set(true);
    const player = name().trim();
    void RyzaRpg.completeOnboarding({
      name: player,
      callMe: callMe(),
      interests: interests(),
    })
      .then(() => {
        toast.show(t("overlay.welcome_0", { p0: player }));
        closeOverlay();
      })
      .catch(toastRejection)
      .finally(() => busy.set(false));
  };
  const next = () => {
    if (step() === 0 && name().trim() === "") {
      toast.error(t("overlay.name_required"));
      return;
    }
    if (last()) finish();
    else step.update((value) => value + 1);
  };
  const skip = () => {
    void RyzaRpg.skipOnboarding()
      .then(() => closeOverlay())
      .catch(toastRejection);
  };

  return (
    <OverlayFrame
      testID="overlay-onboarding"
      accessibilityLabel={t("onboardingoverlay.first_let_s_get_to_know_you")}
    >
      <View class="w-full gap-1">
        <Text testID="onboarding-step" class="text-xs text-muted-foreground">
          {t("overlay.step_0_1", { p0: step() + 1, p1: STEPS })}
        </Text>
        <Text
          role="header"
          testID="onboarding-title"
          class="text-lg font-semibold text-gold"
        >
          {step() === 0
            ? t("onboardingoverlay.first_let_s_get_to_know_you")
            : step() === 1
              ? t("overlay.call_me_title")
              : t("onboardingoverlay.hobbies_and_pastimes")}
        </Text>
      </View>
      <View class="w-full gap-2">
        <If when={step() === 0}>
          <Text class="text-xs text-muted-foreground">
            {t(
              "onboardingoverlay.your_name_birthday_and_gender_will_help_ryza_add",
            )}
          </Text>
          <TextField
            testID="onboarding-name"
            value={name()}
            placeholder={t("onboardingoverlay.your_name")}
            accessibilityLabel={t("onboardingoverlay.name")}
            onChange={(value) => name.set(value)}
            onSubmit={next}
          />
        </If>
        <If when={step() === 1}>
          <Text class="text-xs text-muted-foreground">
            {t("overlay.call_me_hint")}
          </Text>
          <TextField
            testID="onboarding-call-me"
            value={callMe()}
            placeholder={name().trim()}
            accessibilityLabel={t("overlay.call_me_label")}
            onChange={(value) => callMe.set(value)}
            onSubmit={next}
          />
        </If>
        <If when={step() === 2}>
          <Text class="text-xs text-muted-foreground">
            {t("onboardingoverlay.what_do_you_enjoy_doing_in_your_free_time")}
          </Text>
          <TextField
            testID="onboarding-interests"
            value={interests()}
            placeholder={t("overlay.interests_placeholder")}
            accessibilityLabel={t("onboardingoverlay.hobbies_and_pastimes")}
            onChange={(value) => interests.set(value)}
            onSubmit={next}
          />
        </If>
      </View>
      <View class="w-full flex-row gap-2">
        <If
          when={step() > 0}
          else={
            <Button
              testID="onboarding-skip"
              variant="outline"
              class="flex-1"
              onPress={skip}
            >
              <Text class="text-sm font-medium">
                {t("onboardingoverlay.skip")}
              </Text>
            </Button>
          }
        >
          <Button
            testID="onboarding-back"
            variant="outline"
            class="flex-1"
            onPress={() => step.update((value) => value - 1)}
          >
            <Text class="text-sm font-medium">{t("overlay.back")}</Text>
          </Button>
        </If>
        <Button
          testID="onboarding-next"
          variant="default"
          class="flex-1"
          disabled={busy()}
          onPress={next}
        >
          <Text class="text-sm font-medium">
            {last()
              ? t("onboardingoverlay.finish")
              : t("onboardingoverlay.next")}
          </Text>
        </Button>
      </View>
    </OverlayFrame>
  );
}
