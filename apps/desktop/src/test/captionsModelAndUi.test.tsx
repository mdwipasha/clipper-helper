import { enTranslations, idTranslations, t } from '@clipper-helper/i18n';
import {
  Composition,
  effectiveCaptionAnimation,
  groupCaptionWordsIntoCues,
  SourceTranscript,
} from '@clipper-helper/shared';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { EditorView } from '../components/EditorView';
import { deriveCaptionWordsClient } from '../editor/captionModel';
import { defaultCropRect } from '../editor/cropMath';
import {
  createEditorState,
  executeEditorCommand,
  redoEditorCommand,
  undoEditorCommand,
} from '../editor/editorState';
import {
  commands,
  events,
  JobEventPayload,
  JobRecord,
  ProjectMediaInfo,
  ProjectRecord,
  SourceTranscript as IpcSourceTranscript,
} from '../ipc/bindings';

vi.mock('@tauri-apps/api/core', async () => {
  const actual =
    await vi.importActual<typeof import('@tauri-apps/api/core')>('@tauri-apps/api/core');
  return {
    ...actual,
    convertFileSrc: vi.fn(
      (filePath: string) => `http://asset.localhost/${encodeURIComponent(filePath)}`
    ),
  };
});

vi.mock('../ipc/bindings', async () => {
  const actual = await vi.importActual<typeof import('../ipc/bindings')>('../ipc/bindings');
  return {
    ...actual,
    events: {
      ...actual.events,
      thumbnailProgressEvent: {
        listen: vi.fn().mockResolvedValue(() => undefined),
      },
      jobEventPayload: {
        listen: vi.fn().mockResolvedValue(() => undefined),
      },
    },
    commands: {
      ...actual.commands,
      getProjectMedia: vi.fn(),
      getProjectTranscript: vi.fn().mockResolvedValue({ status: 'ok', data: null }),
      estimateCaptionsEta: vi.fn().mockResolvedValue({
        status: 'ok',
        data: {
          clipAudioSeconds: 15,
          modelId: 'small-q5_1',
          seconds: 22,
          lowSeconds: 14,
          highSeconds: 30,
          confidence: 'low',
          source: 'prior_range',
          downgradeSuggested: false,
          suggestedLighterModel: null,
        },
      }),
      startCaptionsJob: vi.fn(),
      previewCaptionsClip: vi.fn(),
      saveComposition: vi.fn(),
      generateProjectThumbnails: vi.fn(),
      cancelProjectThumbnails: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      recordWebviewError: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      startGenerateJob: vi.fn(),
      listExportJobs: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      getExportOutputDir: vi
        .fn()
        .mockResolvedValue({ status: 'ok', data: 'C:\\Users\\Test\\Videos\\ClipperHelper' }),
      getSettingsOverview: vi.fn().mockResolvedValue({
        status: 'ok',
        data: {
          data_root: 'C:\\Users\\Test\\AppData\\Local\\ClipperHelper',
          is_default_root: true,
          speech_model_state: {
            active_model: 'small-q5_1',
            recommended_model: 'small-q5_1',
            is_user_override: false,
            downgrade_suggested: false,
            suggested_lighter_model: null,
            consecutive_slow_runs: 0,
            options: [],
          },
          encoder_status: {
            cached_encoder: 'h264_amf',
            fingerprint_matches: true,
            device_profile: 'amd',
            chain_order: ['h264_amf', 'h264_mf'],
            fallback_reason: null,
          },
          custom_ffmpeg_status: {
            enabled: false,
            configured_path: null,
            redacted_path: null,
            warning_flag: false,
            warning_message: null,
            warnings: [],
            file_present: false,
            fallback_active: false,
            capability_report: null,
          },
        },
      }),
      cancelJob: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
    },
  };
});

const TEST_PROJECT_ID = '22222222-2222-4222-8222-222222222222';

