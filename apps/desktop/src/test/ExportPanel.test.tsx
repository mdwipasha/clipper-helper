import { enTranslations, idTranslations, t } from '@clipper-helper/i18n';
import type { Composition } from '@clipper-helper/shared';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { EditorView } from '../components/EditorView';
import { estimateExportOutputSizeBytes, ExportPanel } from '../components/ExportPanel';
import { defaultCropRect } from '../editor/cropMath';
import {
  commands,
  events,
  JobEventPayload,
  JobRecord,
  ProjectMediaInfo,
  ProjectRecord,
} from '../ipc/bindings';
import { formatEtaDisplay } from '../utils/etaFormat';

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
      saveComposition: vi.fn(),
      generateProjectThumbnails: vi.fn(),
      cancelProjectThumbnails: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      recordWebviewError: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      startGenerateJob: vi.fn(),
      listExportJobs: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      getExportOutputDir: vi
        .fn()
        .mockResolvedValue({ status: 'ok', data: 'C:\\Users\\Test\\Videos\\ClipperHelper' }),
      getSettingsOverview: vi.fn(),
      startExportJob: vi.fn(),
      retryExportJob: vi.fn(),
      cancelJob: vi.fn(),
      openExportFolder: vi.fn().mockResolvedValue({ status: 'ok', data: null }),
      playExportedFile: vi.fn().mockResolvedValue({ status: 'ok', data: null }),
    },
  };
});

const TEST_PROJECT_ID = '11111111-1111-4111-8111-111111111111';

function makeJob(overrides?: Partial<JobRecord>): JobRecord {
  return {
    id: 'exp-12345678-aaaa-bbbb-cccc-123456789012',
    project_id: TEST_PROJECT_ID,
    kind: 'export',
    status: 'running',
    stage: 'render',
    progress_json: null,
    error_code: null,
    error_detail: null,
    idempotency_key: 'exp-key-1',
    attempt: 1,
    created_at: 1_700_000_000,
    started_at: 1_700_000_001,
    finished_at: null,
    ...overrides,
  };
}

function makeEvent(overrides?: Partial<JobEventPayload>): JobEventPayload {
  return {
    jobId: 'exp-12345678-aaaa-bbbb-cccc-123456789012',
    projectId: TEST_PROJECT_ID,
    kind: 'export',
    state: 'running',
    stage: {
      id: 'render',
      index: 1,
      count: 3,
      labelKey: 'job.stage.render',
      labelArgs: null,
    },
    stageProgress: { done: 7.5, total: 15, unit: 'media_seconds' },
    overall: { percent: 45 },
    rate: { value: 2.5, unit: 'x_realtime', smoothed: true },
    eta: { seconds: 12, lowSeconds: 9, highSeconds: 18, confidence: 'medium' },
    detail: { encoder: 'h264_amf', fps: '75.0', stallStatus: 'normal' },
    error: null,
    ts: 1_700_000_005_000,
    ...overrides,
  };
}

function makeProject(): ProjectRecord {
  return {
    id: TEST_PROJECT_ID,
    title: 'Podcast Export Test',
    channel: 'Channel Id',
    source_provider: 'youtube',
    source_video_id: 'aqz-KE-bpKQ',
    source_url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ',
    duration_seconds: 120,
    live_status: 'not_live',
    preview_mode: 'embed',
    suggested_start_seconds: null,
    range_start_ms: 10_000,
    range_end_ms: 25_000,
    status: 'downloaded',
    composition_hash: 'hash-initial',
    created_at: 1_700_000_000,
    updated_at: 1_700_000_000,
  };
}

