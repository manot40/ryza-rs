// Shared types and number parsing for the Settings tabs.
import type { Accessor } from 'nsh';
import type { SettingsFormSnapshot } from 'core';

export interface SettingsTabProps {
  /** The latest settings form snapshot (`null` while loading). */
  form: Accessor<SettingsFormSnapshot | null>;
  /** Re-reads the form after a save so drafts reflect persisted values. */
  refresh: () => Promise<void>;
}

export function parseInteger(raw: string, fallback: number): number {
  const value = Number.parseInt(raw.trim(), 10);
  return Number.isFinite(value) ? Math.max(0, value) : fallback;
}

export function parseNumber(raw: string, fallback: number): number {
  const value = Number.parseFloat(raw.trim());
  return Number.isFinite(value) ? value : fallback;
}