function makeBaseComp(): Composition {
  return {
    schemaVersion: 1,
    id: TEST_PROJECT_ID,
    canvas: { width: 1080, height: 1920, fps: 30 },
    sources: [
      {
        id: 'src-1',
        provider: 'youtube',
        videoId: 'WufkeDaJisQ',
        path: 'cache/youtube/WufkeDaJisQ/src.mp4',
        absoluteStartMs: 0,
        durationMs: 60_000,
        width: 1920,
        height: 1080,
        fps: 30,
      },
    ],
    timeline: [{ id: 'seg-1', sourceId: 'src-1', inMs: 10_000, outMs: 25_000 }],
    layout: { mode: 'fill', crop: defaultCropRect(1920, 1080) },
    captions: {
      enabled: false,
      status: 'none',
      language: 'id',
      words: [],
      edits: [],
      style: {
        fontFamily: 'Montserrat',
        fontSizePct: 4.5,
        weight: 700,
        color: '#FFFFFF',
        outlineColor: '#000000',
        outlinePx: 3,
        shadow: true,
        positionAnchor: 'bottom',
        offsetYPct: 18,
        maxWordsPerLine: 4,
        maxLines: 2,
        animation: 'phrase',
        highlightColor: '#FACC15',
        uppercase: false,
      },
    },
    overlays: [],
    audio: { gainDb: 0, normalize: { enabled: false, targetLufs: -14 } },
    template: null,
    export: { preset: 'standard', audioKbps: 160 },
  };
}

function makeTranscript(): SourceTranscript & IpcSourceTranscript {
  return {
    schemaVersion: 1,
    projectId: TEST_PROJECT_ID,
    sourceId: 'src-1',
    model: 'small-q5_1',
    language: 'id',
    dtwPreset: 'small',
    cacheKey: 'transcript_test',
    coverage: [[10_000, 25_000]],
    words: [
      { id: 'w_1', t0: 10_200, t1: 10_700, text: 'Halo', timingSource: 'dtw' as const },
      { id: 'w_2', t0: 10_800, t1: 11_300, text: 'teman', timingSource: 'dtw' as const },
      { id: 'w_3', t0: 12_500, t1: 13_200, text: 'mantap!', timingSource: 'dtw' as const },
    ],
    diagnostics: {
      totalTextTokens: 3,
      dtwValidTokens: 3,
      dtwRatio: 1,
      dtwSelfCheckPassed: true,
      blocklistRemoved: 0,
      loopsCollapsed: 0,
      measuredRtf: 0.5,
      downgradeSuggested: false,
    },
    createdAt: 1_700_000_000,
  };
}

function makeProject(): ProjectRecord {
  return {
    id: TEST_PROJECT_ID,
    title: 'Captions Clip',
    channel: 'Channel',
    source_provider: 'youtube',
    source_video_id: 'WufkeDaJisQ',
    source_url: 'https://www.youtube.com/watch?v=WufkeDaJisQ',
    duration_seconds: 120,
    live_status: 'not_live',
    preview_mode: 'embed',
    suggested_start_seconds: null,
    range_start_ms: 10_000,
    range_end_ms: 25_000,
    status: 'downloaded',
    composition_hash: 'h1',
    created_at: 1_700_000_000,
    updated_at: 1_700_000_000,
  };
}

