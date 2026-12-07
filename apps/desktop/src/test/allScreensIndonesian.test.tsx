import { DEFAULT_LOCALE } from '@clipper-helper/i18n';
import type { Composition } from '@clipper-helper/shared';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { AboutView } from '../components/AboutView';
import { ComponentsView } from '../components/ComponentsView';
import { DiagnosticsView } from '../components/DiagnosticsView';
import { EditorCaptionPanel } from '../components/EditorCaptionPanel';
import { EditorView } from '../components/EditorView';
import { ExportPanel } from '../components/ExportPanel';
import { FirstRunNoticeModal } from '../components/FirstRunNoticeModal';
import { HomeView } from '../components/HomeView';
import { RangePickerView } from '../components/RangePickerView';
import { SettingsView } from '../components/SettingsView';
import { defaultCropRect } from '../editor/cropMath';
import {
  commands,
  ComponentsOverview,
  JobRecord,
  ProjectMediaInfo,
  ProjectRecord,
  SettingsOverview,
} from '../ipc/bindings';
import { formatDurationRangeSeconds } from '../utils/etaFormat';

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

vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: vi.fn(),
  save: vi.fn(),
}));

vi.mock('../components/DevPanel', () => ({
  DevPanel: () => null,
}));

vi.mock('../ipc/bindings', async () => {
  const actual = await vi.importActual<typeof import('../ipc/bindings')>('../ipc/bindings');
  return {
    ...actual,
    events: {
      ...actual.events,
      probeProgressEvent: { listen: vi.fn().mockResolvedValue(() => undefined) },
      jobEventPayload: { listen: vi.fn().mockResolvedValue(() => undefined) },
      thumbnailProgressEvent: { listen: vi.fn().mockResolvedValue(() => undefined) },
      componentInstallProgressEvent: { listen: vi.fn().mockResolvedValue(() => undefined) },
    },
    commands: {
      ...actual.commands,
      getAppInfo: vi.fn(),
      getWorkspaceStatus: vi.fn(),
      getCrashRecoveryStatus: vi.fn(),
      getComponentsOverview: vi.fn(),
      getSettingsOverview: vi.fn(),
      getAboutInfo: vi.fn(),
      openBetaGuide: vi.fn(),
      fetchComponentsManifest: vi.fn(),
      listRecentProjects: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      listJobs: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      listErrorEvents: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      generateDiagnosticsReport: vi.fn().mockResolvedValue({
        status: 'ok',
        data: {
          report_id: 'CH-1111-2222',
          ringkasan_bytes: 28,
          preview_text: '# ClipperHelper Report\nOK',
          preview_bytes: 28,
          preview_truncated: false,
          full_text: '# ClipperHelper Report\nOK',
          full_bytes: 28,
          full_truncated: false,
          error_count: 0,
        },
      }),
      getProject: vi.fn(),
      getProjectMedia: vi.fn(),
      generateProjectThumbnails: vi.fn().mockResolvedValue({
        status: 'ok',
        data: {
          cache_key: 'k',
          source_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
          interval_secs: 2,
          width_px: 160,
          duration_ms: 30_000,
          frame_rel_paths: [],
          total_bytes: 0,
        },
      }),
      cancelProjectThumbnails: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      estimateCaptionsEta: vi.fn().mockResolvedValue({
        status: 'ok',
        data: {
          clipAudioSeconds: 15,
          modelId: 'small-q5_1',
          seconds: 45,
          lowSeconds: 35,
          highSeconds: 60,
          confidence: 'medium',
          source: 'prior_range',
          downgradeSuggested: false,
          suggestedLighterModel: null,
        },
      }),
      getPreviewConfig: vi.fn().mockResolvedValue({
        bridge_url: 'https://clipper-bridge.vercel.app',
        bridge_protocol_version: 1,
        control_video_id: 'aqz-KE-bpKQ',
        ready_timeout_ms: 6000,
        max_range_seconds: 300,
        download_prior_rt_factor: 1.66,
        download_prior_startup_seconds: 10,
        can_force_timecode_only: false,
      }),
    },
  };
});

/**
 * Known English UI phrases/labels carried over from earlier milestones or accidental fallbacks.
 * Any match in a rendered screen at `locale = 'id'` fails CI immediately.
 */
