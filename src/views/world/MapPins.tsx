// Screen-projected, constant-size map pins over `"ryza.worldMap"`.
// Uses the exact same `uvToScreen` math as `world_map.wgsl` so pins stay crisp
// and aligned at every zoom level on both Desktop and Android.
import { cn } from 'cn';
import { effect, Image, signal, Text, View, type Accessor } from 'nsh';
import type { FieldInfo, GuestInfo, StageInfo } from 'core';
import { t } from '../../i18n';
import { Button, Icon } from '../../ui';
import { uvToScreen, type MapCameraState } from './camera';
import { charaIconOf } from './media';

function PortraitCircle(props: { npcId: string; sizeClass: string; borderClass?: string }) {
  const src = signal<string | null>(null);
  effect(() => {
    const id = props.npcId;
    void charaIconOf(id).then((uri) => {
      if (props.npcId === id) src.set(uri);
    });
  });
  return (
    <View
      class={cn(
        'items-center justify-center overflow-hidden rounded-full bg-muted',
        props.sizeClass,
        props.borderClass
      )}>
      <If when={src()} else={<Icon name="users" size={14} color="muted-foreground" />}>
        {(uri) => <Image src={uri()} class="size-full object-cover" />}
      </If>
    </View>
  );
}

const FIELD_BOX_W = 148;
const FIELD_BOX_H = 84;
const STAGE_BOX_W = 160;
const STAGE_BOX_H = 64;
const GUEST_SIZE = 44;

export function stageUv(field: FieldInfo, stage: StageInfo): { u: number; v: number } {
  return {
    u: field.mapX + stage.offsetX * 0.08,
    v: field.mapY + stage.offsetY * 0.08,
  };
}

function guestScreenOffset(index: number, total: number): { dx: number; dy: number } {
  const spread = Math.min(total - 1, 4);
  if (total <= 1) return { dx: 0, dy: 42 };
  const row = Math.floor(index / 4);
  const col = index % 4;
  const colsInRow = Math.min(4, total - row * 4);
  const width = (colsInRow - 1) * 38;
  const x = colsInRow === 1 ? 0 : col * 38 - width / 2;
  const y = 42 + row * 40 + (spread > 3 ? 2 : 0);
  return { dx: x, dy: y };
}