describe('Caption model & derivation (Part 2 & Part 6)', () => {
  it('groups words into lines & cues cleanly respecting maxWords, >=700ms gap, uppercase & emoji strip', () => {
    const words = [
      { id: '1', t0: 100, t1: 300, text: 'gas🔥', timingSource: 'dtw' as const },
      { id: '2', t0: 350, t1: 600, text: 'bos', timingSource: 'dtw' as const },
      { id: '3', t0: 1400, t1: 1900, text: 'lanjut', timingSource: 'dtw' as const },
    ];
    const cues = groupCaptionWordsIntoCues(words, {
      maxWordsPerLine: 2,
      maxLines: 2,
      uppercase: true,
    });
    expect(cues).toHaveLength(2);
    expect(cues[0].lines[0].text).toBe('GAS BOS');
    expect(cues[1].lines[0].text).toBe('LANJUT');
  });

  it('enforces word_highlight DTW-only gating with automatic phrase fallback', () => {
    const dtw = [{ id: '1', t0: 0, t1: 300, text: 'a', timingSource: 'dtw' as const }];
    const nonDtw = [{ id: '2', t0: 0, t1: 300, text: 'b', timingSource: 'interpolated' as const }];
    expect(effectiveCaptionAnimation('word_highlight', dtw)).toBe('word_highlight');
    expect(effectiveCaptionAnimation('word_highlight', nonDtw)).toBe('phrase');
  });

  it('preserves edits, splits (insertedAfter), nudges & deletes across re-trim with full undo/redo', () => {
    const comp = makeBaseComp();
    const tr = makeTranscript();
    comp.captions.enabled = true;
    comp.captions.status = 'ready';
    comp.captions.words = deriveCaptionWordsClient(comp.timeline, tr, []);

    let st = createEditorState(comp, { fps: { num: 30, den: 1 }, maxClipMs: 120_000 }, tr);
    st = executeEditorCommand(st, { type: 'editCaptionWordText', wordId: 'w_1', text: 'Hai!' });
    st = executeEditorCommand(st, { type: 'nudgeCaptionWordTiming', wordId: 'w_1', deltaMs: 100 });
    st = executeEditorCommand(st, { type: 'splitCaptionWord', wordId: 'w_2' });
    expect(st.composition.captions.words.map((w) => w.text)).toEqual([
      'Hai!',
      'tem',
      'an',
      'mantap!',
    ]);

    // Shrink trim inside coverage -> stays ready & keeps edits
    st = executeEditorCommand(st, { type: 'setTrim', inMs: 10_100, outMs: 14_000 });
    expect(st.composition.captions.status).toBe('ready');
    expect(st.composition.captions.words[0].t0).toBe(200); // 10_200 + 100 - 10_100
    expect(st.composition.captions.words.map((w) => w.text)).toEqual([
      'Hai!',
      'tem',
      'an',
      'mantap!',
    ]);

    // Extend outside coverage -> marks stale
    st = executeEditorCommand(st, { type: 'setTrim', inMs: 10_000, outMs: 30_000 });
    expect(st.composition.captions.status).toBe('stale');

    // Undo / Redo works across caption edits + trim
    const undone = undoEditorCommand(st);
    expect(undone.composition.captions.status).toBe('ready');
    const redone = redoEditorCommand(undone);
    expect(redone.composition.captions.status).toBe('stale');
  });
});

