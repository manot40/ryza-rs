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