export function AreaFieldPins(props: {
  fields: Accessor<readonly FieldInfo[]>;
  currentStage: Accessor<string>;
  camera: Accessor<MapCameraState>;
  viewport: Accessor<{ width: number; height: number }>;
  onSelectField: (field: FieldInfo) => void;
}) {
  return (
    <View class="absolute inset-0" style={{ pointerEvents: 'box-none' }}>
      <Each of={props.fields()} key={(field) => field.id}>
        {(field) => {
          const isCurrentField = () =>
            field().stages.some((stage) => stage.id === props.currentStage());
          const pos = () =>
            uvToScreen(
              field().mapX,
              field().mapY,
              props.camera(),
              props.viewport().width,
              props.viewport().height
            );
          const nearBottom = () => pos().y > props.viewport().height - 140;
          const guestCount = () => field().guests.length;
          const leadGuest = (): GuestInfo | undefined => field().guests[0];
          const renderLabel = () => (
            <View class="max-w-[138px] flex-row items-center gap-1 rounded-full border border-border/70 bg-popover/90 px-2 py-0.5">
              <Text class="truncate text-[11px] font-semibold text-popover-foreground">
                {field().name}
              </Text>
              <If when={leadGuest()}>
                {(guest) => (
                  <View class="flex-row items-center gap-0.5">
                    <PortraitCircle
                      npcId={guest().id}
                      sizeClass="size-4"
                      borderClass="border border-card"
                    />
                    <If when={guestCount() > 1}>
                      <Text class="text-[10px] font-semibold text-gold">{guestCount()}</Text>
                    </If>
                  </View>
                )}
              </If>
            </View>
          );
          const renderPin = () => (
            <View
              class={cn(
                'size-9 items-center justify-center rounded-full border-2 bg-popover/90',
                isCurrentField() ? 'border-gold' : 'border-foreground/70'
              )}>
              <Icon
                name="map-pin"
                size={18}
                color={isCurrentField() ? 'gold' : 'foreground'}
              />
            </View>
          );
          return (
            <View
              class="absolute items-center justify-center"
              style={{
                left: pos().x - FIELD_BOX_W / 2,
                top: pos().y - FIELD_BOX_H / 2 - (nearBottom() ? 24 : 0),
                width: FIELD_BOX_W,
                height: FIELD_BOX_H,
                pointerEvents: 'box-none',
              }}>
              <If when={isCurrentField()}>
                <View
                  class="mb-0.5 flex-row items-center gap-1 rounded-full border border-gold bg-popover/95 px-2 py-0.5"
                  style={{ pointerEvents: 'none' }}>
                  <PortraitCircle npcId="ryza" sizeClass="size-5" borderClass="border border-gold" />
                  <Text class="text-[10px] font-semibold text-gold">
                    {t('worldmapview.current')}
                  </Text>
                </View>
              </If>
              <Button
                testID={`field-${field().id}`}
                variant="ghost"
                accessibilityLabel={field().name}
                class="h-auto flex-col items-center gap-1 rounded-xl border-0 bg-transparent p-1 hover:bg-transparent active:bg-transparent"
                onPress={() => props.onSelectField(field())}>
                <If
                  when={nearBottom()}
                  else={
                    <View class="items-center gap-1">
                      {renderPin()}
                      {renderLabel()}
                    </View>
                  }>
                  <View class="items-center gap-1">
                    {renderLabel()}
                    {renderPin()}
                  </View>
                </If>
              </Button>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

export function FieldStagePins(props: {
  field: Accessor<FieldInfo>;
  camera: Accessor<MapCameraState>;
  viewport: Accessor<{ width: number; height: number }>;
  disabled: Accessor<boolean>;
  onSelectStage: (stage: StageInfo) => void;
  onSelectGuest: (stageId: string, guestId: string) => void;
}) {
  return (
    <View class="absolute inset-0" style={{ pointerEvents: 'box-none' }}>
      <Each of={props.field().stages} key={(stage) => stage.id}>
        {(stage) => {
          const pos = () => {
            const uv = stageUv(props.field(), stage());
            return uvToScreen(
              uv.u,
              uv.v,
              props.camera(),
              props.viewport().width,
              props.viewport().height
            );
          };
          return (
            <View
              class="absolute"
              style={{
                left: pos().x - STAGE_BOX_W / 2,
                top: pos().y - STAGE_BOX_H / 2,
                width: STAGE_BOX_W,
                height: STAGE_BOX_H,
                pointerEvents: 'box-none',
              }}>
              <View class="flex-1 items-center justify-center" style={{ pointerEvents: 'box-none' }}>
                <Button
                  testID={`stage-${stage().id}`}
                  variant="ghost"
                  disabled={props.disabled()}
                  accessibilityLabel={stage().name}
                  class="h-auto flex-col items-center gap-1 rounded-xl border-0 bg-transparent p-1 hover:bg-transparent active:bg-transparent"
                  onPress={() => props.onSelectStage(stage())}>
                  <View
                    class={cn(
                      'size-9 items-center justify-center rounded-full border-2 bg-popover/95',
                      stage().current ? 'border-gold' : 'border-primary/80'
                    )}>
                    <Icon
                      name={stage().current ? 'map-pin' : 'pin'}
                      size={18}
                      color={stage().current ? 'gold' : 'foreground'}
                    />
                  </View>
                  <View
                    class={cn(
                      'max-w-[152px] flex-row items-center gap-1 rounded-full border px-2 py-0.5',
                      stage().current
                        ? 'border-gold bg-popover/95'
                        : 'border-border/80 bg-popover/90'
                    )}>
                    <Text
                      class={cn(
                        'truncate text-[11px] font-semibold',
                        stage().current ? 'text-gold' : 'text-popover-foreground'
                      )}>
                      {stage().name}
                    </Text>
                    <If when={stage().current}>
                      <Text class="text-[9px] font-semibold text-gold">
                        {t('worldview.here')}
                      </Text>
                    </If>
                  </View>
                </Button>
              </View>
              <Each of={stage().guests} key={(guest) => guest.id}>
                {(guest, index) => {
                  const offset = () => guestScreenOffset(index(), stage().guests.length);
                  return (
                    <Button
                      testID={`guest-${guest().id}`}
                      variant="ghost"
                      disabled={props.disabled()}
                      accessibilityLabel={guest().name}
                      class="absolute size-11 items-center justify-center rounded-full border-0 bg-transparent p-0 hover:bg-transparent active:bg-transparent"
                      style={{
                        left: STAGE_BOX_W / 2 - GUEST_SIZE / 2 + offset().dx,
                        top: STAGE_BOX_H / 2 - GUEST_SIZE / 2 + offset().dy,
                      }}
                      onPress={() => props.onSelectGuest(stage().id, guest().id)}>
                      <PortraitCircle
                        npcId={guest().id}
                        sizeClass="size-9"
                        borderClass="border-2 border-card"
                      />
                    </Button>
                  );
                }}
              </Each>
            </View>
          );
        }}
      </Each>
    </View>
  );
}
