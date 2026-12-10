import { useEffect, useState } from 'react';
import { SupportedLocale, t } from '@klypwise/i18n';
import { AboutInfo, commands } from '../ipc/bindings';
import { Logo } from './Logo';

export interface AboutViewProps {
  locale: SupportedLocale;
}

export function formatVersionSummary(info: AboutInfo): string {
  const lines: string[] = [
    `${info.app_name} ${info.version} (build ${info.build_id})`,
    `Platform: ${info.platform}`,
    `DataRoot: ${info.data_root_redacted} (${info.is_default_data_root ? 'default' : 'custom'})`,
    `Manifest: ${info.manifest_url}`,
    `FFmpeg override: ${info.ffmpeg_override_active ? (info.ffmpeg_override_path_redacted ?? 'active') : 'managed LGPLv3'}`,
    'Components:',
  ];
  for (const c of info.components) {
    lines.push(
      `  - ${c.component} (${c.kind}): ${c.version ?? 'missing'} [${c.status} / ${c.active_source}]`
    );
  }
  return lines.join('\n');
}

export function AboutView({ locale }: AboutViewProps) {
  const [info, setInfo] = useState<AboutInfo | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [guideError, setGuideError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    commands
      .getAboutInfo()
      .then((res) => {
        if (!active) return;
        if (res.status === 'ok') {
          setInfo(res.data);
          setLoadError(null);
        } else {
          setLoadError(res.error.detail || res.error.message);
        }
      })
      .catch((err: unknown) => {
        if (!active) return;
        setLoadError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      active = false;
    };
  }, []);

  const handleCopyVersion = async () => {
    if (!info) return;
    try {
      await navigator.clipboard.writeText(formatVersionSummary(info));
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      // Ignore clipboard denials cleanly
    }
  };

  const handleOpenGuide = async () => {
    setGuideError(null);
    try {
      const res = await commands.openBetaGuide();
      if (res.status === 'error') {
        setGuideError(
          t('about.openBetaGuideFailed', { detail: res.error.detail || res.error.message }, locale)
        );
      }
    } catch (err: unknown) {
      setGuideError(
        t(
          'about.openBetaGuideFailed',
          { detail: err instanceof Error ? err.message : String(err) },
          locale
        )
      );
    }
  };

  if (!info && !loadError) {
    return (
      <section className="bg-slate-900/70 border border-slate-700/70 rounded-xl p-5 text-sm text-slate-300">
        {t('about.loading', undefined, locale)}
      </section>
    );
  }

  if (loadError || !info) {
    return (
      <section className="bg-slate-900/70 border border-rose-700/70 rounded-xl p-5 text-sm text-rose-200">
        {loadError ?? t('about.loading', undefined, locale)}
      </section>
    );
  }

  return (
    <section data-testid="about-view" className="space-y-4">
      <div className="bg-slate-900/70 border border-slate-700/70 rounded-xl p-5 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <Logo variant="tile" size={32} locale={locale} />
            <div>
              <h2 className="text-lg font-semibold text-white">
                {t('about.title', undefined, locale)}
              </h2>
              <p className="text-xs text-slate-300 mt-1">
                {t('about.subtitle', undefined, locale)}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => void handleCopyVersion()}
            data-testid="about-copy-version-btn"
            className="bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-medium px-3.5 py-2 rounded-lg transition"
          >
            {copied
              ? t('about.copiedVersionInfo', undefined, locale)
              : t('about.copyVersionInfo', undefined, locale)}
          </button>
        </div>

        <dl className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
          <div className="bg-slate-950/70 border border-slate-800 rounded-lg p-3 space-y-1">
            <dt className="text-slate-400">{t('about.versionLabel', undefined, locale)}</dt>
            <dd className="font-mono text-sm text-white">{info.version}</dd>
          </div>
          <div className="bg-slate-950/70 border border-slate-800 rounded-lg p-3 space-y-1">
            <dt className="text-slate-400">{t('about.buildIdLabel', undefined, locale)}</dt>
            <dd className="font-mono text-sm text-white">{info.build_id}</dd>
          </div>
          <div className="bg-slate-950/70 border border-slate-800 rounded-lg p-3 space-y-1">
            <dt className="text-slate-400">{t('about.platformLabel', undefined, locale)}</dt>
            <dd className="font-mono text-slate-200">{info.platform}</dd>
          </div>
          <div className="bg-slate-950/70 border border-slate-800 rounded-lg p-3 space-y-1">
            <dt className="text-slate-400">{t('about.dataLocationLabel', undefined, locale)}</dt>
            <dd className="font-mono text-slate-200 break-all">
              {info.data_root_redacted}{' '}
              <span className="text-slate-400 font-sans">
                {info.is_default_data_root
                  ? t('about.dataLocationDefaultTag', undefined, locale)
                  : t('about.dataLocationCustomTag', undefined, locale)}
              </span>
            </dd>
          </div>
        </dl>

        <div className="bg-slate-950/70 border border-slate-800 rounded-lg p-3.5 flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="text-xs font-medium text-slate-300">
              {t('about.betaGuideLabel', undefined, locale)}
            </div>
            <div className="text-xs font-mono text-slate-400 break-all">{info.beta_guide_url}</div>
            {guideError && <div className="text-xs text-rose-300">{guideError}</div>}
          </div>
          <button
            type="button"
            onClick={() => void handleOpenGuide()}
            data-testid="about-open-beta-guide-btn"
            className="bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-100 text-xs font-medium px-3 py-1.5 rounded-lg transition shrink-0"
          >
            {t('about.openBetaGuide', undefined, locale)}
          </button>
        </div>
      </div>

      <div className="bg-slate-900/70 border border-slate-700/70 rounded-xl p-5 space-y-3">
        <h3 className="text-sm font-semibold text-white">
          {t('about.componentsTitle', undefined, locale)}
        </h3>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-xs">
          {info.components.map((c) => (
            <div
              key={c.component}
              className="flex items-center justify-between gap-2 bg-slate-950/70 border border-slate-800 rounded-lg px-3 py-2"
            >
              <span className="font-mono text-slate-200 truncate">{c.component}</span>
              <span className="font-mono text-slate-300 shrink-0">
                {c.version ?? t('about.componentMissing', undefined, locale)}
              </span>
            </div>
          ))}
        </div>
      </div>

      <div className="bg-slate-900/70 border border-slate-700/70 rounded-xl p-5 space-y-2">
        <h3 className="text-sm font-semibold text-white">
          {t('about.ffmpegTitle', undefined, locale)}
        </h3>
        <p className="text-xs text-slate-300 leading-relaxed">{info.ffmpeg_source_info}</p>
        <p className="text-xs font-mono text-indigo-300">
          {info.ffmpeg_override_active
            ? t(
                'about.ffmpegCustomActive',
                { path: info.ffmpeg_override_path_redacted ?? 'custom' },
                locale
              )
            : t('about.ffmpegManagedActive', undefined, locale)}
        </p>
      </div>

      <div className="bg-slate-900/70 border border-slate-700/70 rounded-xl p-5 space-y-2">
        <h3 className="text-sm font-semibold text-white">
          {t('about.noticesTitle', undefined, locale)}
        </h3>
        <pre
          data-testid="about-third-party-notices"
          className="max-h-80 overflow-auto bg-slate-950/90 border border-slate-800 rounded-lg p-3 text-xs text-slate-300 whitespace-pre-wrap font-mono leading-relaxed"
        >
          {info.third_party_notices}
        </pre>
      </div>
    </section>
  );
}
