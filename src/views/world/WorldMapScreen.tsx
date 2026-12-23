// Pure-APK full-screen interactive world map (`WorldMapScreen`).
// Replaces the drawer-sheet list: renders `"ryza.worldMap"` full-window with
// screen-projected constant-size pins, `AreaBottomSheet`, `FieldSpotlight`
// zoom-in, free travel, and the `_startDiveToStage` fade-to-black transition.
import {
  cleanup,
  createAnimatedValue,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { RyzaRpg, type AreaInfo, type FieldInfo, type StageInfo, type WorldMapInfo } from 'core';
import { t } from '../../i18n';
import { config, game, quests, shell } from '../../state/game-loop';
import { liveQuery } from '../../state/live-query';
import { toast } from '../../state/toast';
import {
  closeView,
  openNpcSheet,
  worldAreaSheetOpen,
  worldBackHandler,
  worldCovers,
} from '../../state/views';
import { HUD_GLASS, SAFE_OFFSET } from '../../components/shell/hud';
import { Button, EASE_REVEAL, Icon } from '../../ui';
import { toastRejection } from '../rpg-text';
import { AreaBottomSheet } from './AreaBottomSheet';
import {
  clampPan,
  createCameraTween,
  DEFAULT_CAMERA,
  focusPanBounds,
  focusSpotRadius,
  focusTarget,
  ZOOM_MAX,
  ZOOM_MIN,
  type FocusPanBounds,
  type MapCameraState,
} from './camera';
import { AreaFieldPins, FieldStagePins, stageUv } from './MapPins';
import { WorldMapStage } from './WorldMapStage';

export const EMPTY_MAP: WorldMapInfo = {
  available: false,
  areas: [],
  currentStage: '',
  currentArea: '',
  sailed: false,
  shipGateStep: 0,
  day: 1,
  travelCost: 0,
  homeStage: '',
};

const OPEN_MS = 280;
const FOCUS_MS = 320;
const ZOOM_OUT_MS = 280;
const RECENTER_MS = 300;
const DIVE_MS = 260;
const REVEAL_FALLBACK_MS = 1500;

export function WorldMapScreen() {
  const map = liveQuery(
    () => RyzaRpg.worldMap().then(centerOnLoad),
    EMPTY_MAP,
    () => [
      shell().stage,
      shell().day,
      shell().tod,
      shell().lang,
      game().sailed,
      quests().chainNo,
      game().metCharas.length,
      config().cheat,
    ]
  );

  const selectedAreaId = signal<string>('');
  const focusedFieldId = signal<string | null>(null);
  const diving = signal(false);
  const camera = signal<MapCameraState>(DEFAULT_CAMERA);
  const viewport = signal({
    width: Math.max(0, windowSize().width),
    height: Math.max(0, windowSize().height),
  });
  let centeredOnOpen = false;
  const revealed = signal(false);
  /** Where the camera settles while the map fades in. */
  let restCamera = DEFAULT_CAMERA;

  const fade = createAnimatedValue(0);
  const tween = createCameraTween((next) => camera.set(next));

  let closed = false;

  // The avatar stage stays visible until the plate is drawn; fading in earlier shows black.
  const reveal = () => {
    if (untracked(revealed)) return;
    revealed.set(true);
    clearTimeout(revealFallback);
    void fade
      .timing(1, {
        duration: untracked(reduceMotion) ? 0 : OPEN_MS,
        easing: EASE_REVEAL,
      })
      .then(() => {
        if (!closed) worldCovers.set(true);
      });
    tween.start(untracked(camera), restCamera, OPEN_MS);
  };
  // `plateReady` never comes without a GPU or when the map query fails.
  const revealFallback = setTimeout(reveal, REVEAL_FALLBACK_MS);

  const centerOnHomeIfReady = (info: WorldMapInfo, width: number, height: number) => {
    if (centeredOnOpen || width <= 0 || height <= 0) return;
    centeredOnOpen = true;
    const homeArea = info.areas.find((a) => a.id === info.currentArea) ?? info.areas[0];
    const homeField = homeArea?.fields.find((f) => f.stages.some((s) => s.id === info.currentStage));
    if (!homeField) return;
    const homePose = (zoom: number): MapCameraState => ({
      ...DEFAULT_CAMERA,
      ...focusTarget(homeField.mapX, homeField.mapY, zoom, width, height),
      spotU: homeField.mapX,
      spotV: homeField.mapY,
    });
    restCamera = homePose(1.0);
    // Gentle zoom-settle open transition aligned from frame 1 (no jump from pan=0).
    camera.set(untracked(revealed) ? restCamera : homePose(1.07));
  };

  /** Places the camera before the loaded map reaches the pins. */
  function centerOnLoad(info: WorldMapInfo): WorldMapInfo {
    const vp = untracked(viewport);
    if (info.available) centerOnHomeIfReady(info, vp.width, vp.height);
    else reveal();
    return info;
  }

  const currentArea = (): AreaInfo | undefined => {
    const info = map.value();
    const chosen = selectedAreaId();
    return (
      info.areas.find((a) => a.id === chosen) ??
      info.areas.find((a) => a.id === info.currentArea) ??
      info.areas[0]
    );
  };

  const areaId = () => currentArea()?.id ?? '';
  const focusedField = (): FieldInfo | undefined => {
    const id = focusedFieldId();
    if (!id) return undefined;
    return currentArea()?.fields.find((f) => f.id === id);
  };

  // Tight pan bounds while focused on a field: locked when every stage fits,
  // otherwise only enough slack to bring clipped stage pins into view.
  const currentFocusBounds = (): FocusPanBounds | null => {
    const field = focusedField();
    if (!field) return null;
    const vp = viewport();
    const uvs = field.stages.map((s) => stageUv(field, s));
    const focusCam = focusTarget(field.mapX, field.mapY, field.focusZoom, vp.width, vp.height);
    return focusPanBounds(vp.width, vp.height, focusCam, uvs);
  };
  const panLocked = (): boolean => currentFocusBounds()?.locked ?? false;
  const zoomLocked = (): boolean => focusedFieldId() !== null;

  // Clamp pan cleanly to plate edges (or tightly to focused-field bounds when focused).
  const applyClamped = (next: MapCameraState) => {
    const vp = viewport();
    const zoom = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, next.zoom));
    const bounds = currentFocusBounds();
    if (bounds) {
      const clampedX = Math.min(bounds.maxPanX, Math.max(bounds.minPanX, next.panX));
      const clampedY = Math.min(bounds.maxPanY, Math.max(bounds.minPanY, next.panY));
      camera.set({ ...next, panX: clampedX, panY: clampedY, zoom });
      return;
    }
    const clamped = clampPan(next.panX, next.panY, zoom, vp.width, vp.height);
    camera.set({ ...next, panX: clamped.panX, panY: clamped.panY, zoom });
  };

  const zoomOut = () => {
    if (diving()) return;
    const cur = untracked(camera);
    const vp = viewport();
    const rest = focusTarget(cur.spotU, cur.spotV, 1.0, vp.width, vp.height);
    focusedFieldId.set(null);
    tween.start(
      cur,
      {
        ...DEFAULT_CAMERA,
        ...rest,
        spotU: cur.spotU,
        spotV: cur.spotV,
        spotRadius: cur.spotRadius,
        spotStrength: 0,
        blackout: 0,
      },
      ZOOM_OUT_MS
    );
  };

  const focusField = (field: FieldInfo) => {
    if (diving()) return;
    const vp = viewport();
    const target = focusTarget(field.mapX, field.mapY, field.focusZoom, vp.width, vp.height);
    const radius = focusSpotRadius(
      field.mapX,
      field.mapY,
      field.stages.map((s) => stageUv(field, s))
    );
    focusedFieldId.set(field.id);
    tween.start(
      untracked(camera),
      {
        panX: target.panX,
        panY: target.panY,
        zoom: target.zoom,
        spotU: field.mapX,
        spotV: field.mapY,
        spotRadius: radius,
        spotStrength: 1,
        blackout: 0,
      },
      FOCUS_MS
    );
  };

  const selectArea = (area: AreaInfo) => {
    if (diving()) return;
    if (area.locked) {
      const step = map.value().shipGateStep;
      toast.error(
        step === 1
          ? t('worldmapview.ship_gate_step1')
          : step === 2
            ? t('worldmapview.ship_gate_step2')
            : t('worldmapview.ship_gate_step3')
      );
      return;
    }
    tween.cancel();
    worldAreaSheetOpen.set(false);
    focusedFieldId.set(null);
    selectedAreaId.set(area.id);
    camera.set(DEFAULT_CAMERA);
  };

  const recenter = () => {
    if (diving()) return;
    const info = map.value();
    const homeArea = info.areas.find((a) => a.current) ?? info.areas[0];
    if (!homeArea) return;
    const homeField = homeArea.fields.find((f) => f.stages.some((s) => s.id === info.currentStage));
    worldAreaSheetOpen.set(false);
    focusedFieldId.set(null);
    selectedAreaId.set(homeArea.id);
    if (!homeField) {
      tween.start(untracked(camera), DEFAULT_CAMERA, RECENTER_MS);
      return;
    }
    const vp = viewport();
    const targetZoom = Math.max(1.4, Math.min(2.0, homeField.focusZoom));
    const target = focusTarget(homeField.mapX, homeField.mapY, targetZoom, vp.width, vp.height);
    tween.start(
      untracked(camera),
      {
        panX: target.panX,
        panY: target.panY,
        zoom: target.zoom,
        spotU: homeField.mapX,
        spotV: homeField.mapY,
        spotRadius: 0.19,
        spotStrength: 0,
        blackout: 0,
      },
      RECENTER_MS
    );
  };

  const startDiveToStage = (stage: StageInfo) => {
    if (diving()) return;
    if (stage.current) {
      closeView();
      return;
    }
    const field = focusedField();
    if (!field) return;
    diving.set(true);
    const vp = viewport();
    const uv = stageUv(field, stage);
    const from = untracked(camera);
    const diveZoom = from.zoom + 0.9;
    const target = focusTarget(uv.u, uv.v, diveZoom, vp.width, vp.height);
    tween.start(
      from,
      {
        panX: target.panX,
        panY: target.panY,
        zoom: target.zoom,
        spotU: uv.u,
        spotV: uv.v,
        spotRadius: from.spotRadius,
        spotStrength: from.spotStrength,
        blackout: 1,
      },
      DIVE_MS,
      () => {
        void RyzaRpg.travelToStage(stage.id)
          .then((result) => {
            toast.show(t('gamecontent.travel_0', { p0: result.stageName }));
            if (result.met.length > 0) {
              toast.show(t('rpg.met_0', { p0: result.met.join(', ') }));
            }
            if (result.questReady) toast.show(t('rpg.quest_goal_reached'));
            closeView();
          })
          .catch((error: unknown) => {
            diving.set(false);
            camera.set({ ...from, blackout: 0 });
            toastRejection(error);
          });
      }
    );
  };

  const zoomBy = (delta: number) => {
    if (diving() || zoomLocked()) return;
    tween.cancel();
    const cur = untracked(camera);
    const nextZoom = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, cur.zoom + delta));
    applyClamped({ ...cur, zoom: nextZoom });
  };

  const panBy = (dx: number, dy: number) => {
    if (diving() || panLocked()) return;
    tween.cancel();
    const cur = untracked(camera);
    applyClamped({ ...cur, panX: cur.panX + dx, panY: cur.panY + dy });
  };

  // Register stacked back handler: ignore while diving → AreaBottomSheet → focused field → close map.
  const handleBack = (): boolean => {
    if (untracked(diving)) return true;
    if (untracked(worldAreaSheetOpen)) {
      worldAreaSheetOpen.set(false);
      return true;
    }
    if (untracked(focusedFieldId) !== null) {
      zoomOut();
      return true;
    }
    return false;
  };
  worldBackHandler.set(handleBack);
  cleanup(() => {
    closed = true;
    worldCovers.set(false);
    revealed.set(true);
    clearTimeout(revealFallback);
    tween.cancel();
    worldAreaSheetOpen.set(false);
    if (untracked(worldBackHandler) === handleBack) {
      worldBackHandler.set(null);
    }
  });

  return (
    <View testID="view-world" class="absolute inset-0">
      <View class="absolute inset-0 bg-background" style={{ opacity: fade }}>
        <WorldMapStage
          areaId={areaId()}
          lowRamTextureCap={config().lowRamTextureCap}
          camera={camera}
          panLocked={panLocked}
          zoomLocked={zoomLocked}
          inputDisabled={diving}
          onPlateReady={reveal}
          onResize={(width, height) => {
            viewport.set({ width, height });
            if (!untracked(diving)) {
              const info = untracked(map.value);
              if (!centeredOnOpen && info.available) {
                centerOnHomeIfReady(info, width, height);
                if (centeredOnOpen) return;
              }
              applyClamped(untracked(camera));
            }
          }}
          onPanDelta={panBy}
          onZoomDelta={zoomBy}
          onTapEmpty={() => {
            if (focusedFieldId() !== null) zoomOut();
          }}
        />

        {/* Pins mount with the reveal, so transparent ones are never focusable. */}
        <If when={revealed() && map.value().available}>
          <If
            when={focusedField()}
            else={
              <AreaFieldPins
                fields={() => currentArea()?.fields ?? []}
                currentStage={() => map.value().currentStage}
                camera={camera}
                viewport={viewport}
                onSelectField={focusField}
              />
            }>
            {(field) => (
              <FieldStagePins
                field={field}
                camera={camera}
                viewport={viewport}
                disabled={diving}
                onSelectStage={startDiveToStage}
                onSelectGuest={(stageId, guestId) => {
                  if (!diving()) openNpcSheet(stageId, guestId);
                }}
              />
            )}
          </If>
        </If>

        <If when={map.loaded() && !map.value().available}>
          <View
            class="absolute inset-0 items-center justify-center px-6"
            style={{ pointerEvents: 'box-none' }}>
            <View class="rounded-xl border border-border bg-popover/90 px-4 py-3">
              <Text testID="world-unavailable" class="text-sm text-popover-foreground">
                {t('rpg.world_unavailable')}
              </Text>
            </View>
          </View>
        </If>

        {/* Top floating bar */}
        <View
          class={`absolute inset-x-0 top-0 flex-row items-center justify-between gap-2 px-3 ${SAFE_OFFSET.TOP}`}
          style={{ pointerEvents: 'box-none' }}>
          <If
            when={focusedField()}
            else={
              <View
                class="flex-row items-center gap-2 rounded-full border border-border/70 bg-popover/85 py-1 pr-3 pl-1"
                style={HUD_GLASS}>
                <Button
                  testID="world-close"
                  size="icon"
                  variant="ghost"
                  disabled={diving()}
                  accessibilityLabel={t('worldview.close_map')}
                  class="size-8 rounded-full"
                  onPress={() => {
                    if (!diving()) closeView();
                  }}>
                  <Icon name="x" size={18} />
                </Button>
                <Text class="max-w-[160px] truncate text-sm font-semibold text-popover-foreground">
                  {currentArea()?.name ?? t('drawer.world_map')}
                </Text>
              </View>
            }>
            {(field) => (
              <View
                class="flex-row items-center gap-2 rounded-full border border-border/70 bg-popover/85 py-1 pr-3 pl-1"
                style={HUD_GLASS}>
                <Button
                  testID="world-field-back"
                  size="icon"
                  variant="ghost"
                  disabled={diving()}
                  accessibilityLabel={t('shell.back')}
                  class="size-8 rounded-full"
                  onPress={zoomOut}>
                  <Icon name="arrow-left" size={18} />
                </Button>
                <Text class="max-w-[180px] truncate text-sm font-semibold text-popover-foreground">
                  {field().name}
                </Text>
              </View>
            )}
          </If>

          <View
            testID="world-current"
            class="flex-row items-center gap-1.5 rounded-full border border-border/70 bg-popover/85 px-3 py-1.5"
            style={HUD_GLASS}>
            <Icon name="map-pin" size={14} color="gold" />
            <Text class="max-w-[180px] truncate text-xs font-medium text-popover-foreground">
              {shell().stageName || shell().stage}
            </Text>
          </View>
        </View>

        {/* Desktop zoom buttons tucked above bottom-right (area overview only) */}
        <If when={platform.os !== 'android' && !zoomLocked()}>
          <View
            class="absolute right-3 bottom-20 gap-1.5 rounded-full border border-border/70 bg-popover/85 p-1"
            style={HUD_GLASS}>
            <Button
              testID="world-zoom-in"
              size="icon"
              variant="ghost"
              disabled={diving()}
              accessibilityLabel={t('worldmapview.zoom_in')}
              class="size-8 rounded-full"
              onPress={() => zoomBy(0.35)}>
              <Icon name="plus" size={16} />
            </Button>
            <Button
              testID="world-zoom-out"
              size="icon"
              variant="ghost"
              disabled={diving()}
              accessibilityLabel={t('worldmapview.zoom_out')}
              class="size-8 rounded-full"
              onPress={() => zoomBy(-0.35)}>
              <Icon name="minus" size={16} />
            </Button>
            <Button
              testID="world-zoom-reset"
              size="icon"
              variant="ghost"
              disabled={diving()}
              accessibilityLabel={t('worldmapview.reset_zoom')}
              class="size-8 rounded-full"
              onPress={() => {
                const field = focusedField();
                if (field) {
                  focusField(field);
                } else {
                  tween.start(untracked(camera), DEFAULT_CAMERA, ZOOM_OUT_MS);
                }
              }}>
              <Icon name="rotate-ccw" size={15} />
            </Button>
          </View>
        </If>

        {/* Bottom floating bar */}
        <View
          class={`absolute inset-x-0 bottom-0 flex-row items-center justify-between gap-2 px-3 ${SAFE_OFFSET.BOTTOM}`}
          style={{ pointerEvents: 'box-none' }}>
          <If when={!focusedField()} else={<View />}>
            <Button
              testID="world-area-picker"
              variant="outline"
              disabled={diving() || !map.value().available}
              accessibilityLabel={t('worldmapview.select_area')}
              class="rounded-full border-border/80 bg-popover/90 px-4"
              style={HUD_GLASS}
              onPress={() => worldAreaSheetOpen.set(true)}>
              <Icon name="map" size={16} color="gold" />
              <Text class="text-sm font-semibold text-popover-foreground">
                {currentArea()?.name ?? t('worldmapview.select_area')}
              </Text>
              <Icon name="chevron-up" size={15} color="muted-foreground" />
            </Button>
          </If>

          <Button
            testID="world-recenter"
            variant="outline"
            disabled={diving() || !map.value().available}
            accessibilityLabel={t('worldmapview.recenter')}
            class="rounded-full border-border/80 bg-popover/90 px-4"
            style={HUD_GLASS}
            onPress={recenter}>
            <Icon name="map-pin" size={15} color="gold" />
            <Text class="text-sm font-semibold text-popover-foreground">{t('worldmapview.current')}</Text>
          </Button>
        </View>

        <AreaBottomSheet
          open={worldAreaSheetOpen()}
          onOpenChange={(open) => {
            if (!diving()) worldAreaSheetOpen.set(open);
          }}
          areas={map.value().areas}
          currentAreaId={areaId()}
          onSelectArea={selectArea}
        />
      </View>
    </View>
  );
}