const ENGLISH_UI_DENYLIST: RegExp[] = [
  /Frame & Crop/i,
  /Auto Captions/i,
  /Show captions/i,
  /\bRegenerate\b/,
  /Words & Timestamps/i,
  /Caption Style & Layout/i,
  /Open folder/i,
  /Estimated time/i,
  /Generate captions/i,
  /Display Language/i,
  /Recent Errors/i,
  /Report Preview/i,
  /\bSelect range\b/i,
  /Back to Home/i,
  /App Data Location/i,
  /Video Encoder \(Lazy Chain\)/i,
  /\b35 s\b/,
  /\b1 min\b/,
  /\bClean\b/,
  /\bBold\b/,
  /\bBox\b/,
  /\bPlay\b/,
];

function assertNoEnglishUiText(container: HTMLElement, screenName: string): void {
  const collected: string[] = [container.textContent ?? ''];
  container.querySelectorAll('[aria-label], [placeholder], [title], [alt]').forEach((el) => {
    for (const attr of ['aria-label', 'placeholder', 'title', 'alt']) {
      const v = el.getAttribute(attr);
      if (v) collected.push(v);
    }
  });
  const combined = collected.join(' | ');
  for (const rx of ENGLISH_UI_DENYLIST) {
    expect(combined, `${screenName} matched English denylist ${String(rx)}`).not.toMatch(rx);
  }
}

const TEST_PROJECT_ID = '22222222-2222-4222-8222-222222222222';

function makeProject(): ProjectRecord {
  return {
    id: TEST_PROJECT_ID,
    title: 'Uji Bahasa Indonesia',
    channel: 'Channel Nusantara',
    source_provider: 'youtube',
    source_video_id: 'aqz-KE-bpKQ',
    source_url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ',
    duration_seconds: 180,
    live_status: 'not_live',
    preview_mode: 'embed',
    suggested_start_seconds: null,
    range_start_ms: 10_000,
    range_end_ms: 25_000,
    status: 'downloaded',
    composition_hash: 'hash-id',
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
      enabled: true,
      status: 'ready',
      language: 'id',
      words: [
        { id: 'w1', t0: 0, t1: 500, text: 'Halo', timingSource: 'dtw' },
        { id: 'w2', t0: 500, t1: 1100, text: 'teman', timingSource: 'dtw' },
      ],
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
        offsetYPct: 16,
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
    composition_hash: 'hash-id',
    max_clip_seconds: 180,
  };
}

