'use strict';
// Gives each page the same `window.vocalis` API it had before, backed by the
// Rust core through Tauri commands and events. A page only gets the calls it
// needs, and the Rust side also checks which window is calling.
(() => {
  const T = window.__TAURI__;
  if (!T || window.vocalis) return;
  const invoke = T.core.invoke;
  const win = T.webviewWindow.getCurrentWebviewWindow();
  const on = (name) => (cb) => {
    win.listen(name, (e) => cb(e.payload));
  };
  const apis = {
    app: {
      state: () => invoke('app_state'),
      saveSettings: (partial) => invoke('save_settings', { partial }),
      setKey: (key, extra = false) => invoke('set_key', { key, extra }),
      removeKey: (index) => invoke('remove_key', { index }),
      clearKey: () => invoke('clear_key'),
      models: () => invoke('models'),
      setProviderKey: (provider, key) => invoke('set_provider_key', { provider, key }),
      removeProviderKey: (provider) => invoke('remove_provider_key', { provider }),
      providerModels: (provider) => invoke('provider_models', { provider }),
      history: (q, pinned = false) => invoke('history', { q: typeof q === 'string' ? q : '', pinned: !!pinned }),
      fileState: () => invoke('file_state'),
      fileChoose: () => invoke('file_choose'),
      fileTranscribe: (speakers) => invoke('file_transcribe', { speakers: !!speakers }),
      fileCancel: () => invoke('file_cancel'),
      localState: () => invoke('local_state'),
      localDownload: (model) => invoke('local_download', { model }),
      localCancel: () => invoke('local_cancel'),
      localDelete: (model) => invoke('local_delete', { model: model || '' }),
      recipes: () => invoke('recipes'),
      recipeCheck: (file, id) => invoke('recipe_check', { file: String(file), id: String(id) }),
      recipeImport: (id) => invoke('recipe_import', { id: String(id) }),
      recipeExport: (id) => invoke('recipe_export', { id: String(id) }),
      localSpeed: (model) => invoke('local_speed', { model }),
      fileClear: () => invoke('file_clear'),
      fileSave: (format, times) => invoke('file_save', { format, times: !!times }),
      historyPin: (id, pinned) => invoke('history_pin', { id, pinned: !!pinned }),
      historyInsights: () => invoke('history_insights', { offsetMinutes: -new Date().getTimezoneOffset() }),
      deleteHistory: (id) => invoke('delete_history', { id }),
      clearHistory: () => invoke('clear_history'),
      exportHistory: (format) => invoke('export_history', { format: format || 'md' }),
      showExport: () => invoke('show_export'),
      retryHistory: (id) => invoke('retry_history', { id }),
      historyAudio: (id) => invoke('history_audio', { id }),
      editHistory: (id, text) => invoke('edit_history', { id, text }),
      copy: (text) => invoke('copy_text', { text }),
      recordHotkey: () => invoke('record_hotkey'),
      openExternal: (url) => invoke('open_external', { url }),
      eraseAll: () => invoke('erase_all'),
      mics: () => invoke('mics'),
      micInfo: () => invoke('mic_info'),
      micTest: () => invoke('mic_test'),
      diagnostics: (run) => invoke('diagnostics', { run: !!run }),
      backupSave: (password, withHistory) => invoke('backup_save', { password, withHistory: !!withHistory }),
      backupChoose: () => invoke('backup_choose'),
      backupInspect: (password) => invoke('backup_inspect', { password }),
      backupRestore: (choices) => invoke('backup_restore', { choices }),
      backupCancel: () => invoke('backup_cancel'),
      labPlan: () => invoke('lab_plan'),
      labRun: (consent) => invoke('lab_run', { consent }),
      labStop: () => invoke('lab_stop'),
      rerunPlan: (id) => invoke('history_rerun_plan', { id }),
      rerun: (id, style, model, consent) => invoke('history_rerun', { id, style, model: model || '', consent }),
      pillPresets: () => invoke('pill_presets'),
      termPacks: () => invoke('term_packs'),
      dictionaryImport: () => invoke('dictionary_import'),
      dictionaryExport: () => invoke('dictionary_export'),
      pillPreview: () => invoke('pill_preview'),
      openSetup: () => invoke('open_setup'),
      checkUpdate: () => invoke('update_check'),
      installUpdate: () => invoke('update_install'),
      openDataFolder: () => invoke('open_data_folder'),
      aboutPeople: () => invoke('about_people'),
      onEvent: on('app:event'),
    },
    overlay: {
      onStart: on('ov:start'),
      onStop: on('ov:stop'),
      onCancel: on('ov:cancel'),
      onState: on('ov:state'),
      onLive: on('ov:live'),
      onLevel: on('ov:level'),
      action: (name, id) => invoke('overlay_action', { name, id: id ?? null }),
      hitArea: (rects) => invoke('overlay_hit', { rects }),
      look: () => invoke('overlay_look'),
      onLook: on('ov:look'),
    },
    fixlast: {
      state: () => invoke('fixlast_state'),
      apply: (action, text) => invoke('fixlast_apply', { action, text: text || '' }),
      close: () => invoke('fixlast_close'),
      report: () => invoke('fixlast_report'),
      onOpen: on('fix:open'),
    },
    review: {
      state: () => invoke('review_state'),
      answer: (id, action, text) => invoke('review_answer', { id, action, text: text || '' }),
      speak: (text) => invoke('review_speak', { text }),
      openLink: (url) => invoke('review_open', { url }),
      onOpen: on('review:open'),
    },
    setup: {
      state: () => invoke('setup_state'),
      setKey: (key) => invoke('set_key', { key }),
      saveSettings: (partial) => invoke('save_settings', { partial }),
      startReading: () => invoke('setup_record', { action: 'start' }),
      stopReading: (expected) => invoke('setup_record', { action: 'stop', expected }),
      cancelReading: () => invoke('setup_record', { action: 'cancel' }),
      learn: (pairs) => invoke('setup_learn', { pairs }),
      finish: () => invoke('setup_finish'),
      openExternal: (url) => invoke('open_external', { url }),
      onLevel: on('setup:level'),
      onLive: on('setup:live'),
    },
  };
  // Windows draws the title bar, so the page needs no drag strip of its own.
  document.documentElement.classList.add('native-frame');
  const api = apis[win.label];
  if (api) Object.defineProperty(window, 'vocalis', { value: Object.freeze(api) });
})();
