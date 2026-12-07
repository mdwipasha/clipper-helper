import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { commands, SettingsOverview } from '../ipc/bindings';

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
      probeProgressEvent: {
        listen: vi.fn().mockResolvedValue(() => undefined),
      },
      jobEventPayload: {
        listen: vi.fn().mockResolvedValue(() => undefined),
      },
      thumbnailProgressEvent: {
        listen: vi.fn().mockResolvedValue(() => undefined),
      },
    },
    commands: {
      ...actual.commands,
      getAppInfo: vi.fn(),
      getWorkspaceStatus: vi.fn(),
      useDefaultDataRoot: vi.fn(),
      getCrashRecoveryStatus: vi.fn(),
      getComponentsOverview: vi.fn(),
      getSettingsOverview: vi.fn(),
      updateSettings: vi.fn(),
      getAboutInfo: vi.fn(),
      openBetaGuide: vi.fn(),
      fetchComponentsManifest: vi.fn(),
      listRecentProjects: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      listJobs: vi.fn().mockResolvedValue({ status: 'ok', data: [] }),
      getProject: vi.fn(),
      getProjectMedia: vi.fn(),
      generateProjectThumbnails: vi.fn(),
      cancelProjectThumbnails: vi.fn().mockResolvedValue({ status: 'ok', data: true }),
      cancelJob: vi.fn(),
      retryJob: vi.fn(),
      startGenerateJob: vi.fn(),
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

describe('App startup DataRoot recovery', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('shows actionable recovery screen when configured DataRoot is unreachable and recovers via default location', async () => {
    const user = userEvent.setup();

    vi.mocked(commands.getAppInfo).mockResolvedValue({
      name: 'ClipperHelper',
      version: '0.1.0',
      platform: 'windows',
    });
    vi.mocked(commands.getCrashRecoveryStatus).mockResolvedValue({
      unclean_shutdown_detected: false,
      previous_started_at: null,
      crash_record: null,
      banner_dismissed: false,
    });
    vi.mocked(commands.getWorkspaceStatus)
      .mockResolvedValueOnce({
        is_initialized: false,
        root: null,
        error_code: 'E_APP_INIT_FAILED',
        error_message: 'Configured data root is unreachable',
        configured_root_unreachable: true,
        unreachable_root_redacted: 'Q:\\MissingDrive\\ClipperHelper',
      })
      .mockResolvedValueOnce({
        is_initialized: true,
        root: 'C:\\Users\\test\\AppData\\Local\\ClipperHelper-Dev',
        error_code: null,
        error_message: null,
        configured_root_unreachable: false,
        unreachable_root_redacted: null,
      });

    vi.mocked(commands.useDefaultDataRoot).mockResolvedValue({
      status: 'ok',
      data: {
        is_initialized: true,
        root: 'C:\\Users\\test\\AppData\\Local\\ClipperHelper-Dev',
        error_code: null,
        error_message: null,
        configured_root_unreachable: false,
        unreachable_root_redacted: null,
      },
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: 'noop',
        detail: 'noop',
        disk_bounds: null,
      },
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: 'noop',
        detail: 'noop',
        disk_bounds: null,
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

    render(<App />);

    const screenBox = await screen.findByTestId('unreachable-dataroot-screen');
    expect(screenBox).toHaveTextContent(
      'Folder data tidak ditemukan — sambungkan drive atau gunakan lokasi bawaan'
    );
    expect(screenBox).toHaveTextContent('Q:\\MissingDrive\\ClipperHelper');

    await user.click(screen.getByRole('button', { name: 'Gunakan lokasi bawaan' }));
    await waitFor(() => expect(commands.useDefaultDataRoot).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.queryByTestId('unreachable-dataroot-screen')).not.toBeInTheDocument()
    );
  });

  it('shows global header activity chip across tabs and navigates back to active project', async () => {
    const user = userEvent.setup();
    vi.mocked(commands.getAppInfo).mockResolvedValue({
      name: 'ClipperHelper',
      version: '0.1.0',
      platform: 'windows',
    });
    vi.mocked(commands.getCrashRecoveryStatus).mockResolvedValue({
      unclean_shutdown_detected: false,
      previous_started_at: null,
      crash_record: null,
      banner_dismissed: false,
    });
    vi.mocked(commands.getWorkspaceStatus).mockResolvedValue({
      is_initialized: true,
      root: 'C:\\Users\\test\\AppData\\Local\\ClipperHelper-Dev',
      error_code: null,
      error_message: null,
      configured_root_unreachable: false,
      unreachable_root_redacted: null,
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: 'noop',
        detail: 'noop',
        disk_bounds: null,
      },
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: 'noop',
        detail: 'noop',
        disk_bounds: null,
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
    vi.mocked(commands.listJobs).mockResolvedValue({
      status: 'ok',
      data: [
        {
          id: 'job-active-1',
          project_id: 'proj-chip-1',
          kind: 'generate',
          status: 'running',
          stage: 'download',
          progress_json: null,
          error_code: null,
          error_detail: null,
          idempotency_key: null,
          attempt: 1,
          created_at: 1_700_000_000,
          started_at: 1_700_000_001,
          finished_at: null,
        },
      ],
    });
    vi.mocked(commands.getProject).mockResolvedValue({
      status: 'ok',
      data: {
        id: 'proj-chip-1',
        title: 'Chip Target Project',
        channel: 'Ch',
        source_provider: 'youtube',
        source_video_id: 'aqz-KE-bpKQ',
        source_url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ',
        duration_seconds: 120,
        live_status: 'not_live',
        preview_mode: 'timecode_only',
        suggested_start_seconds: null,
        range_start_ms: 10_000,
        range_end_ms: 40_000,
        status: 'ranged',
        composition_hash: null,
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
      },
    });

    render(<App />);

    // Navigate away to Pengaturan tab; global activity chip stays visible
    await user.click(screen.getByRole('button', { name: 'Pengaturan' }));
    const chip = await screen.findByTestId('global-job-activity-chip');
    expect(chip).toHaveTextContent('Mengunduh klip');

    await user.click(chip);
    await waitFor(() => {
      expect(commands.getProject).toHaveBeenCalledWith('proj-chip-1');
    });
    expect(await screen.findByTestId('range-picker-view')).toHaveTextContent('Chip Target Project');
  });

  it('opens EditorView directly when selecting a downloaded/edited project from Proyek terakhir', async () => {
    const user = userEvent.setup();
    vi.mocked(commands.getAppInfo).mockResolvedValue({
      name: 'ClipperHelper',
      version: '0.1.0',
      platform: 'windows',
    });
    vi.mocked(commands.getCrashRecoveryStatus).mockResolvedValue({
      unclean_shutdown_detected: false,
      previous_started_at: null,
      crash_record: null,
      banner_dismissed: false,
    });
    vi.mocked(commands.getWorkspaceStatus).mockResolvedValue({
      is_initialized: true,
      root: 'C:\\DataRoot\\ClipperHelper',
      error_code: null,
      error_message: null,
      configured_root_unreachable: false,
      unreachable_root_redacted: null,
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'ok',
      data: null as never,
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: null as never,
    });
    vi.mocked(commands.fetchComponentsManifest).mockResolvedValue({
      status: 'ok',
      data: null as never,
    });
    vi.mocked(commands.listRecentProjects).mockResolvedValue({
      status: 'ok',
      data: [
        {
          id: 'proj-edited-1',
          title: 'Siap Diedit Dari Beranda',
          channel: 'Ch',
          source_provider: 'youtube',
          source_video_id: 'aqz-KE-bpKQ',
          source_url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ',
          duration_seconds: 120,
          live_status: 'not_live',
          preview_mode: 'timecode_only',
          suggested_start_seconds: null,
          range_start_ms: 10_000,
          range_end_ms: 40_000,
          status: 'edited',
          composition_hash: 'abc123',
          created_at: 1_700_000_000,
          updated_at: 1_700_000_000,
        },
      ],
    });
    vi.mocked(commands.getProjectMedia).mockResolvedValue({
      status: 'ok',
      data: {
        project_id: 'proj-edited-1',
        playable_rel_path: null,
        source_rel_path: 'cache/youtube/aqz-KE-bpKQ/src.mp4',
        proxy_rel_path: null,
        using_proxy: false,
        media_missing: true,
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
        composition_json: '{}',
        composition_hash: 'abc123',
        max_clip_seconds: 180,
      },
    });

    render(<App />);
    const itemBtn = await screen.findByRole('button', { name: /Siap Diedit Dari Beranda/ });
    await user.click(itemBtn);
    expect(await screen.findByTestId('editor-view')).toHaveTextContent('Siap Diedit Dari Beranda');
  });

  function makeFirstRunSettings(): SettingsOverview {
    return {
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
        chain_order: ['h264_nvenc', 'h264_mf'],
        cached_encoder: null,
        cached_fingerprint: null,
        current_fingerprint: 'fp-1',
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
        windows_display_version: '24H2',
        windows_build: '22631',
        is_windows_n_kn: false,
        webview2_version: '130.0',
        system_locale: 'id-ID',
        timezone: 'Asia/Jakarta',
        ac_power: true,
        power_plan: 'Balanced',
        gpus: [],
        fingerprint: 'fp-1',
      },
      data_root_redacted: '<LOCALAPPDATA>\\ClipperHelper',
      is_default_data_root: true,
      is_onedrive: false,
      first_run_notice_accepted: false,
    };
  }

  it('requires first-run notice acknowledgement ("Saya mengerti") and lets users re-read from Pengaturan', async () => {
    const user = userEvent.setup();
    const baseSettings = makeFirstRunSettings();

    vi.mocked(commands.getAppInfo).mockResolvedValue({
      name: 'ClipperHelper',
      version: '0.1.0-beta.1',
      platform: 'windows',
    });
    vi.mocked(commands.getCrashRecoveryStatus).mockResolvedValue({
      unclean_shutdown_detected: false,
      previous_started_at: null,
      crash_record: null,
      banner_dismissed: true,
    });
    vi.mocked(commands.getWorkspaceStatus).mockResolvedValue({
      is_initialized: true,
      root: 'C:\\Users\\test\\AppData\\Local\\ClipperHelper',
      error_code: null,
      error_message: null,
      configured_root_unreachable: false,
      unreachable_root_redacted: null,
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'error',
      error: {
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: 'noop',
        detail: 'noop',
        disk_bounds: null,
      },
    });
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: baseSettings,
    });
    vi.mocked(commands.updateSettings).mockResolvedValue({
      status: 'ok',
      data: { ...baseSettings, first_run_notice_accepted: true },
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

    render(<App />);
    const modal = await screen.findByTestId('first-run-notice-modal');
    expect(modal).toHaveTextContent('Gunakan hanya konten yang boleh kamu olah');
    expect(modal).toHaveTextContent('Unduhan YouTube berjalan di PC kamu');
    expect(modal).toHaveTextContent('Apa yang disalin oleh Diagnostik');

    await user.click(screen.getByTestId('first-run-accept-btn'));
    await waitFor(() => {
      expect(commands.updateSettings).toHaveBeenCalledWith(
        expect.objectContaining({ first_run_notice_accepted: true })
      );
      expect(screen.queryByTestId('first-run-notice-modal')).not.toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: 'Pengaturan' }));
    await user.click(await screen.findByTestId('settings-open-first-run-notice-btn'));
    expect(await screen.findByTestId('first-run-notice-modal')).toBeInTheDocument();
  });

  it('starts offline with bundled components Siap and skips automatic manifest fetch when auto_update_check_enabled is false', async () => {
    const user = userEvent.setup();
    vi.mocked(commands.getWorkspaceStatus).mockResolvedValue({
      is_initialized: true,
      root: 'C:\\Users\\Test\\AppData\\Local\\ClipperHelper',
      error_code: null,
      error_message: null,
      configured_root_unreachable: false,
      unreachable_root_redacted: null,
    });
    vi.mocked(commands.getComponentsOverview).mockResolvedValue({
      status: 'ok',
      data: {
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
          components: ['yt-dlp', 'qjs', 'ffmpeg', 'whisper-cli', 'ggml-small-q5_1.bin'].map(
            (name) => ({
              component: name,
              kind: name.startsWith('ggml-') ? 'model' : 'bin',
              current_version: '1.0.0',
              previous_version: null,
              bundled_version: '1.0.0',
              can_rollback_to_bundled: false,
              active_source: 'bundled',
              active_path: `resources/components/${name}`,
              versions: [],
              missing_advice: null,
            })
          ),
        },
        required_components: ['yt-dlp', 'qjs', 'ffmpeg', 'whisper-cli', 'ggml-small-q5_1.bin'],
        manifest: null,
        manifest_url_config: {
          url: 'https://github.com/mdwipasha/clipper-helper-releases/releases/download/manifest-beta/manifest.json',
          sig_url:
            'https://github.com/mdwipasha/clipper-helper-releases/releases/download/manifest-beta/manifest.json.sig',
          can_override_in_ui: false,
        },
        disk_space: {
          available_bytes: 20_000_000_000,
          required_bytes: 1_000_000_000,
          sufficient: true,
          data_root_redacted: '<LOCALAPPDATA>\\ClipperHelper',
          is_default_data_root: true,
          is_onedrive: false,
        },
        speech_model: {
          active_model: 'small-q5_1',
          recommended_model: 'small-q5_1',
          is_user_override: false,
          downgrade_suggested: false,
          suggested_lighter_model: null,
          consecutive_slow_runs: 0,
          options: [],
        },
        auto_update_check_enabled: false,
      },
    });
    const baseSettings = makeFirstRunSettings();
    vi.mocked(commands.getSettingsOverview).mockResolvedValue({
      status: 'ok',
      data: baseSettings,
    });
    vi.mocked(commands.updateSettings).mockResolvedValue({
      status: 'ok',
      data: { ...baseSettings, first_run_notice_accepted: true },
    });

    render(<App />);
    await screen.findByTestId('first-run-notice-modal');
    expect(commands.fetchComponentsManifest).not.toHaveBeenCalled();

    await user.click(screen.getByTestId('first-run-accept-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('first-run-notice-modal')).not.toBeInTheDocument();
      expect(screen.queryByTestId('home-components-gate')).not.toBeInTheDocument();
      expect(screen.getByText('Komponen inti siap digunakan (bawaan).')).toBeInTheDocument();
    });
  });
});
