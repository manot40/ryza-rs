import { expect, open, test, type App } from 'nsh/test';
import { resolve } from 'path';

type Json = Record<string, any>;

function hasText(app: App, needle: string): boolean {
  return app.texts().some((text) => text.includes(needle));
}

function probe(app: App, prefix: string): Json {
  const line = app.texts().find((text) => text.startsWith(prefix)) ?? '';
  return JSON.parse(line.slice(prefix.length)) as Json;
}

const configOf = (app: App): Json => probe(app, 'config:');
const shellOf = (app: App): Json => probe(app, 'shell:');
const sessionOf = (app: App): Json => probe(app, 'session:');

async function readForm(app: App): Promise<Json> {
  await app.host.send('probe-form-read');
  await app.waitUntil(() => app.texts().some((text) => text.startsWith('form:{')), { timeout: 8000 });
  return probe(app, 'form:');
}

async function openSettings(
  name: string,
  modules?: Record<string, Record<string, {} | null | ((...args: any[]) => unknown)>>
): Promise<App> {
  const app = await open('./settings-harness.tsx', {
    width: 1200,
    height: 1600,
    platform: 'windows',
    host: { params: { dataDir: `.ryza-data/settings-test/${name}` } },
    modules,
  });
  await app.waitFor('text:ready:yes', { timeout: 8000 });
  await app.waitFor('id:view-settings', { timeout: 8000 });
  await app.waitFor('id:settings-tab-llm', { timeout: 8000 });
  return app;
}

async function typeInto(app: App, testID: string, value: string): Promise<void> {
  await app.clear(`id:${testID}`);
  await app.type(`id:${testID}`, value);
}

async function moveSlider(app: App, testID: string, label: string, edge: 'min' | 'max'): Promise<void> {
  const box = app.layout(`id:${testID}`);
  if (!box) throw new Error(`slider ${testID} has no layout`);
  // Drag the thumb by a whole track width to one end (the value clamps).
  const delta = Math.round(edge === 'max' ? box.width + 20 : -(box.width + 20));
  await app.drag(`label:${label}`, { x: delta });
}

test('settings renders all seven tabs and switches between their panels', async () => {
  const app = await openSettings('tabs');
  await app.waitFor('id:view-settings');
  const tabs = [
    ['llm', 'settings-tab-panel-llm'],
    ['tts', 'settings-tab-panel-tts'],
    ['stt', 'settings-tab-panel-stt'],
    ['audio', 'settings-tab-panel-audio'],
    ['game', 'settings-tab-panel-game'],
    ['lang', 'settings-tab-panel-lang'],
    ['data', 'settings-tab-panel-data'],
  ] as const;
  for (const [tab, panel] of tabs) {
    expect(app.shows(`id:settings-tab-${tab}`)).toBe(true);
    await app.press(`id:settings-tab-${tab}`);
    await app.waitFor(`id:${panel}`, { timeout: 8000 });
  }
  expect(app.shows('id:settings-tab-panel-lang')).toBe(false);
});

test('llm tab saves connection fields, preserves a stored key and clears it on request', async () => {
  const app = await openSettings('llm');
  await app.waitFor('id:settings-llm-base-url');

  await typeInto(app, 'settings-llm-base-url', 'http://localhost:11434/v1');
  await typeInto(app, 'settings-llm-model', 'local/llama');
  await typeInto(app, 'settings-llm-api-key', 'sk-test-key');
  await app.press('id:settings-llm-test-connection');
  await app.waitUntil(() => hasText(app, 'LLM connection test succeeded!'), { timeout: 8000 });
  await moveSlider(app, 'settings-llm-temperature', 'Temperature', 'max');
  await app.press('id:settings-llm-save');

  let form = await readForm(app);
  expect(form.baseUrl).toBe('http://localhost:11434/v1');
  expect(form.model).toBe('local/llama');
  expect(form.hasApiKey).toBe(true);
  expect(form.temperature).toBeGreaterThan(1.0);
  expect(form.temperature).toBeLessThanOrEqual(2.0);
  const savedTemperature = form.temperature;

  await app.waitFor('id:settings-llm-api-key-status');
  await typeInto(app, 'settings-llm-model', 'local/other');
  await app.press('id:settings-llm-save');
  form = await readForm(app);
  expect(form.baseUrl).toBe('http://localhost:11434/v1');
  expect(form.model).toBe('local/other');
  expect(form.hasApiKey).toBe(true);
  expect(Math.abs(form.temperature - savedTemperature)).toBeLessThan(0.001);

  expect(form.reasoning).toBe('provider-default');
  expect(form.translatorReasoning).toBe('low');
  await app.press('id:settings-llm-reasoning');
  await app.press('text:High');
  await app.press('id:settings-translator-toggle');
  await app.press('id:settings-translator-reasoning');
  await app.press('text:Medium');
  await app.press('id:settings-llm-api-key-clear');
  await app.press('id:settings-llm-save');
  form = await readForm(app);
  expect(form.reasoning).toBe('high');
  expect(form.translatorReasoning).toBe('medium');
  expect(form.hasApiKey).toBe(false);
  expect(form.model).toBe('local/other');
});