describe('EditorCaptionPanel & EditorView integration', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    window.localStorage?.removeItem?.('clipper.captions.profanityHintDismissed');
    vi.mocked(events.thumbnailProgressEvent.listen).mockResolvedValue(() => undefined);
    vi.mocked(events.jobEventPayload.listen).mockResolvedValue(() => undefined);
    vi.mocked(commands.cancelProjectThumbnails).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.recordWebviewError).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.listExportJobs).mockResolvedValue({ status: 'ok', data: [] });
    vi.mocked(commands.getExportOutputDir).mockResolvedValue({
      status: 'ok',
      data: 'C:\\Users\\Test\\Videos\\ClipperHelper',
    });
    vi.mocked(commands.cancelJob).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.estimateCaptionsEta).mockResolvedValue({
      status: 'ok',
      data: {
        clipAudioSeconds: 15,
        modelId: 'small-q5_1',
        seconds: 22,
        lowSeconds: 14,
        highSeconds: 30,
        confidence: 'low',
        source: 'prior_range',
        downgradeSuggested: false,
        suggestedLighterModel: null,
      },
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: {
        language: 'id',
        data_root_redacted: '%LOCALAPPDATA%\\ClipperHelper',
        is_default_data_root: true,
        is_onedrive: false,
        first_run_notice_accepted: true,
        speech_state: {
          active_model: 'small-q5_1',
          recommended_model: 'small-q5_1',
          is_user_override: false,
          downgrade_suggested: false,
          suggested_lighter_model: null,
          consecutive_slow_runs: 0,
          options: [],
        },
        encoder_status: {
          cached_encoder: 'h264_amf',
          cached_fingerprint: 'amd-test',
          current_fingerprint: 'amd-test',
          fingerprint_matches: true,
          is_windows_n_kn: false,
          chain_order: ['h264_amf', 'h264_mf'],
          fallback_history: [],
        },
        hardware: {
          cpu_model: 'AMD Test CPU',
          physical_cores: 6,
          logical_cores: 12,
          ram_bytes: 16 * 1024 * 1024 * 1024,
          windows_product: 'Windows 11',
          windows_display_version: '24H2',
          windows_build: '26100',
          is_windows_n_kn: false,
          webview2_version: '130.0',
          system_locale: 'id-ID',
          timezone: 'Asia/Jakarta',
          ac_power: true,
          power_plan: 'Balanced',
          gpus: [],
          fingerprint: 'amd-test',
        },
      },
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function setupMediaMock(comp: Composition, transcript: IpcSourceTranscript | null = null) {
    const info: ProjectMediaInfo = {
      project_id: TEST_PROJECT_ID,
      playable_rel_path: 'cache/youtube/WufkeDaJisQ/src.mp4',
      source_rel_path: 'cache/youtube/WufkeDaJisQ/src.mp4',
      proxy_rel_path: null,
      using_proxy: false,
      media_missing: false,
      proxy_missing: false,
      fps: 30,
      fps_num: 30,
      fps_den: 1,
      width: 1920,
      height: 1080,
      duration_ms: 60_000,
      absolute_start_ms: 0,
      handle_before_ms: 0,
      handle_after_ms: 0,
      composition_json: JSON.stringify(comp),
      composition_hash: 'h1',
      max_clip_seconds: 300,
    };
    vi.mocked(commands.getProjectMedia).mockResolvedValue({ status: 'ok', data: info });
    vi.mocked(commands.getProjectTranscript).mockResolvedValue({ status: 'ok', data: transcript });
    vi.mocked(commands.generateProjectThumbnails).mockResolvedValue({
      status: 'ok',
      data: {
        cache_key: 'thumb_k',
        source_rel_path: 'cache/youtube/WufkeDaJisQ/src.mp4',
        interval_secs: 2,
        width_px: 160,
        duration_ms: 60_000,
        frame_rel_paths: [],
        total_bytes: 0,
      },
    });
    vi.mocked(commands.saveComposition).mockResolvedValue({
      status: 'ok',
      data: {
        project: makeProject(),
        composition_json: JSON.stringify(comp),
        composition_hash: 'h2',
      },
    });
  }

  it('shows ETA estimate, starts & cancels captions without blocking editing', async () => {
    const comp = makeBaseComp();
    setupMediaMock(comp, null);

    let eventCb: ((e: { payload: JobEventPayload }) => void) | null = null;
    vi.mocked(events.jobEventPayload.listen).mockImplementation(async (cb) => {
      eventCb = (ev) => cb({ event: 'job-event-payload', id: 1, payload: ev.payload });
      return () => undefined;
    });

    const capJob: JobRecord = {
      id: 'cap-job-1',
      project_id: TEST_PROJECT_ID,
      kind: 'captions',
      status: 'running',
      stage: 'transcribe',
      progress_json: null,
      error_code: null,
      error_detail: null,
      idempotency_key: 'k1',
      attempt: 1,
      created_at: 1_700_000_000,
      started_at: 1_700_000_001,
      finished_at: null,
    };
    vi.mocked(commands.startCaptionsJob).mockResolvedValue({ status: 'ok', data: capJob });

    const user = userEvent.setup();
    render(
      <EditorView
        locale="id"
        project={makeProject()}
        workspaceRoot="C:\\ws"
        onBackHome={vi.fn()}
        onChangeRange={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        onProjectUpdated={vi.fn()}
      />
    );

    await waitFor(() => expect(screen.getByTestId('tab-captions')).toBeInTheDocument());
    await user.click(screen.getByTestId('tab-captions'));

    await waitFor(() => expect(screen.getByTestId('captions-eta-estimate')).toBeInTheDocument());
    await user.click(screen.getByTestId('btn-generate-captions'));
    expect(commands.startCaptionsJob).toHaveBeenCalledWith(TEST_PROJECT_ID, 'id');

    // Emit running transcribe event -> OperationPanel renders, trim/crop stay ENABLED!
    await act(async () => {
      eventCb?.({
        payload: {
          jobId: 'cap-job-1',
          projectId: TEST_PROJECT_ID,
          kind: 'captions',
          state: 'running',
          stage: {
            id: 'transcribe',
            index: 1,
            count: 3,
            labelKey: 'job.stage.transcribe',
            labelArgs: null,
          },
          stageProgress: { done: 5, total: 15, unit: 'audio_seconds' },
          overall: { percent: 40 },
          rate: { value: 0.9, unit: 'audio_seconds/s', smoothed: true },
          eta: { seconds: 12, lowSeconds: 9, highSeconds: 16, confidence: 'medium' },
          detail: null,
          error: null,
          ts: Date.now(),
        },
      });
    });

    expect(screen.getByTestId('operation-panel')).toBeInTheDocument();
    expect(screen.getByTestId('crop-zoom-slider')).toBeEnabled();
    expect(screen.getByTestId('btn-set-in')).toBeEnabled();

    await user.click(screen.getByTestId('operation-cancel-button'));
    const confirmDialog = screen.getByTestId('cancel-confirm-dialog');
    await user.click(
      within(confirmDialog).getByRole('button', {
        name: t('job.cancelConfirmStop', undefined, 'id'),
      })
    );
    expect(commands.cancelJob).toHaveBeenCalledWith('cap-job-1');
  });

  it('renders live CSS overlay synced with words, presets, stale banner, and 5s accurate preview', async () => {
    const tr = makeTranscript();
    const comp = makeBaseComp();
    comp.captions.enabled = true;
    comp.captions.status = 'stale';
    comp.captions.words = deriveCaptionWordsClient(comp.timeline, tr, []);
    setupMediaMock(comp, tr);

    vi.mocked(commands.previewCaptionsClip).mockResolvedValue({
      status: 'ok',
      data: {
        relPath: 'cache/previews/test.mp4',
        absPath: 'C:\\ws\\cache\\previews\\test.mp4',
        startMs: 0,
        durationMs: 5000,
        encoderUsed: 'h264_amf',
      },
    });

    const user = userEvent.setup();
    render(
      <EditorView
        locale="id"
        project={makeProject()}
        workspaceRoot="C:\\ws"
        onBackHome={vi.fn()}
        onChangeRange={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        onProjectUpdated={vi.fn()}
      />
    );

    await waitFor(() => expect(screen.getByTestId('tab-captions')).toBeInTheDocument());
    await user.click(screen.getByTestId('tab-captions'));

    // Stale banner & profanity hint visible
    expect(screen.getByTestId('captions-stale-banner')).toBeInTheDocument();
    expect(screen.getByTestId('captions-profanity-hint')).toBeInTheDocument();
    await user.click(screen.getByTestId('btn-dismiss-profanity-hint'));
    expect(screen.queryByTestId('captions-profanity-hint')).not.toBeInTheDocument();

    // Seek to w_1 (output t0 = 200ms) -> live 9:16 overlay displays 'Halo teman'
    await user.click(screen.getByTestId('btn-seek-word-w_1'));
    expect(screen.getByTestId('editor-caption-overlay')).toHaveTextContent('Halo teman');

    // Edit w_1 text -> overlay updates live
    const inputW1 = screen.getByTestId('input-word-text-w_1');
    fireEvent.change(inputW1, { target: { value: 'Hai' } });
    expect(screen.getByTestId('editor-caption-overlay')).toHaveTextContent('Hai teman');

    // Preset Tebal -> uppercase + Anton
    await user.click(screen.getByTestId('btn-preset-tebal'));
    expect(screen.getByTestId('select-caption-font')).toHaveValue('Anton');

    // Accurate 5s preview button
    await user.click(screen.getByTestId('btn-accurate-preview'));
    await waitFor(() =>
      expect(screen.getByTestId('captions-accurate-preview-player')).toBeInTheDocument()
    );
  });

  it('has complete id & en translations for all caption stages, error codes, and UI keys', () => {
    for (const stageKey of ['extractAudio', 'transcribe', 'map']) {
      expect(t(`job.stage.${stageKey}`, undefined, 'id')).not.toBe(`job.stage.${stageKey}`);
      expect(t(`job.stage.${stageKey}`, undefined, 'en')).not.toBe(`job.stage.${stageKey}`);
    }
    for (const errCode of ['E_TRANSCRIBE_FAILED', 'E_TRANSCRIBE_OOM']) {
      expect(t(`err.${errCode}.title`, undefined, 'id')).not.toBe(`err.${errCode}.title`);
      expect(t(`err.${errCode}.title`, undefined, 'en')).not.toBe(`err.${errCode}.title`);
    }
    const idCap = (idTranslations as { editor: { captions: Record<string, string> } }).editor
      .captions;
    const enCap = (enTranslations as { editor: { captions: Record<string, string> } }).editor
      .captions;
    expect(Object.keys(idCap).sort()).toEqual(Object.keys(enCap).sort());
  });
});
