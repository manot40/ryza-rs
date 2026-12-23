// Pure-APK area selector bottom sheet (`AreaBottomSheet`): 2-column grid of all 5 areas
// with thumbnails, lock scrims, current badge, and up to 5 overlapping NPC portraits.
import { effect, Image, Scroll, signal, Text, View, windowSize } from 'nsh';
import type { AreaInfo } from 'core';
import { t } from '../../i18n';
import { WIDE_BREAKPOINT } from '../../components/shell/layout';
import { TopLayerFx } from '../../components/shell/TopLayer';
import { Button, Icon, Sheet } from '../../ui';
import { areaThumbOf, charaIconOf } from './media';

function AreaThumb(props: { areaId: string }) {
  const src = signal<string | null>(null);
  void areaThumbOf(props.areaId).then((uri) => src.set(uri));
  return (
    <If when={src()} else={<View class="size-full bg-muted" />}>
      {(uri) => <Image src={uri()} class="size-full object-cover" />}
    </If>
  );
}

function MiniGuestAvatar(props: { npcId: string }) {
  const src = signal<string | null>(null);
  effect(() => {
    const id = props.npcId;
    void charaIconOf(id).then((uri) => {
      if (props.npcId === id) src.set(uri);
    });
  });
  return (
    <View class="size-6 overflow-hidden rounded-full border border-card bg-muted">
      <If when={src()}>{(uri) => <Image src={uri()} class="size-full object-cover" />}</If>
    </View>
  );
}

export function AreaBottomSheet(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  areas: readonly AreaInfo[];
  currentAreaId: string;
  onSelectArea: (area: AreaInfo) => void;
}) {
  const wide = () => windowSize().width >= WIDE_BREAKPOINT;

  return (
    <Sheet
      testID="world-area-sheet"
      open={props.open}
      onOpenChange={props.onOpenChange}
      side={wide() ? 'right' : 'bottom'}
      title={t('worldmapview.select_area')}
      popupClass={wide() ? 'w-[400px] max-w-full' : 'max-h-[70%]'}>
      <Scroll class="min-h-0 flex-1">
        <View class="flex-row flex-wrap gap-2.5 pb-2">
          <Each of={props.areas} key={(area) => area.id}>
            {(area) => {
              const selected = () => area().id === props.currentAreaId;
              const guestPreview = () => area().guests.slice(0, 5);
              const extraGuests = () => Math.max(0, area().guests.length - 5);
              return (
                <Button
                  testID={`area-${area().id}`}
                  variant="ghost"
                  selected={selected()}
                  accessibilityLabel={area().name}
                  class="h-auto w-[48%] flex-col items-stretch justify-start gap-0 overflow-hidden rounded-xl border border-border bg-card p-0 selected:border-gold"
                  onPress={() => props.onSelectArea(area())}>
                  <View class="relative h-24 w-full overflow-hidden bg-muted">
                    <AreaThumb areaId={area().id} />
                    <If when={area().locked}>
                      <View class="absolute inset-0 items-center justify-center bg-background/70">
                        <Icon name="lock" size={22} color="muted-foreground" />
                      </View>
                    </If>
                    <If when={area().current}>
                      <View class="absolute top-1.5 right-1.5 rounded-full bg-gold px-2 py-0.5">
                        <Text class="text-[10px] font-semibold text-primary-foreground">
                          {t('worldmapview.current')}
                        </Text>
                      </View>
                    </If>
                    <If when={!area().locked && guestPreview().length > 0}>
                      <View class="absolute bottom-1.5 left-1.5 flex-row items-center -space-x-1.5">
                        <Each of={guestPreview()} key={(g) => g.id}>
                          {(g) => <MiniGuestAvatar npcId={g().id} />}
                        </Each>
                        <If when={extraGuests() > 0}>
                          <View class="h-6 min-w-6 items-center justify-center rounded-full border border-card bg-popover px-1">
                            <Text class="text-[10px] font-semibold text-popover-foreground">
                              +{extraGuests()}
                            </Text>
                          </View>
                        </If>
                      </View>
                    </If>
                  </View>
                  <View class="flex-row items-center justify-between gap-1 px-2.5 py-2">
                    <Text
                      class="flex-1 truncate text-left text-xs font-semibold text-card-foreground">
                      {area().name}
                    </Text>
                    <If when={area().locked}>
                      <Text class="text-[10px] text-muted-foreground">
                        {t('worldmapview.area_locked')}
                      </Text>
                    </If>
                  </View>
                </Button>
              );
            }}
          </Each>
        </View>
      </Scroll>
      <TopLayerFx layer="world-sheet" />
    </Sheet>
  );
}