function makeOverview(): ComponentsOverview {
  return {
    diagnostics: {
      custom_ffmpeg: {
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
      pending_deferred_deletes: 0,
      components: [
        {
          component: 'ffmpeg',
          kind: 'bin',
          current_version: 'n9.0.2',
          previous_version: null,
          bundled_version: 'n9.0.2',
          can_rollback_to_bundled: false,
          active_source: 'bundled',
          active_path: 'bin/ffmpeg/n9.0.2/ffmpeg.exe',
          versions: [],
          missing_advice: null,
        },
      ],
    },
    required_components: ['ffmpeg'],
    manifest: null,
    manifest_url_config: {
      url: 'https://example.invalid/manifest.json',
      sig_url: 'https://example.invalid/manifest.json.sig',
      can_override_in_ui: false,
    },
    disk_space: {
      available_bytes: 10_000_000_000,
      required_bytes: 1_000_000_000,
      sufficient: true,
      data_root_redacted: '<LOCALAPPDATA>\\ClipperHelper',
      is_default_data_root: true,
      is_onedrive: false,
    },
    speech_model: {
      active_model: 'base',
      recommended_model: 'base',
      is_user_override: false,
      downgrade_suggested: false,
      suggested_lighter_model: null,
      consecutive_slow_runs: 0,
      options: [],
    },
    auto_update_check_enabled: false,
  };
}

function makeSettings(): SettingsOverview {
  return {
    language: 'id',
    speech_state: {
      active_model: 'base',
      recommended_model: 'base',
      is_user_override: false,
      downgrade_suggested: false,
      suggested_lighter_model: null,
      consecutive_slow_runs: 0,
      options: [
        { id: 'base', manifest_component: 'ggml-base.bin', min_ram_gb: 2, speed_tier: 'very_fast' },
        {
          id: 'small-q5_1',
          manifest_component: 'ggml-small-q5_1.bin',
          min_ram_gb: 8,
          speed_tier: 'balanced',
        },
      ],
    },
    encoder_status: {
      chain_order: ['h264_nvenc', 'h264_mf'],
      cached_encoder: null,
      cached_fingerprint: null,
      current_fingerprint: 'fp1234567890abcdef',
      fingerprint_matches: false,
      is_windows_n_kn: false,
      fallback_history: [],
    },
    hardware: {
      cpu_model: 'Test CPU',
      physical_cores: 4,
      logical_cores: 8,
      ram_bytes: 16 * 1024 * 1024 * 1024,
      windows_product: 'Windows 11',
      windows_display_version: '23H2',
      windows_build: '22631',
      is_windows_n_kn: false,
      webview2_version: '130.0',
      system_locale: 'id-ID',
      timezone: 'Asia/Jakarta',
      ac_power: true,
      power_plan: 'Balanced',
      gpus: [],
      fingerprint: 'fp1234567890abcdef',
    },
    data_root_redacted: '<LOCALAPPDATA>\\ClipperHelper',
    is_default_data_root: true,
    is_onedrive: false,
    first_run_notice_accepted: true,
  };
}

describe('All top-level screens render Indonesian by default with zero English leakage', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(commands.getAppInfo).mockResolvedValue({
      name: 'ClipperHelper',
      version: '0.1.0-beta.1',
      platform: 'windows',
    });
    vi.mocked(commands.getWorkspaceStatus).mockResolvedValue({
      is_initialized: true,
      root: 'C:\\Users\\test\\AppData\\Local\\ClipperHelper',
      error_code: null,
      error_message: null,
      configured_root_unreachable: false,
      unreachable_root_redacted: null,
    });
    vi.mocked(commands.getCrashRecoveryStatus).mockResolvedValue({
      unclean_shutdown_detected: false,
      previous_started_at: null,
      crash_record: null,
      banner_dismissed: true,
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'ok',
      data: makeOverview(),
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: makeSettings(),
    });
    vi.mocked(commands.getAboutInfo).mockResolvedValue({
      status: 'ok',
      data: {
        app_name: 'ClipperHelper',
        version: '0.1.0-beta.1',
        build_id: 'beta0test',
        platform: 'windows',
        data_root_redacted: '<LOCALAPPDATA>\\ClipperHelper',
        is_default_data_root: true,
        beta_guide_url:
          'https://github.com/mdwipasha/clipper-helper/blob/main/docs/qa/BETA_GUIDE_ID.md',
        manifest_url:
          'https://github.com/mdwipasha/clipper-helper-releases/releases/download/manifest-beta/manifest.json',
        ffmpeg_source_info: 'Build FFmpeg LGPLv3 terkelola.',
        ffmpeg_override_active: false,
        ffmpeg_override_path_redacted: null,
        third_party_notices: 'FFmpeg (LGPLv3) - yt-dlp (Unlicense) - whisper.cpp (MIT)',
        components: [
          {
            component: 'ffmpeg',
            kind: 'bin',
            version: 'n9.0.2',
            status: 'installed',
            active_source: 'managed',
          },
        ],
      },
    });
    vi.mocked(commands.fetchComponentsManifest).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_NET_OFFLINE',
        message_key: 'err.E_NET_OFFLINE.body',
        message: 'offline',
        detail: 'offline',
        disk_bounds: null,
      },
    });
    vi.mocked(commands.estimateCaptionsEta).mockResolvedValue({
      status: 'ok',
      data: {
        clipAudioSeconds: 15,
        modelId: 'small-q5_1',
        seconds: 45,
        lowSeconds: 35,
        highSeconds: 60,
        confidence: 'medium',
        source: 'prior_range',
        downgradeSuggested: false,
        suggestedLighterModel: null,
      },
    });
    vi.mocked(commands.listJobs).mockResolvedValue({ status: 'ok', data: [] });
    vi.mocked(commands.listRecentProjects).mockResolvedValue({ status: 'ok', data: [] });
    vi.mocked(commands.listErrorEvents).mockResolvedValue({ status: 'ok', data: [] });
    vi.mocked(commands.generateDiagnosticsReport).mockResolvedValue({
      status: 'ok',
      data: {
        report_id: 'CH-1111-2222',
        ringkasan_bytes: 28,
        preview_text: '# ClipperHelper Report\nOK',
        preview_bytes: 28,
        preview_truncated: false,
        full_text: '# ClipperHelper Report\nOK',
        full_bytes: 28,
        full_truncated: false,
        error_count: 0,
      },
    });
    vi.mocked(commands.generateProjectThumbnails).mockResolvedValue({
      status: 'ok',
      data: {
        cache_key: 'k',
        source_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
        interval_secs: 2,
        width_px: 160,
        duration_ms: 30_000,
        frame_rel_paths: [],
        total_bytes: 0,
      },
    });
    vi.mocked(commands.cancelProjectThumbnails).mockResolvedValue({ status: 'ok', data: true });
    vi.mocked(commands.getProjectMedia).mockResolvedValue({
      status: 'ok',
      data: makeMedia(),
    });
  });

  it('uses id as DEFAULT_LOCALE and formats Indonesian ETA ranges', () => {
    expect(DEFAULT_LOCALE).toBe('id');
    const formatted = formatDurationRangeSeconds(35, 60, 'id');
    expect(formatted).toContain('dtk');
    expect(formatted).toContain('mnt');
    expect(formatted).not.toMatch(/\bs\b|\bmin\b/i);
  });

  it('renders App root shell and Home, Components, Diagnostics, Settings in Indonesian', async () => {
    const { container, unmount } = render(<App />);
    await waitFor(() => expect(screen.getAllByText('Beranda').length).toBeGreaterThanOrEqual(1));
    assertNoEnglishUiText(container, 'App default Home');
    unmount();

    const home = render(
      <HomeView
        locale="id"
        overview={makeOverview()}
        settings={makeSettings()}
        onNavigate={vi.fn()}
      />
    );
    assertNoEnglishUiText(home.container, 'HomeView');
    home.unmount();

    const comp = render(
      <ComponentsView
        locale="id"
        overview={makeOverview()}
        onRefreshOverview={vi.fn(async () => undefined)}
        onOpenDiagnostics={vi.fn()}
      />
    );
    assertNoEnglishUiText(comp.container, 'ComponentsView');
    comp.unmount();

    const diag = render(
      <DiagnosticsView
        locale="id"
        crashStatus={null}
        onDismissCrashBanner={vi.fn(async () => undefined)}
        onNavigateToDiagnostics={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Salin laporan')).toBeInTheDocument());
    assertNoEnglishUiText(diag.container, 'DiagnosticsView');
    diag.unmount();

    const settings = render(
      <SettingsView
        locale="id"
        settings={makeSettings()}
        onUpdated={vi.fn()}
        onOpenDiagnostics={vi.fn()}
      />
    );
    assertNoEnglishUiText(settings.container, 'SettingsView');
    settings.unmount();

    const about = render(<AboutView locale="id" />);
    await waitFor(() => expect(screen.getByTestId('about-view')).toBeInTheDocument());
    assertNoEnglishUiText(about.container, 'AboutView');
    about.unmount();

    const modal = render(
      <FirstRunNoticeModal
        locale="id"
        isFirstRunBlocking={true}
        isSaving={false}
        onAcknowledge={vi.fn()}
      />
    );
    assertNoEnglishUiText(modal.container, 'FirstRunNoticeModal');
    modal.unmount();
  });

  it('renders RangePicker, Editor, Captions (Bersih/Tebal/Kotak + ETA), and ExportPanel in Indonesian', async () => {
    const user = userEvent.setup();
    const project = makeProject();

    const range = render(
      <RangePickerView
        locale="id"
        project={project}
        previewConfig={{
          bridge_url: 'https://clipper-bridge.vercel.app',
          bridge_protocol_version: 1,
          control_video_id: 'aqz-KE-bpKQ',
          ready_timeout_ms: 6000,
          max_range_seconds: 300,
          download_prior_rt_factor: 1.66,
          download_prior_startup_seconds: 10,
          can_force_timecode_only: false,
        }}
        projectJob={null}
        projectJobEvent={null}
        busyJobError={null}
        onBackHome={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        onOpenComponents={vi.fn()}
        onProjectUpdated={vi.fn()}
        onStartGenerate={vi.fn(async () => null)}
        onCancelJob={vi.fn(async () => undefined)}
        onRetryJob={vi.fn(async () => null)}
        onOpenEditor={vi.fn()}
      />
    );
    assertNoEnglishUiText(range.container, 'RangePickerView');
    range.unmount();

    const editor = render(
      <EditorView
        locale="id"
        project={project}
        workspaceRoot="C:\\Users\\test\\AppData\\Local\\ClipperHelper"
        onBackHome={vi.fn()}
        onChangeRange={vi.fn()}
        onOpenDiagnostics={vi.fn()}
        onProjectUpdated={vi.fn()}
      />
    );
    await waitFor(() =>
      expect(screen.getByTestId('tab-frame')).toHaveTextContent('Bingkai & Crop')
    );
    assertNoEnglishUiText(editor.container, 'EditorView (Frame tab)');

    await user.click(screen.getByTestId('tab-captions'));
    await waitFor(() => expect(screen.getByTestId('editor-caption-panel')).toBeInTheDocument());
    await waitFor(() =>
      expect(screen.getByTestId('captions-eta-estimate')).toHaveTextContent('Estimasi waktu:')
    );
    expect(screen.getByTestId('btn-preset-bersih')).toHaveTextContent('Bersih');
    expect(screen.getByTestId('btn-preset-tebal')).toHaveTextContent('Tebal');
    expect(screen.getByTestId('btn-preset-kotak')).toHaveTextContent('Kotak');
    assertNoEnglishUiText(editor.container, 'EditorView (Captions tab)');
    editor.unmount();

    const cap = render(
      <EditorCaptionPanel
        locale="id"
        composition={makeComposition()}
        playheadOutputMs={0}
        etaPreview={{
          clipAudioSeconds: 15,
          modelId: 'small-q5_1',
          seconds: 45,
          lowSeconds: 35,
          highSeconds: 60,
          confidence: 'medium',
          source: 'prior_range',
          downgradeSuggested: false,
          suggestedLighterModel: null,
        }}
        captionJob={null}
        captionLiveEvent={null}
        captionBusyError={null}
        accuratePreviewLoading={false}
        accuratePreviewOutcome={null}
        accuratePreviewUrl={null}
        accuratePreviewError={null}
        editingDisabled={false}
        onDispatch={vi.fn()}
        onGenerateCaptions={vi.fn(async () => undefined)}
        onCancelCaptions={vi.fn(async () => undefined)}
        onSeekToOutputMs={vi.fn()}
        onRunAccuratePreview={vi.fn(async () => undefined)}
        onCloseAccuratePreview={vi.fn()}
        onOpenDiagnostics={vi.fn()}
      />
    );
    assertNoEnglishUiText(cap.container, 'EditorCaptionPanel');
    cap.unmount();

    const succeededJob: JobRecord = {
      id: 'exp-job-1',
      project_id: TEST_PROJECT_ID,
      kind: 'export',
      status: 'succeeded',
      stage: 'finalize',
      progress_json: JSON.stringify({
        jobId: 'exp-job-1',
        projectId: TEST_PROJECT_ID,
        kind: 'export',
        state: 'succeeded',
        stage: {
          id: 'finalize',
          index: 2,
          count: 3,
          labelKey: 'job.stage.finalize',
          labelArgs: null,
        },
        stageProgress: { done: 1, total: 1, unit: 'items' },
        overall: { percent: 100 },
        rate: { value: 2.0, unit: 'realtime', smoothed: false },
        eta: null,
        detail: {
          outputPath: 'C:\\Users\\test\\Videos\\ClipperHelper\\clip.mp4',
          width: '1080',
          height: '1920',
          fps: '60',
          codec: 'h264',
          sizeBytes: '2048000',
          durationMs: '15000',
          encoder: 'h264_mf',
        },
        error: null,
        ts: 1_700_000_010_000,
      }),
      error_code: null,
      error_detail: null,
      idempotency_key: 'exp-k1',
      attempt: 1,
      created_at: 1_700_000_000,
      started_at: 1_700_000_001,
      finished_at: 1_700_000_010,
    };

    const exp = render(
      <ExportPanel
        locale="id"
        mode="succeeded"
        job={succeededJob}
        liveEvent={null}
        outputDir="%USERPROFILE%\\Videos\\ClipperHelper"
        exportHistory={[]}
        onStartExport={vi.fn(async () => undefined)}
        onCancelExport={vi.fn(async () => undefined)}
        onRetryExport={vi.fn(async () => undefined)}
        onOpenFolder={vi.fn(async () => undefined)}
        onPlayFile={vi.fn(async () => undefined)}
        onExportAgain={vi.fn()}
        onDismiss={vi.fn()}
        onOpenDiagnostics={vi.fn()}
      />
    );
    expect(screen.getByText('Buka folder')).toBeInTheDocument();
    expect(screen.getByTestId('btn-play-export')).toHaveTextContent('Putar');
    assertNoEnglishUiText(exp.container, 'ExportPanel');
    exp.unmount();
  });
});
