// Settings tab "Data": export/import the full `RyzaSaveBundle` as a `.json`
// file, inspect and clear the on-device TTS voice cache (in KB/MB/GB), and
// factory-reset all data behind a destructive confirmation.
import { Clipboard, Picker, platform, signal, Text, View } from 'nsh';
import { FileDialog } from 'nsh/desktop';
import { RyzaCore, RyzaSettings } from 'core';
import { t } from '../../i18n';
import { confirmDialog } from '../../state/confirm';
import { toast } from '../../state/toast';
import { Button, Icon } from '../../ui';
import { Section } from '../ViewPanel';
import { SettingsTabLayout } from './Field';
import type { SettingsTabProps } from './types';

/** Save bundles are capped at 64 MB when picked. */
const MAX_BUNDLE_BYTES = 64 * 1024 * 1024;
const KIB = 1024;
const MIB = KIB * 1024;
const GIB = MIB * 1024;

/** Formats a byte count using KB, MB, or GB (never raw bytes). */
function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 KB';
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(2)} GB`;
  if (bytes >= MIB) {
    const mb = bytes / MIB;
    return `${mb.toFixed(mb >= 100 ? 0 : 1)} MB`;
  }
  const kb = Math.max(0.1, bytes / KIB);
  return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
}

function bundleFileName(): string {
  const now = new Date();
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, '0');
  const d = String(now.getDate()).padStart(2, '0');
  return `ryza-save-${y}-${m}-${d}.json`;
}

function fileNameOf(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export function DataTab(props: SettingsTabProps) {
  const lastFile = signal('');
  const exporting = signal(false);
  const importing = signal(false);
  const resetting = signal(false);
  const cacheBusy = signal(false);
  const entryCount = signal(0);
  const totalBytes = signal(0);

  const refreshStats = async (): Promise<void> => {
    const next = await RyzaSettings.ttsCacheStats();
    entryCount.set(next.entryCount);
    totalBytes.set(next.totalBytes);
  };
  void refreshStats().catch((error: unknown) => toast.error(String(error)));

  const exportBundle = () => {
    if (exporting()) return;
    exporting.set(true);
    const run = async (): Promise<void> => {
      if (!platform.desktop) {
        const json = await RyzaCore.saveBundleJson();
        await Clipboard.writeText(json);
        toast.show(t('settings.data_exported_clipboard'));
        return;
      }
      const path = await FileDialog.saveFile({
        fileName: bundleFileName(),
        filters: [{ name: 'JSON', extensions: ['json'] }],
        title: t('settings.data_export'),
      });
      if (!path) return;
      await RyzaCore.saveBundleToFile(path);
      const message = t('settings.data_exported_file', { p0: fileNameOf(path) });
      lastFile.set(message);
      toast.show(message);
    };
    void run()
      .catch((error: unknown) => toast.error(String(error)))
      .finally(() => exporting.set(false));
  };

  const importBundle = () => {
    if (importing()) return;
    importing.set(true);
    const run = async (): Promise<void> => {
      const files = await Picker.pickFiles({
        filters: [{ name: 'Save Bundle', extensions: ['json'] }],
        maxSize: MAX_BUNDLE_BYTES,
      });
      const picked = files[0];
      if (!picked) return;
      if (!picked.file) {
        toast.error(t('settings.data_import_failed', { p0: t('rpg.file_too_large') }));
        return;
      }
      const json = await picked.file.text();
      const confirmed = await confirmDialog.ask({
        title: t('settings.data_import_confirm_title'),
        description: t('settings.data_import_confirm_desc'),
        destructive: true,
      });
      if (!confirmed) return;
      await RyzaCore.loadBundleJson(json);
      const message = t('settings.data_imported_file', { p0: picked.name });
      lastFile.set(message);
      toast.show(message);
      await props.refresh();
    };
    void run()
      .catch((error: unknown) => toast.error(t('settings.data_import_failed', { p0: String(error) })))
      .finally(() => importing.set(false));
  };

  const clearCache = () => {
    if (cacheBusy()) return;
    void confirmDialog
      .ask({
        title: t('settings.data_cache_clear_confirm_title'),
        description: t('settings.data_cache_clear_confirm_desc', {
          p0: entryCount(),
          p1: formatBytes(totalBytes()),
        }),
        confirmText: t('settings.data_cache_clear'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        cacheBusy.set(true);
        void RyzaSettings.clearTtsCache()
          .then((removed) => {
            toast.show(t('settings.data_cache_cleared', { p0: removed }));
            return refreshStats();
          })
          .catch((error: unknown) => toast.error(String(error)))
          .finally(() => cacheBusy.set(false));
      });
  };

  const resetAll = () => {
    if (resetting()) return;
    void confirmDialog
      .ask({
        title: t('settings.data_reset_confirm_title'),
        description: t('settings.data_reset_confirm_desc'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        resetting.set(true);
        void RyzaSettings.resetAllState()
          .then(() => {
            lastFile.set('');
            toast.show(t('settings.data_reset_done'));
            return props.refresh();
          })
          .catch((error: unknown) => toast.error(String(error)))
          .finally(() => resetting.set(false));
      });
  };

  return (
    <SettingsTabLayout testID="settings-tab-panel-data">
      <Section title={t('settings.data_bundle')}>
        <Text class="text-xs text-muted-foreground">{t('settings.data_bundle_hint')}</Text>
        <View class="gap-2">
          <Button
            testID="settings-data-export"
            variant="outline"
            disabled={exporting()}
            onPress={exportBundle}>
            <Icon name="download" size={16} />
            <Text class="text-sm">{t('settings.data_export')}</Text>
          </Button>
          <Button
            testID="settings-data-import"
            variant="outline"
            disabled={importing()}
            onPress={importBundle}>
            <Icon name="upload" size={16} />
            <Text class="text-sm">{t('settings.data_import')}</Text>
          </Button>
        </View>
        <If when={lastFile()}>
          {(message) => (
            <Text testID="settings-data-last-file" class="text-xs text-muted-foreground">
              {message()}
            </Text>
          )}
        </If>
      </Section>

      <Section title={t('settings.data_cache')}>
        <Text class="text-xs text-muted-foreground">{t('settings.data_cache_hint')}</Text>
        <Text testID="settings-data-cache-stats" class="text-sm font-medium text-foreground">
          {t('settings.data_cache_stats', { p0: entryCount(), p1: formatBytes(totalBytes()) })}
        </Text>
        <Button
          testID="settings-data-clear-cache"
          variant="outline"
          disabled={cacheBusy()}
          onPress={clearCache}>
          <Text class="text-sm">{t('settings.data_cache_clear')}</Text>
        </Button>
      </Section>

      <Section title={t('settings.data_danger')}>
        <Button testID="settings-data-reset" variant="destructive" disabled={resetting()} onPress={resetAll}>
          <Text class="text-sm font-medium text-destructive-foreground">{t('settings.data_reset')}</Text>
        </Button>
      </Section>
    </SettingsTabLayout>
  );
}