test('tts tab offers the unified providers and voice modes without openai-speech or provider_style', async () => {
  const app = await openSettings('tts');
  await app.press('id:settings-tab-tts');
  await app.waitFor('id:settings-tab-panel-tts', { timeout: 8000 });
  await app.waitFor('id:settings-tts-openai-fields');

  expect(app.shows('id:settings-tts-provider-openai-speech')).toBe(false);
  expect(app.shows('id:settings-tts-provider-style')).toBe(false);
  expect(hasText(app, 'openai-speech')).toBe(false);
  expect(hasText(app, 'Payload Style')).toBe(false);
  await app.waitFor('id:settings-tts-wire-badge');

  await app.press('id:settings-tts-mode-preset');
  await app.waitFor('id:settings-tts-preset-voice');
  await app.press('id:settings-tts-mode-off');
  await app.waitUntil(() => !app.shows('id:settings-tts-preset-voice'));
  await app.press('id:settings-tts-mode-clone');
  await app.waitFor('id:settings-tts-reference');
  await app.press('id:settings-tts-mode-preset');

  const pickProvider = async (label: string) => {
    await app.press('id:settings-tts-provider');
    await app.press(`text:${label}`);
  };
  await pickProvider('Qwen');
  await app.waitFor('id:settings-tts-qwen-fields');
  expect(app.shows('id:settings-tts-openai-fields')).toBe(false);
  await pickProvider('VOICEVOX');
  await app.waitFor('id:settings-tts-voicevox-fields');
  await pickProvider('AivisSpeech');
  await app.waitFor('id:settings-tts-aivis-fields');
  await pickProvider('Fish Audio');
  await app.waitFor('id:settings-tts-fish-fields');
  await pickProvider('OpenAI-compatible');
  await app.waitFor('id:settings-tts-openai-fields');

  await pickProvider('Qwen');
  await app.waitFor('id:settings-tts-qwen-fields');
  await typeInto(app, 'settings-qwen-base-url', 'https://dashscope.example');
  await typeInto(app, 'settings-qwen-api-key', 'sk-qwen-test');
  await app.press('id:settings-tts-save');

  const form = await readForm(app);
  expect(form.ttsProvider).toBe('qwen');
  expect(form.ttsMode).toBe('preset');
  expect(form.ttsQwenBaseUrl).toBe('https://dashscope.example');
  expect(form.hasQwenApiKey).toBe(true);
});

test('fetched models replace the typed model field until the endpoint changes', async () => {
  const app = await openSettings('models');
  await typeInto(app, 'settings-llm-base-url', 'http://localhost:11434/v1');
  await typeInto(app, 'settings-llm-model', 'my-model');
  await app.press('id:settings-llm-fetch-models');
  await app.waitFor('id:settings-llm-models', { timeout: 8000 });
  expect(app.shows('id:settings-llm-model')).toBe(false);
  // The unlisted id is kept rather than swapped for the first listed one.
  expect(hasText(app, 'my-model')).toBe(true);
  await app.press('id:settings-llm-models');
  await app.press('text:sample-b');
  await app.waitUntil(() => !hasText(app, 'my-model'), { timeout: 8000 });

  // The translator's blank endpoint inherits the main one.
  await app.press('id:settings-translator-toggle');
  await app.waitFor('id:settings-translator-model');
  await app.press('id:settings-translator-fetch-models');
  await app.waitFor('id:settings-translator-models', { timeout: 8000 });
  expect(hasText(app, 'Same as main LLM')).toBe(true);
  await app.press('id:settings-translator-models');
  await app.press('text:sample-a');
  await app.press('id:settings-llm-save');
  let form = await readForm(app);
  expect(form.model).toBe('sample-b');
  expect(form.translatorModel).toBe('sample-a');
  expect(form.translatorBaseUrl).toBe('');

  await app.press('id:settings-translator-models');
  await app.press('text:Same as main LLM');
  await app.press('id:settings-llm-save');
  form = await readForm(app);
  expect(form.translatorModel).toBe('');

  await app.press('id:settings-translator-type-model');
  await app.waitFor('id:settings-translator-model');
  expect(app.shows('id:settings-translator-models')).toBe(false);

  await typeInto(app, 'settings-llm-base-url', 'http://localhost:9999/v1');
  await app.waitFor('id:settings-llm-model');
  expect(app.shows('id:settings-llm-models')).toBe(false);
  expect(app.value('id:settings-llm-model')).toBe('sample-b');

  await app.press('id:settings-tab-tts');
  await app.waitFor('id:settings-tts-openai-fields', { timeout: 8000 });
  await typeInto(app, 'settings-tts-base-url', 'http://localhost:1234/v1');
  await app.press('id:settings-tts-fetch-models');
  await app.waitFor('id:settings-tts-models', { timeout: 8000 });
  expect(app.shows('id:settings-tts-model')).toBe(false);
  await app.press('id:settings-tts-models');
  await app.press('text:sample-tts · irodori_tts_v5');
  await app.press('id:settings-tts-save');
  form = await readForm(app);
  expect(form.ttsModel).toBe('sample-tts');
  expect(form.ttsModelFamily).toBe('irodori_tts_v5');
  expect(form.ttsWireStyle).toBe('audio-cpp');
});

