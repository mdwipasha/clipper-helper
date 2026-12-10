import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AboutView, formatVersionSummary } from '../components/AboutView';
import { AboutInfo, commands } from '../ipc/bindings';

vi.mock('../ipc/bindings', async () => {
  const actual = await vi.importActual<typeof import('../ipc/bindings')>('../ipc/bindings');
  return {
    ...actual,
    commands: {
      ...actual.commands,
      getAboutInfo: vi.fn(),
      openBetaGuide: vi.fn(),
    },
  };
});

function buildSampleAbout(): AboutInfo {
  return {
    app_name: 'Klypwise',
    version: '0.1.0-beta.1',
    build_id: 'deadbeef01',
    platform: 'windows',
    data_root_redacted: '<LOCALAPPDATA>\\Klypwise',
    is_default_data_root: true,
    beta_guide_url: 'https://github.com/mdwipasha/klypwise/blob/main/docs/qa/BETA_GUIDE_ID.md',
    manifest_url:
      'https://github.com/mdwipasha/klypwise-releases/releases/download/manifest-beta/manifest.json',
    ffmpeg_source_info: 'Build shared FFmpeg LGPLv3 (BtbN) dan mirror arsip sumber tersedia.',
    ffmpeg_override_active: false,
    ffmpeg_override_path_redacted: null,
    third_party_notices: '# Third-Party Notices\n- FFmpeg (LGPLv3)\n- whisper.cpp (MIT)\n',
    components: [
      {
        component: 'yt-dlp',
        kind: 'bin',
        version: '2026.10.26',
        status: 'installed',
        active_source: 'managed',
      },
      {
        component: 'ffmpeg',
        kind: 'bin',
        version: 'n9.0.2',
        status: 'installed',
        active_source: 'managed',
      },
    ],
  };
}

describe('AboutView (Tentang page)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(commands.getAboutInfo).mockResolvedValue({
      status: 'ok',
      data: buildSampleAbout(),
    });
    vi.mocked(commands.openBetaGuide).mockResolvedValue({ status: 'ok', data: null });
  });

  it('displays version, build id, data root, component versions, FFmpeg info, and bundled notices', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    render(<AboutView locale="id" />);

    const view = await screen.findByTestId('about-view');
    expect(screen.getByTestId('klypwise-logo-tile')).toBeInTheDocument();
    expect(view).toHaveTextContent('0.1.0-beta.1');
    expect(view).toHaveTextContent('deadbeef01');
    expect(view).toHaveTextContent('<LOCALAPPDATA>\\Klypwise');
    expect(view).toHaveTextContent('yt-dlp');
    expect(view).toHaveTextContent('2026.10.26');
    expect(view).toHaveTextContent('FFmpeg');
    expect(view).toHaveTextContent('BETA_GUIDE_ID.md');
    expect(screen.getByTestId('about-third-party-notices')).toHaveTextContent('whisper.cpp (MIT)');

    await user.click(screen.getByTestId('about-copy-version-btn'));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(formatVersionSummary(buildSampleAbout()));
    });

    await user.click(screen.getByTestId('about-open-beta-guide-btn'));
    expect(commands.openBetaGuide).toHaveBeenCalledTimes(1);
  });
});