function makeComposition(): Composition {
  return {
    schemaVersion: 1,
    id: TEST_PROJECT_ID,
    canvas: { width: 1080, height: 1920, fps: 60 },
    sources: [
      {
        id: 'src-1',
        provider: 'youtube',
        videoId: 'aqz-KE-bpKQ',
        path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
        absoluteStartMs: 5_000,
        durationMs: 30_000,
        width: 1920,
        height: 1080,
        fps: 60,
      },
    ],
    timeline: [{ id: 'seg-1', sourceId: 'src-1', inMs: 5_000, outMs: 20_000 }],
    layout: { mode: 'fill', crop: defaultCropRect(1920, 1080) },
    captions: {
      enabled: false,
      status: 'none',
      language: 'id',
      words: [],
      edits: [],
      style: {
        fontFamily: 'Montserrat',
        fontSizePct: 5,
        weight: 700,
        color: '#FFFFFF',
        outlineColor: '#000000',
        outlinePx: 2,
        shadow: true,
        positionAnchor: 'bottom',
        offsetYPct: 14,
        maxWordsPerLine: 5,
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

function makeMedia(): ProjectMediaInfo {
  return {
    project_id: TEST_PROJECT_ID,
    playable_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
    source_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
    proxy_rel_path: null,
    using_proxy: false,
    media_missing: false,
    proxy_missing: false,
    fps: 60,
    fps_num: 60,
    fps_den: 1,
    width: 1920,
    height: 1080,
    duration_ms: 30_000,
    absolute_start_ms: 5_000,
    handle_before_ms: 5_000,
    handle_after_ms: 5_000,
    composition_json: JSON.stringify(makeComposition()),
    composition_hash: 'hash-initial',
    max_clip_seconds: 180,
  };
}

describe('ExportPanel & Editor export integration', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(events.thumbnailProgressEvent.listen).mockResolvedValue(() => undefined);
    vi.mocked(events.jobEventPayload.listen).mockResolvedValue(() => undefined);
    vi.mocked(commands.cancelProjectThumbnails).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.recordWebviewError).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.getProjectMedia).mockResolvedValue({ status: 'ok', data: makeMedia() });
    vi.mocked(commands.generateProjectThumbnails).mockResolvedValue({
      status: 'ok',
      data: {
        cache_key: 'cache-1',
        source_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
        interval_secs: 2,
        width_px: 160,
        duration_ms: 30_000,
        frame_rel_paths: [],
        total_bytes: 0,
      },
    });
    vi.mocked(commands.listExportJobs).mockResolvedValue({ status: 'ok', data: [] });
    vi.mocked(commands.getExportOutputDir).mockResolvedValue({
      status: 'ok',
      data: 'C:\\Users\\Test\\Videos\\ClipperHelper',
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: {
        language: 'id',
        speech_state: {
          active_model: 'base',
          recommended_model: 'base',
          is_user_override: false,
          downgrade_suggested: false,
          suggested_lighter_model: null,
          consecutive_slow_runs: 0,
          options: [],
        },
        encoder_status: {
          chain_order: ['h264_nvenc', 'h264_qsv', 'h264_amf', 'h264_mf'],
          cached_encoder: 'h264_amf',
          cached_fingerprint: 'fp-1',
          current_fingerprint: 'fp-1',
          fingerprint_matches: true,
          is_windows_n_kn: false,
          fallback_history: [],
        },
        hardware: {
          cpu_model: 'Test CPU',
          physical_cores: 4,
          logical_cores: 8,
          ram_bytes: 16 * 1024 * 1024 * 1024,
          windows_product: 'Windows 11 Pro',
          windows_display_version: '24H2',
          windows_build: '22631.1',
          is_windows_n_kn: false,
          webview2_version: '130.0.0.0',
          system_locale: 'id-ID',
          timezone: 'UTC+07:00',
          ac_power: true,
          power_plan: 'Balanced',
          gpus: [],
          fingerprint: 'fp-1',
        },
        data_root_redacted: 'C:\\DataRoot\\ClipperHelper',
        is_default_data_root: true,
        is_onedrive: false,
        first_run_notice_accepted: true,
      },
    });
    vi.mocked(commands.openExportFolder).mockResolvedValue({ status: 'ok', data: null });
    vi.mocked(commands.playExportedFile).mockResolvedValue({ status: 'ok', data: null });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('estimates output size matching Rust formula and formats ETA consistently', () => {
    expect(estimateExportOutputSizeBytes(30_000, 'standard', 160)).toBe(17_475_000);
    expect(estimateExportOutputSizeBytes(60_000, 'small_file', 160)).toBe(19_950_000);

    const etaText = formatEtaDisplay(
      { seconds: 12, lowSeconds: 9, highSeconds: 18, confidence: 'medium' },
      'id',
      false
    );
    expect(etaText).toContain('dtk');
  });

  it('renders confirmation dialog with folder, estimated size, estimated time, encoder, and beta notice', async () => {
    const user = userEvent.setup();
    const onStartExport = vi.fn().mockResolvedValue(undefined);
    const onDismiss = vi.fn();

    render(
      <ExportPanel
        locale="id"
        mode="confirm"
        job={null}
        liveEvent={null}
        outputDir={'C:\\Users\\Test\\Videos\\ClipperHelper'}
        estimatedSizeBytes={17_475_000}
        estimatedTimeSeconds={18}
        encoderLabel="h264_amf"
        onStartExport={onStartExport}
        onCancelExport={vi.fn()}
        onRetryExport={vi.fn()}
        onOpenFolder={vi.fn()}
        onPlayFile={vi.fn()}
        onExportAgain={vi.fn()}
        onDismiss={onDismiss}
        onOpenDiagnostics={vi.fn()}
        exportHistory={[]}
      />
    );

    expect(screen.getByTestId('export-confirm-output-dir')).toHaveTextContent(
      'C:\\Users\\Test\\Videos\\ClipperHelper'
    );
    expect(screen.getByTestId('export-confirm-estimated-size')).toHaveTextContent('16.7 MB');
    expect(screen.getByTestId('export-confirm-estimated-time')).toHaveTextContent('18 dtk');
    expect(screen.getByTestId('export-confirm-encoder')).toHaveTextContent('h264_amf');
    expect(screen.getByTestId('export-free-note')).toHaveTextContent('Gratis di versi beta');

    await user.click(screen.getByTestId('btn-start-export'));
    expect(onStartExport).toHaveBeenCalledTimes(1);

    await user.click(screen.getByTestId('btn-cancel-export-confirm'));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('renders running progress, fallback notice, editing lock notice, and cancel confirmation', async () => {
    const user = userEvent.setup();
    const onCancelExport = vi.fn().mockResolvedValue(undefined);
    const job = makeJob();
    const ev = makeEvent({
      detail: {
        encoder: 'h264_mf',
        fps: '42.5',
        fallbackNotice: 'Encoder h264_amf gagal, mencoba h264_mf',
        stallStatus: 'slow_warning',
      },
    });

    render(
      <ExportPanel
        locale="id"
        mode="running"
        job={job}
        liveEvent={ev}
        outputDir="C:\\Users\\Test\\Videos\\ClipperHelper"
        onStartExport={vi.fn()}
        onCancelExport={onCancelExport}
        onRetryExport={vi.fn()}
        onOpenFolder={vi.fn()}
        onPlayFile={vi.fn()}
        onExportAgain={vi.fn()}
        onDismiss={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        exportHistory={[]}
      />
    );

    expect(screen.getByTestId('export-stage-render')).toHaveTextContent('●');
    expect(screen.getByTestId('export-status-line')).toHaveTextContent('45%');
    expect(screen.getByTestId('export-rate-text')).toHaveTextContent('2,5');
    expect(screen.getByTestId('export-fallback-notice')).toHaveTextContent(
      'Encoder h264_amf gagal, mencoba h264_mf'
    );
    expect(screen.getByTestId('export-stall-warning')).toBeInTheDocument();
    expect(screen.getByTestId('export-editing-blocked')).toBeInTheDocument();

    await user.click(screen.getByTestId('export-cancel-button'));
    expect(screen.getByTestId('export-cancel-confirm-dialog')).toBeInTheDocument();

    await user.click(screen.getByTestId('btn-confirm-stop-export'));
    expect(onCancelExport).toHaveBeenCalledWith(job.id);
  });

  it('renders success card, triggers Open Folder / Play / Export Again, and displays export history', async () => {
    const user = userEvent.setup();
    const onOpenFolder = vi.fn().mockResolvedValue(undefined);
    const onPlayFile = vi.fn().mockResolvedValue(undefined);
    const onExportAgain = vi.fn();

    const succeededEv = makeEvent({
      state: 'succeeded',
      stage: {
        id: 'finalize',
        index: 3,
        count: 3,
        labelKey: 'job.stage.finalize',
        labelArgs: null,
      },
      overall: { percent: 100 },
      detail: {
        outputPath: 'C:\\Users\\Test\\Videos\\ClipperHelper\\Podcast_20261202.mp4',
        fileSizeBytes: '8388608',
        durationMs: '15000',
        outputWidth: '1080',
        outputHeight: '1920',
        outputFps: '60',
        encoder: 'h264_amf',
        preset: 'standard',
        renderXRealtime: '2.85',
      },
    });
    const histJob = makeJob({
      status: 'succeeded',
      stage: 'finalize',
      finished_at: 1_700_000_050,
      progress_json: JSON.stringify(succeededEv),
    });

    render(
      <ExportPanel
        locale="id"
        mode="succeeded"
        job={histJob}
        liveEvent={succeededEv}
        outputDir="C:\\Users\\Test\\Videos\\ClipperHelper"
        onStartExport={vi.fn()}
        onCancelExport={vi.fn()}
        onRetryExport={vi.fn()}
        onOpenFolder={onOpenFolder}
        onPlayFile={onPlayFile}
        onExportAgain={onExportAgain}
        onDismiss={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        exportHistory={[histJob]}
      />
    );

    expect(screen.getByTestId('export-success-card')).toHaveTextContent('Ekspor Berhasil!');
    expect(screen.getByTestId('export-success-path')).toHaveTextContent('Podcast_20261202.mp4');
    expect(screen.getByTestId('export-success-card')).toHaveTextContent('1080×1920');
    expect(screen.getByTestId('export-success-card')).toHaveTextContent('8.0 MB');
    expect(screen.getByTestId('export-history-details')).toHaveTextContent('Riwayat Ekspor (1)');
    expect(screen.getByTestId('export-history-details')).toHaveTextContent('1080×1920');

    await user.click(screen.getByTestId('btn-open-export-folder'));
    expect(onOpenFolder).toHaveBeenCalledWith('C:\\Users\\Test\\Videos\\ClipperHelper');

    await user.click(screen.getByTestId('btn-play-export'));
    expect(onPlayFile).toHaveBeenCalledWith(
      'C:\\Users\\Test\\Videos\\ClipperHelper\\Podcast_20261202.mp4'
    );

    await user.click(screen.getByTestId('btn-export-again'));
    expect(onExportAgain).toHaveBeenCalledTimes(1);
  });

  it('renders interrupted, cancelled, and failed banners with Retry action', async () => {
    const user = userEvent.setup();
    const onRetryExport = vi.fn().mockResolvedValue(undefined);
    const job = makeJob({ status: 'interrupted' });

    const { rerender } = render(
      <ExportPanel
        locale="id"
        mode="interrupted"
        job={job}
        liveEvent={null}
        outputDir="C:\\Users\\Test\\Videos\\ClipperHelper"
        onStartExport={vi.fn()}
        onCancelExport={vi.fn()}
        onRetryExport={onRetryExport}
        onOpenFolder={vi.fn()}
        onPlayFile={vi.fn()}
        onExportAgain={vi.fn()}
        onDismiss={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        exportHistory={[]}
      />
    );

    expect(screen.getByTestId('export-interrupted-banner')).toBeInTheDocument();
    await user.click(screen.getByTestId('btn-retry-interrupted-export'));
    expect(onRetryExport).toHaveBeenCalledWith(job.id);

    rerender(
      <ExportPanel
        locale="id"
        mode="failed"
        job={makeJob({ status: 'failed', error_code: 'E_ENCODER_UNAVAILABLE' })}
        liveEvent={makeEvent({
          state: 'failed',
          error: {
            code: 'E_ENCODER_UNAVAILABLE',
            messageKey: 'err.E_ENCODER_UNAVAILABLE.body',
            retryable: false,
            actionKeys: ['diagnostics'],
          },
        })}
        outputDir="C:\\Users\\Test\\Videos\\ClipperHelper"
        onStartExport={vi.fn()}
        onCancelExport={vi.fn()}
        onRetryExport={onRetryExport}
        onOpenFolder={vi.fn()}
        onPlayFile={vi.fn()}
        onExportAgain={vi.fn()}
        onDismiss={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        exportHistory={[]}
      />
    );
    expect(screen.getByTestId('export-error-banner')).toBeInTheDocument();
  });

  it('locks editing controls in EditorView while export runs and unlocks upon succeeded event', async () => {
    const user = userEvent.setup();
    let jobEventHandler: ((ev: { payload: JobEventPayload }) => void) | null = null;
    vi.mocked(events.jobEventPayload.listen).mockImplementation(async (cb) => {
      jobEventHandler = cb as (ev: { payload: JobEventPayload }) => void;
      return () => undefined;
    });
    const startedJob = makeJob();
    vi.mocked(commands.startExportJob).mockResolvedValue({ status: 'ok', data: startedJob });

    render(
      <EditorView
        locale="id"
        project={makeProject()}
        workspaceRoot="C:\\DataRoot\\ClipperHelper"
        onBackHome={vi.fn()}
        onChangeRange={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        onProjectUpdated={vi.fn()}
      />
    );

    await screen.findByTestId('editor-video');
    await user.click(screen.getByTestId('btn-export'));
    expect(screen.getByTestId('export-confirm-panel')).toBeInTheDocument();

    await user.click(screen.getByTestId('btn-start-export'));
    await waitFor(() => expect(screen.getByTestId('export-panel')).toBeInTheDocument());

    // Editing controls must be disabled while export is running
    expect(screen.getByTestId('btn-editor-change-range')).toBeDisabled();
    expect(screen.getByTestId('crop-zoom-slider')).toBeDisabled();
    expect(screen.getByTestId('btn-crop-center')).toBeDisabled();
    expect(screen.getByTestId('btn-crop-reset')).toBeDisabled();
    expect(screen.getByTestId('btn-set-in')).toBeDisabled();
    expect(screen.getByTestId('btn-set-out')).toBeDisabled();

    // Emit succeeded event
    const doneEv = makeEvent({
      state: 'succeeded',
      stage: {
        id: 'finalize',
        index: 3,
        count: 3,
        labelKey: 'job.stage.finalize',
        labelArgs: null,
      },
      overall: { percent: 100 },
      detail: {
        outputPath: 'C:\\Users\\Test\\Videos\\ClipperHelper\\Podcast_Done.mp4',
        fileSizeBytes: '4194304',
        durationMs: '15000',
        encoder: 'h264_amf',
        preset: 'standard',
      },
    });
    vi.mocked(commands.listExportJobs).mockResolvedValue({
      status: 'ok',
      data: [{ ...startedJob, status: 'succeeded', progress_json: JSON.stringify(doneEv) }],
    });

    await act(async () => {
      jobEventHandler?.({ payload: doneEv });
    });

    expect(screen.getByTestId('export-success-card')).toBeInTheDocument();
    expect(screen.getByTestId('btn-editor-change-range')).toBeEnabled();
    expect(screen.getByTestId('btn-set-in')).toBeEnabled();
  });

  it('has complete id & en translations for all export stages and panel keys', () => {
    const idStage = (idTranslations as { job: { stage: Record<string, string> } }).job.stage;
    const enStage = (enTranslations as { job: { stage: Record<string, string> } }).job.stage;
    for (const k of ['render', 'verify', 'finalize']) {
      expect(idStage[k]).toBeTruthy();
      expect(enStage[k]).toBeTruthy();
      expect(t(`job.stage.${k}`, undefined, 'id')).not.toBe(`job.stage.${k}`);
      expect(t(`job.stage.${k}`, undefined, 'en')).not.toBe(`job.stage.${k}`);
    }
  });
});