test('audio tab updates voice replies and volume sliders on the config signal', async () => {
  const app = await openSettings('audio');
  await app.press('id:settings-tab-audio');
  await app.waitFor('id:settings-tab-panel-audio', { timeout: 8000 });
  await app.waitFor('id:settings-audio-voice');

  expect(configOf(app).voice).toBe(true);
  expect(configOf(app).volume).toBeGreaterThan(0.8);
  await app.press('id:settings-audio-voice');
  await app.waitUntil(() => configOf(app).voice === false, { timeout: 8000 });

  await moveSlider(app, 'settings-audio-master', 'Master Volume', 'min');
  await app.waitUntil(() => configOf(app).volume < 0.5, { timeout: 8000 });
  await moveSlider(app, 'settings-audio-bgm', 'Background Music (BGM)', 'max');
  await app.waitUntil(() => configOf(app).bgmVolume > 0.6, { timeout: 8000 });
  await moveSlider(app, 'settings-audio-ambient', 'Ambient Sound', 'min');
  await app.waitUntil(() => configOf(app).ambientVolume < 0.3, { timeout: 8000 });
  await moveSlider(app, 'settings-audio-voice-volume', 'Voice Volume', 'min');
  await app.waitUntil(() => configOf(app).voiceVolume < 0.6, { timeout: 8000 });
  await moveSlider(app, 'settings-audio-se', 'Sound Effects (SE)', 'min');
  await app.waitUntil(() => configOf(app).seVolume < 0.4, { timeout: 8000 });
});

test('game tab saves profile, display and gameplay toggles into config and shell signals', async () => {
  const app = await openSettings('game');
  await app.press('id:settings-tab-game');
  await app.waitFor('id:settings-tab-panel-game', { timeout: 8000 });
  await app.waitFor('id:settings-game-rim');

  await typeInto(app, 'settings-game-player-name', 'Kai');
  await typeInto(app, 'settings-game-call-me', 'Captain');
  await app.press('id:settings-game-rim');
  await app.press('id:settings-game-max-fps-120');
  await app.press('id:settings-game-nsfw');
  await app.press('id:settings-game-cheat');
  await app.press('id:settings-game-time-mode-flow');
  await app.press('id:settings-game-npc-high');
  await typeInto(app, 'settings-game-text-speed', '18');
  await typeInto(app, 'settings-game-flow-speed', '180');

  await app.press('id:settings-game-save');
  await app.waitUntil(
    () => {
      const value = configOf(app);
      return (
        value.playerName === 'Kai' &&
        value.callMe === 'Captain' &&
        value.rim === false &&
        value.maxFps === '120' &&
        value.nsfwEnabled === true &&
        value.cheat === true &&
        value.timeMode === 'flow' &&
        value.npcFrequency === 'high' &&
        value.textSpeed === 18 &&
        value.flowSpeed === 180
      );
    },
    { timeout: 8000 }
  );
  await app.waitUntil(() => shellOf(app).rim === false, { timeout: 8000 });
  expect(shellOf(app).nsfwActive).toBe(false);

  await app.press('id:settings-game-nsfw');
  await app.press('id:settings-game-save');
  await app.waitUntil(() => configOf(app).nsfwEnabled === false, { timeout: 8000 });
  await app.waitUntil(() => shellOf(app).nsfwActive === false, { timeout: 8000 });
});

test('language tab updates all four language selectors, the config signal and the UI locale', async () => {
  const app = await openSettings('lang');
  await app.press('id:settings-tab-lang');
  await app.waitFor('id:settings-tab-panel-lang', { timeout: 8000 });
  await app.waitFor('id:settings-lang-ui-ja');

  await app.press('id:settings-lang-ui-ja');
  await app.waitUntil(() => configOf(app).lang === 'ja', { timeout: 8000 });
  await app.waitUntil(() => hasText(app, '設定'), { timeout: 8000 });

  await app.press('id:settings-lang-voice-zh-tw');
  await app.waitUntil(() => configOf(app).voiceLang === 'zh-tw', { timeout: 8000 });

  await app.press('id:settings-lang-llm-en');
  await app.waitUntil(() => configOf(app).llmLang === 'en', { timeout: 8000 });

  await app.press('id:settings-lang-tts-zh');
  await app.waitUntil(() => configOf(app).ttsLang === 'zh', { timeout: 8000 });

  const form = await readForm(app);
  expect(form.uiLang).toBe('ja');
  expect(form.voiceLang).toBe('zh-tw');
  expect(form.llmLang).toBe('en');
  expect(form.ttsLang).toBe('zh');
});

