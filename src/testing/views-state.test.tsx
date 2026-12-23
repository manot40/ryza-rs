import { expect, test } from 'nsh/test';
import {
  activeNpc,
  activeSheet,
  activeView,
  closeSheet,
  closeView,
  createPresented,
  openNpcSheet,
  openSheet,
  setView,
  shownView,
  sidebarOpen,
  chatLogOpen,
  hudHidden,
  studioOpen,
  modePopoverOpen,
} from '../state/views';
import {
  clampPan,
  coverSize,
  focusPanBounds,
  focusSpotRadius,
  focusTarget,
  uvToScreen,
} from '../views/world/camera';

function resetViewsState(): void {
  closeView();
  closeSheet();
  sidebarOpen.set(false);
  chatLogOpen.set(false);
  hudHidden.set(false);
  studioOpen.set(false);
  modePopoverOpen.set(false);
}

test('presented_keeps_the_last_kind_shown_after_close', () => {
  const p = createPresented<string>();
  expect(p.active()).toBeNull();
  expect(p.shown()).toBeNull();

  p.open('a');
  expect(p.active()).toBe('a');
  expect(p.shown()).toBe('a');

  p.close();
  expect(p.active()).toBeNull();
  expect(p.shown()).toBe('a');
});

test('set_view_opens_the_sheet_and_closes_the_sidebar', () => {
  resetViewsState();
  sidebarOpen.set(true);
  setView('quest');
  expect(activeView()).toBe('quest');
  expect(shownView()).toBe('quest');
  expect(sidebarOpen()).toBe(false);
});

test('close_view_clears_the_active_view_but_keeps_it_shown', () => {
  resetViewsState();
  setView('world');
  closeView();
  expect(activeView()).toBeNull();
  expect(shownView()).toBe('world');
});

test('open_sheet_closes_the_sidebar_and_keeps_the_view_open', () => {
  resetViewsState();
  setView('world');
  sidebarOpen.set(true);
  openSheet('npc');
  expect(activeSheet()).toBe('npc');
  expect(activeView()).toBe('world');
  expect(sidebarOpen()).toBe(false);
});

test('open_npc_sheet_records_the_focus', () => {
  resetViewsState();
  openNpcSheet('s1', 'n2');
  expect(activeNpc()).toEqual({ stageId: 's1', npcId: 'n2' });
  expect(activeSheet()).toBe('npc');
});

test('open_sheet_for_another_kind_clears_the_npc_focus', () => {
  resetViewsState();
  openNpcSheet('s1', 'n2');
  openSheet('status');
  openSheet('npc');
  expect(activeNpc()).toBe(null);
});

test('world_camera_cover_size_matches_wide_narrow_and_zero', () => {
  const wide = coverSize(1920, 800);
  expect(Math.abs(wide.layerW - 1920)).toBeLessThan(0.01);
  expect(Math.abs(wide.layerH - 1080)).toBeLessThan(0.01);

  const narrow = coverSize(390, 844);
  expect(Math.abs(narrow.layerH - 844)).toBeLessThan(0.01);
  expect(Math.abs(narrow.layerW - (844 * 2048) / 1152)).toBeLessThan(0.01);

  expect(coverSize(0, 0)).toEqual({ layerW: 0, layerH: 0 });
  expect(coverSize(Number.NaN, -1)).toEqual({ layerW: 0, layerH: 0 });
});

test('world_camera_clamp_pan_keeps_plate_attached', () => {
  expect(clampPan(500, 0, 1.0, 1920, 800).panX).toBe(0);
  expect(Math.abs(clampPan(0, 500, 1.0, 1920, 800).panY - 140)).toBeLessThan(0.01);
  expect(clampPan(0, -500, 1.0, 390, 844).panY).toBe(0);
  const zoomed = clampPan(99999, -99999, 3.2, 800, 600);
  const { layerW, layerH } = coverSize(800, 600);
  expect(Math.abs(zoomed.panX - (layerW * 3.2 - 800) / 2)).toBeLessThan(0.01);
  expect(Math.abs(zoomed.panY - -(layerH * 3.2 - 600) / 2)).toBeLessThan(0.01);
});

test('world_camera_focus_target_and_uv_to_screen_are_consistent', () => {
  const target = focusTarget(0.73, 0.9, 2.35, 390, 844);
  expect(target.zoom).toBe(2.35);
  expect(Number.isFinite(target.panX)).toBe(true);
  expect(Number.isFinite(target.panY)).toBe(true);

  const centerTarget = focusTarget(0.5, 0.5, 2.0, 800, 600);
  expect(centerTarget.panX).toBe(0);
  expect(centerTarget.panY).toBe(0);
  expect(uvToScreen(0.5, 0.5, centerTarget, 800, 600)).toEqual({ x: 400, y: 300 });

  const shifted = uvToScreen(0.5, 0.5, { panX: 20, panY: -10, zoom: 2.0 }, 800, 600);
  expect(shifted).toEqual({ x: 420, y: 290 });
});

test('world_camera_focus_pan_bounds_locks_fitting_and_tightly_clamps_clipped_fields', () => {
  const tight = [
    { u: 0.5, v: 0.5 },
    { u: 0.52, v: 0.51 },
  ];
  const wideCam = focusTarget(0.5, 0.5, 2.15, 1280, 800);
  const wideBounds = focusPanBounds(1280, 800, wideCam, tight);
  expect(wideBounds.locked).toBe(true);
  expect(wideBounds.minPanX).toBe(wideBounds.maxPanX);
  expect(wideBounds.minPanY).toBe(wideBounds.maxPanY);

  // Narrow mobile on a single tight stage still stays locked (no map scrolling).
  const phoneTightCam = focusTarget(0.5, 0.5, 2.15, 390, 844);
  const phoneTightBounds = focusPanBounds(390, 844, phoneTightCam, [{ u: 0.5, v: 0.5 }]);
  expect(phoneTightBounds.locked).toBe(true);

  // Narrow mobile on a spread-out field unlocks ONLY enough to reach clipped pins.
  const spread = [
    { u: 0.73 - 0.84 * 0.08, v: 0.9 - 0.25 * 0.08 },
    { u: 0.73 + 0.34 * 0.08, v: 0.9 - 0.15 * 0.08 },
  ];
  const phoneSpreadCam = focusTarget(0.73, 0.9, 2.35, 390, 844);
  const phoneSpreadBounds = focusPanBounds(390, 844, phoneSpreadCam, spread);
  expect(phoneSpreadBounds.locked).toBe(false);

  const { layerW } = coverSize(390, 844);
  const fullPlateMaxPan = (layerW * 2.35 - 390) / 2;
  // Far tighter than full-plate panning!
  expect(phoneSpreadBounds.maxPanX - phoneSpreadBounds.minPanX).toBeLessThan(fullPlateMaxPan * 0.5);
  // Clamping a huge drag never leaves the focused field's bounds.
  expect(phoneSpreadBounds.minPanX).toBeGreaterThan(-fullPlateMaxPan);
  expect(phoneSpreadBounds.maxPanX).toBeLessThanOrEqual(fullPlateMaxPan);
});

test('world_camera_focus_spot_radius_expands_for_wide_stage_clusters', () => {
  expect(focusSpotRadius(0.5, 0.5, [{ u: 0.51, v: 0.5 }])).toBe(0.19);
  const spreadRadius = focusSpotRadius(0.854, 0.647, [
    { u: 0.854 - 1.29 * 0.08, v: 0.647 + 0.33 * 0.08 },
  ]);
  expect(spreadRadius).toBeGreaterThan(0.22);
});
