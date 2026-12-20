// Settings tab "Data": export/import the full `RyzaSaveBundle` JSON, inspect
// and clear the on-device TTS voice cache, and factory-reset all data behind a
// destructive confirmation.
import { signal, Text, View } from 'nsh';
import { RyzaCore, RyzaSettings } from 'core';
import { t } from '../../i18n';
import { confirmDialog } from '../../state/confirm';
import { toast } from '../../state/toast';
import { Button, TextField } from '../../ui';
import { Section } from '../ViewPanel';
import { Field } from './Field';
import type { SettingsTabProps } from './types';

export function DataTab(props: SettingsTabProps) {
  const exportJson = signal('');
  const importJson = signal('');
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
    void RyzaCore.saveBundleJson()
      .then((json) => {
        exportJson.set(json);
        toast.show(t('settings.data_exported'));
      })
      .catch((error: unknown) => toast.error(String(error)))
      .finally(() => exporting.set(false));
  };

  const importBundle = () => {
    if (importing()) return;
    const json = importJson().trim();
    if (json.length === 0) return;
    void confirmDialog
      .ask({
        title: t('settings.data_import_confirm_title'),
        description: t('settings.data_import_confirm_desc'),
        destructive: true,
      })
      .then((confirmed) => {
        if (!confirmed) return;
        importing.set(true);
        void RyzaCore.loadBundleJson(json)
          .then(() => {
            importJson.set('');
            toast.show(t('settings.data_imported'));
            return props.refresh();
          })
          .catch((error: unknown) => toast.error(String(error)))
          .finally(() => importing.set(false));
      });
  };

  const clearCache = () => {
    if (cacheBusy()) return;
    cacheBusy.set(true);
    void RyzaSettings.clearTtsCache()
      .then((removed) => {
        toast.show(t('settings.data_cache_cleared', { p0: removed }));
        return refreshStats();
      })
      .catch((error: unknown) => toast.error(String(error)))
      .finally(() => cacheBusy.set(false));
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
            exportJson.set('');
            importJson.set('');
            toast.show(t('settings.data_reset_done'));
            return props.refresh();
          })
          .catch((error: unknown) => toast.error(String(error)))
          .finally(() => resetting.set(false));
      });
  };

  return (
    <View testID="settings-tab-panel-data" class="gap-3">
      <Section title={t('settings.data_bundle')}>
        <Text class="text-xs text-muted-foreground">{t('settings.data_bundle_hint')}</Text>
        <Field label={t('settings.data_export')}>
          <TextField
            testID="settings-data-export-json"
            value={exportJson()}
            placeholder={t('settings.data_export_placeholder')}
            accessibilityLabel={t('settings.data_export')}
            onChange={(value) => exportJson.set(value)}
          />
        </Field>
        <Button testID="settings-data-export" variant="outline" disabled={exporting()} onPress={exportBundle}>
          <Text class="text-sm">{t('settings.data_export')}</Text>
        </Button>
        <Field label={t('settings.data_import_label')}>
          <TextField
            testID="settings-data-import-json"
            value={importJson()}
            placeholder={t('settings.data_import_placeholder')}
            accessibilityLabel={t('settings.data_import_label')}
            onChange={(value) => importJson.set(value)}
          />
        </Field>
        <Button testID="settings-data-import" variant="outline" disabled={importing()} onPress={importBundle}>
          <Text class="text-sm">{t('settings.data_import')}</Text>
        </Button>
      </Section>

      <Section title={t('settings.data_cache')}>
        <Text class="text-xs text-muted-foreground">{t('settings.data_cache_hint')}</Text>
        <Text testID="settings-data-cache-stats" class="text-sm font-medium text-foreground">
          {t('settings.data_cache_stats', { p0: entryCount(), p1: totalBytes() })}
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
    </View>
  );
}