test('data tab exports and imports bundle files, shows cache stats in KB and resets all data behind a confirm', async () => {
  const exportPath = resolve('.ryza-data/settings-test/data/exported-bundle.json');
  const saveCalls: unknown[] = [];
  const app = await openSettings('data', {
    'nsh/desktop': {
      'FileDialog.saveFile': async (options: unknown) => {
        saveCalls.push(options);
        return exportPath;
      },
    },
  });
  await app.press('id:settings-tab-data');
  await app.waitFor('id:settings-tab-panel-data', { timeout: 8000 });
  await app.waitFor('id:settings-data-cache-stats');
  await app.waitUntil(() => hasText(app, '0 entries · 0 KB'), { timeout: 8000 });

  // Export uses the desktop save dialog and writes the bundle via Rust (`saveBundleToFile`).
  await app.press('id:settings-data-export');
  await app.waitFor('id:settings-data-last-file', { timeout: 8000 });
  expect(saveCalls.length).toBe(1);
  expect(hasText(app, 'exported-bundle.json')).toBe(true);

  const importedBundle = {
    schema_version: 1,
    exportedAt: 1,
    current: {
      settings: {
        profile: { name: 'Imported Kai' },
      },
      session: {
        history: [{ id: 'imp-1', role: 'user', content: 'Imported line', at: 1, favorite: false }],
      },
    },
  };

  app.onPick(() => [
    {
      name: 'backup.json',
      type: 'application/json',
      data: new TextEncoder().encode(JSON.stringify(importedBundle)),
    },
  ]);
  await app.press('id:settings-data-import');
  await app.waitFor('id:confirm-accept', { timeout: 8000 });
  await app.press('id:confirm-accept');
  await app.waitUntil(() => configOf(app).playerName === 'Imported Kai', { timeout: 8000 });
  await app.waitUntil(() => sessionOf(app).history === 1, { timeout: 8000 });
  expect(hasText(app, 'backup.json')).toBe(true);

  await app.press('id:settings-data-clear-cache');
  await app.waitFor('id:confirm-accept', { timeout: 8000 });
  await app.press('id:confirm-accept');
  await app.waitUntil(
    () => hasText(app, 'Cleared 0 cached voice files') || !app.enabled('id:settings-data-clear-cache'),
    { timeout: 8000 }
  );

  await app.press('id:settings-data-reset');
  await app.waitFor('id:confirm-accept', { timeout: 8000 });
  await app.press('id:confirm-accept');
  await app.waitUntil(
    () => {
      const config = configOf(app);
      const shell = shellOf(app);
      return (
        config.playerName === '' &&
        config.lang === 'en' &&
        config.cheat === false &&
        shell.rim === true &&
        shell.nsfwActive === false &&
        sessionOf(app).history === 0
      );
    },
    { timeout: 8000 }
  );
});

test('stt tab persists mode, endpoint, key, model and VAD switches', async () => {
  const app = await openSettings('stt');
  await app.press('id:settings-tab-stt');
  await app.waitFor('id:settings-tab-panel-stt', { timeout: 8000 });

  await app.press('id:settings-stt-mode-on');
  await typeInto(app, 'settings-stt-base-url', 'http://127.0.0.1:8081/v1');
  await typeInto(app, 'settings-stt-api-key', 'sk-stt-secret');
  await typeInto(app, 'settings-stt-model', 'whisper-large-v3');
  await app.press('id:settings-stt-auto-send');
  await typeInto(app, 'settings-stt-auto-send-delay', '1500');
  await app.press('id:settings-stt-save');
  await app.waitFor('id:settings-stt-api-key-status', { timeout: 8000 });

  const form = await readForm(app);
  expect(form.sttMode).toBe('on');
  expect(form.sttBaseUrl).toBe('http://127.0.0.1:8081/v1');
  expect(form.hasSttApiKey).toBe(true);
  expect(form.sttModel).toBe('whisper-large-v3');
  expect(form.autoSend).toBe(true);
  expect(form.autoSendDelay).toBe(1500);

  await app.press('id:settings-stt-api-key-clear');
  await app.press('id:settings-stt-save');
  await app.waitUntil(() => !app.shows('id:settings-stt-api-key-status'), { timeout: 8000 });
  const cleared = await readForm(app);
  expect(cleared.hasSttApiKey).toBe(false);
});
