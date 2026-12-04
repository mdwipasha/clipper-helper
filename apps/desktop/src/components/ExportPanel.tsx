import { SupportedLocale, t } from '@clipper-helper/i18n';
import { useState } from 'react';
import { AppCommandError, JobEventPayload, JobRecord } from '../ipc/bindings';
import { formatEtaDisplay, formatRateDisplay, formatShortDurationUnit } from '../utils/etaFormat';
import { formatBytesHuman, formatDurationHms } from '../utils/format';
import { ErrorBanner, ErrorBannerAction, toErrorBannerModel } from './ErrorBanner';

/** Export job states parsed from the live event or persisted job record. */
export type ExportPanelMode =
  | 'confirm'
  | 'running'
  | 'succeeded'
  | 'failed'
  | 'cancelled'
  | 'interrupted';

export interface ExportPanelProps {
  locale: SupportedLocale;
  mode: ExportPanelMode | null;
  job: JobRecord | null;
  liveEvent: JobEventPayload | null;
  outputDir: string;
  estimatedSizeBytes?: number;
  estimatedTimeSeconds?: number;
  encoderLabel?: string;
  onStartExport: () => Promise<void>;
  onCancelExport: (jobId: string) => Promise<void>;
  onRetryExport: (jobId: string) => Promise<void>;
  onOpenFolder: (folderPath: string) => Promise<void>;
  onPlayFile: (filePath: string) => Promise<void>;
  onExportAgain: () => void;
  onDismiss: () => void;
  onOpenDiagnostics: () => void;
  busyError?: AppCommandError | null;
  exportHistory: JobRecord[];
}

const EXPORT_STAGES = ['render', 'verify', 'finalize'] as const;

const STAGE_I18N_KEY: Record<string, string> = {
  render: 'editor.export.stageRender',
  verify: 'editor.export.stageVerify',
  finalize: 'editor.export.stageFinalize',
};

const HISTORY_STATUS_KEY: Record<string, string> = {
  succeeded: 'editor.export.statusSucceeded',
  failed: 'editor.export.statusFailed',
  cancelled: 'editor.export.statusCancelled',
  interrupted: 'editor.export.statusInterrupted',
  running: 'editor.export.statusRunning',
  queued: 'editor.export.statusRunning',
};

export function parseExportEventPayload(
  job: JobRecord | null,
  liveEvent: JobEventPayload | null
): JobEventPayload | null {
  if (liveEvent && (!job || liveEvent.jobId === job.id)) {
    return liveEvent;
  }
  if (job?.progress_json) {
    try {
      return JSON.parse(job.progress_json) as JobEventPayload;
    } catch {
      return null;
    }
  }
  return null;
}

export function estimateExportOutputSizeBytes(
  durationMs: number,
  preset: 'standard' | 'small_file' = 'standard',
  audioKbps = 160
): number {
  const durationS = Math.max(0, durationMs) / 1000;
  const videoKbps = preset === 'small_file' ? 2500 : 4500;
  return Math.round(((videoKbps + audioKbps) * 1000 * durationS) / 8);
}

export function ExportPanel({
  locale,
  mode,
  job,
  liveEvent,
  outputDir,
  estimatedSizeBytes,
  estimatedTimeSeconds,
  encoderLabel,
  onStartExport,
  onCancelExport,
  onRetryExport,
  onOpenFolder,
  onPlayFile,
  onExportAgain,
  onDismiss,
  onOpenDiagnostics,
  busyError,
  exportHistory,
}: ExportPanelProps) {
  const [confirmingCancel, setConfirmingCancel] = useState(false);
  const [submittingCancel, setSubmittingCancel] = useState(false);
  const [submittingStart, setSubmittingStart] = useState(false);
  const [retrying, setRetrying] = useState(false);

  if (mode === null && exportHistory.length === 0) {
    return null;
  }

  const event = parseExportEventPayload(job, liveEvent);
  const detail = event?.detail ?? {};

  const renderHistorySection = () => {
    if (exportHistory.length === 0) return null;
    return (
      <details data-testid="export-history-details" className="text-slate-400 pt-1">
        <summary className="cursor-pointer hover:text-slate-200 text-xs">
          {t('editor.export.historyTitle', undefined, locale)} ({exportHistory.length})
        </summary>
        <ul className="mt-2 space-y-1.5 text-[11px] font-mono text-slate-300">
          {exportHistory.map((histJob) => {
            let histDetail: Record<string, string> = {};
            if (histJob.progress_json) {
              try {
                const parsed = JSON.parse(histJob.progress_json) as JobEventPayload;
                histDetail = parsed.detail ?? {};
              } catch {
                // Ignore invalid JSON in legacy rows
              }
            }
            const histSize = Number(histDetail.fileSizeBytes ?? '0');
            const histWidth = histDetail.outputWidth ?? histDetail.width ?? '';
            const histHeight = histDetail.outputHeight ?? histDetail.height ?? '';
            const histDimensions = histWidth && histHeight ? `${histWidth}×${histHeight}` : '—';
            const histEncoder = histDetail.encoder ?? '—';
            const histPath = histDetail.outputPath ?? '';
            const histDate = histJob.finished_at
              ? new Date(histJob.finished_at * 1000).toLocaleString(
                  locale === 'id' ? 'id-ID' : 'en-US'
                )
              : new Date(histJob.created_at * 1000).toLocaleString(
                  locale === 'id' ? 'id-ID' : 'en-US'
                );
            const statusKey = HISTORY_STATUS_KEY[histJob.status] ?? 'editor.export.statusFailed';
            const dirPath = histPath ? histPath.replace(/[\\/][^\\/]+$/, '') : '';
            return (
              <li
                key={histJob.id}
                data-testid={`export-history-item-${histJob.id.slice(0, 8)}`}
                className="flex flex-wrap items-center justify-between gap-2 bg-slate-900/60 border border-slate-800 rounded px-2.5 py-1.5"
              >
                <div className="min-w-0 space-y-0.5">
                  <div>
                    {t(
                      'editor.export.historyItem',
                      {
                        date: histDate,
                        dimensions: histDimensions,
                        size: histSize > 0 ? formatBytesHuman(histSize) : '—',
                        encoder: histEncoder,
                      },
                      locale
                    )}{' '}
                    <span
                      className={
                        histJob.status === 'succeeded'
                          ? 'text-emerald-400'
                          : histJob.status === 'failed'
                            ? 'text-rose-400'
                            : 'text-slate-400'
                      }
                    >
                      · {t(statusKey, undefined, locale)}
                    </span>
                  </div>
                  {histPath && (
                    <div className="text-[10px] text-slate-400 truncate max-w-md">{histPath}</div>
                  )}
                </div>
                {histJob.status === 'succeeded' && histPath && (
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      onClick={() => void onOpenFolder(dirPath)}
                      className="px-2 py-0.5 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-sans"
                    >
                      {t('editor.export.openFolderButton', undefined, locale)}
                    </button>
                    <button
                      type="button"
                      onClick={() => void onPlayFile(histPath)}
                      className="px-2 py-0.5 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-sans"
                    >
                      {t('editor.export.playButton', undefined, locale)}
                    </button>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </details>
    );
  };

  /* ------------------------------------------------------------------ */
  /*  History-only mode when no active/recent modal panel is open         */
  /* ------------------------------------------------------------------ */
  if (mode === null) {
    return (
      <section
        data-testid="export-history-panel"
        className="bg-slate-950/70 border border-slate-800 rounded-xl px-4 py-2.5 text-xs"
      >
        {renderHistorySection()}
      </section>
    );
  }

  /* ------------------------------------------------------------------ */
  /*  Confirmation dialog                                                */
  /* ------------------------------------------------------------------ */
  if (mode === 'confirm') {
    const estSizeLabel =
      typeof estimatedSizeBytes === 'number' && estimatedSizeBytes > 0
        ? formatBytesHuman(estimatedSizeBytes)
        : '—';
    const estTimeLabel =
      typeof estimatedTimeSeconds === 'number' && estimatedTimeSeconds > 0
        ? formatShortDurationUnit(Math.max(1, Math.round(estimatedTimeSeconds)), locale)
        : '—';
    const resolvedEncoderLabel =
      encoderLabel && encoderLabel.trim().length > 0
        ? encoderLabel
        : t('editor.export.confirmEncoderAuto', { chain: 'NVENC → QSV → AMF → MF' }, locale);

    return (
      <section
        data-testid="export-confirm-panel"
        role="dialog"
        aria-labelledby="export-confirm-title"
        className="bg-slate-950/90 border border-indigo-700/70 rounded-xl p-4 space-y-3 text-xs"
      >
        <h3 id="export-confirm-title" className="text-sm font-semibold text-white">
          {t('editor.export.confirmTitle', undefined, locale)}
        </h3>

        <div className="space-y-1 text-slate-300">
          <div data-testid="export-confirm-output-dir">
            {t('editor.export.confirmOutputDir', undefined, locale)}{' '}
            <span className="font-mono text-slate-100 break-all">{outputDir}</span>
          </div>
          <div data-testid="export-confirm-estimated-size">
            {t('editor.export.confirmEstimatedSize', { size: estSizeLabel }, locale)}
          </div>
          <div data-testid="export-confirm-estimated-time">
            {t('editor.export.confirmEstimatedTime', { time: estTimeLabel }, locale)}
          </div>
          <div data-testid="export-confirm-encoder">
            {t('editor.export.confirmEncoder', { encoder: resolvedEncoderLabel }, locale)}
          </div>
        </div>

        <div
          data-testid="export-free-note"
          className="bg-emerald-950/40 border border-emerald-800/70 text-emerald-200 rounded-lg px-3 py-2"
        >
          {t('editor.export.confirmFreeNote', undefined, locale)}
        </div>

        {busyError && (
          <ErrorBanner
            testId="export-busy-banner"
            locale={locale}
            error={toErrorBannerModel(busyError, locale)}
            onOpenDiagnostics={onOpenDiagnostics}
          />
        )}

        <div className="flex flex-wrap gap-2 pt-1">
          <button
            type="button"
            data-testid="btn-start-export"
            disabled={submittingStart}
            onClick={async () => {
              setSubmittingStart(true);
              try {
                await onStartExport();
              } finally {
                setSubmittingStart(false);
              }
            }}
            className="bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold px-4 py-2 rounded-lg transition disabled:opacity-50"
          >
            {t('editor.export.confirmStartButton', undefined, locale)}
          </button>
          <button
            type="button"
            data-testid="btn-cancel-export-confirm"
            onClick={onDismiss}
            className="bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 text-xs px-4 py-2 rounded-lg transition"
          >
            {t('editor.export.confirmCancelButton', undefined, locale)}
          </button>
        </div>

        {renderHistorySection()}
      </section>
    );
  }

  /* ------------------------------------------------------------------ */
  /*  Active / terminal states                                           */
  /* ------------------------------------------------------------------ */
  const isRunning = mode === 'running';
  const isSucceeded = mode === 'succeeded';
  const isFailed = mode === 'failed';
  const isCancelled = mode === 'cancelled';
  const isInterrupted = mode === 'interrupted';

  const currentStageId = event?.stage.id ?? job?.stage ?? 'render';
  const currentStageIdx = Math.max(
    0,
    EXPORT_STAGES.findIndex((s) => s === currentStageId)
  );
  const overallPct = Math.min(100, Math.max(0, event?.overall.percent ?? (isSucceeded ? 100 : 0)));
  const etaText = formatEtaDisplay(event?.eta, locale, false);
  const rateText = formatRateDisplay(event?.rate, locale);
  const stallStatus = detail.stallStatus ?? 'normal';

  const handleConfirmCancel = async () => {
    if (!job) return;
    setSubmittingCancel(true);
    try {
      await onCancelExport(job.id);
      setConfirmingCancel(false);
    } finally {
      setSubmittingCancel(false);
    }
  };

  const handleRetry = async () => {
    if (!job) return;
    setRetrying(true);
    try {
      await onRetryExport(job.id);
    } finally {
      setRetrying(false);
    }
  };

  // Success detail fields
  const outputPath = detail.outputPath ?? '';
  const fileSizeBytes = Number(detail.fileSizeBytes ?? '0');
  const durationMs = Number(detail.durationMs ?? '0');
  const outputWidth = detail.outputWidth ?? detail.width ?? '1080';
  const outputHeight = detail.outputHeight ?? detail.height ?? '1920';
  const outputFps = detail.outputFps ?? '60';
  const encoder = detail.encoder ?? '';
  const preset = detail.preset ?? '';
  const renderSpeed = detail.renderXRealtime ?? '';
  const fallbackNotice = detail.fallbackNotice ?? '';

  // Failure actions
  const failureActions: ErrorBannerAction[] = [];
  if (isFailed && job) {
    const actionKeys = event?.error?.actionKeys ?? ['retry'];
    for (const key of actionKeys) {
      if (key === 'retry') {
        failureActions.push({
          label: t('editor.export.retryButton', undefined, locale),
          variant: failureActions.length === 0 ? 'primary' : 'secondary',
          onClick: () => void handleRetry(),
        });
      } else if (key === 'diagnostics') {
        failureActions.push({
          label: t('errorBanner.openDiagnostics', undefined, locale),
          onClick: onOpenDiagnostics,
        });
      }
    }
    if (failureActions.length === 0) {
      failureActions.push({
        label: t('editor.export.retryButton', undefined, locale),
        variant: 'primary',
        onClick: () => void handleRetry(),
      });
    }
  }

  return (
    <section
      data-testid="export-panel"
      className="bg-slate-950/80 border border-slate-700/80 rounded-xl p-4 space-y-3 text-xs"
    >
      {/* Stage list (✓ / ● / ○) */}
      {(isRunning || isSucceeded) && (
        <ol className="flex flex-wrap items-center gap-3 text-xs">
          {EXPORT_STAGES.map((sid, idx) => {
            const isDone = isSucceeded || idx < currentStageIdx;
            const isCurr = !isDone && idx === currentStageIdx;
            const marker = isDone ? '✓' : isCurr ? '●' : '○';
            const tone = isDone
              ? 'text-emerald-300 border-emerald-800/80 bg-emerald-950/50'
              : isCurr
                ? 'text-indigo-200 border-indigo-600 bg-indigo-950/60 font-semibold'
                : 'text-slate-400 border-slate-800 bg-slate-900/50';
            return (
              <li
                key={sid}
                data-testid={`export-stage-${sid}`}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border ${tone}`}
              >
                <span aria-hidden="true">{marker}</span>
                <span>
                  {t(STAGE_I18N_KEY[sid] ?? 'editor.export.stageRender', undefined, locale)}
                </span>
              </li>
            );
          })}
        </ol>
      )}

      {/* Progress bar + status line */}
      {isRunning && (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span data-testid="export-status-line" className="text-slate-100 font-medium">
              {t(
                'editor.export.progressStep',
                { current: currentStageIdx + 1, total: EXPORT_STAGES.length },
                locale
              )}{' '}
              · <strong className="font-mono">{Math.round(overallPct)}%</strong> ·{' '}
              <span className="text-cyan-300">{etaText}</span>
            </span>
            {rateText && (
              <span data-testid="export-rate-text" className="text-slate-300 font-mono">
                {rateText}
              </span>
            )}
          </div>

          <div className="w-full h-2.5 bg-slate-900 rounded-full overflow-hidden border border-slate-800">
            <div
              data-testid="export-progress-bar"
              className="h-full bg-indigo-500 transition-all duration-200"
              style={{ width: `${overallPct}%` }}
            />
          </div>

          {/* Encoder + fps line */}
          {detail.encoder && (
            <div className="flex flex-wrap gap-3 text-slate-300 font-mono text-[11px]">
              <span>{t('editor.export.progressEncoder', { encoder: detail.encoder }, locale)}</span>
              {detail.fps && (
                <span>{t('editor.export.progressFps', { fps: detail.fps }, locale)}</span>
              )}
            </div>
          )}
        </div>
      )}

      {/* Stall warnings (15 s / 60 s) */}
      {isRunning && stallStatus === 'slow_warning' && (
        <div
          data-testid="export-stall-warning"
          role="status"
          className="bg-amber-950/60 border border-amber-700/70 text-amber-200 rounded-lg px-3 py-2"
        >
          {t('job.stallWarning', undefined, locale)}
        </div>
      )}

      {isRunning && stallStatus === 'stalled_retry' && (
        <div
          data-testid="export-stall-retry"
          role="alert"
          className="bg-amber-950/70 border border-amber-600/80 text-amber-100 rounded-lg px-3 py-2 flex flex-wrap items-center justify-between gap-2"
        >
          <span>{t('job.stallRetryHint', undefined, locale)}</span>
          <button
            type="button"
            onClick={() => void handleConfirmCancel()}
            className="bg-amber-600 hover:bg-amber-500 text-slate-950 font-semibold px-3 py-1 rounded transition"
          >
            {t('editor.export.cancelButton', undefined, locale)}
          </button>
        </div>
      )}

      {/* Fallback notice */}
      {fallbackNotice && isRunning && (
        <div
          data-testid="export-fallback-notice"
          className="bg-amber-950/60 border border-amber-700/70 text-amber-200 rounded-lg px-3 py-2"
        >
          {fallbackNotice}
        </div>
      )}

      {/* Editing blocked notice */}
      {isRunning && (
        <div
          data-testid="export-editing-blocked"
          className="bg-slate-900 border border-slate-700 text-slate-300 rounded-lg px-3 py-2"
        >
          {t('editor.export.editingBlockedNotice', undefined, locale)}
        </div>
      )}

      {/* Cancel button + cancel confirmation */}
      {isRunning && !confirmingCancel && (
        <div className="flex justify-end pt-1">
          <button
            type="button"
            data-testid="export-cancel-button"
            onClick={() => setConfirmingCancel(true)}
            className="bg-slate-800 hover:bg-rose-900/70 border border-slate-700 hover:border-rose-700 text-slate-200 px-3 py-1.5 rounded-lg font-medium transition"
          >
            {t('editor.export.cancelButton', undefined, locale)}
          </button>
        </div>
      )}

      {isRunning && confirmingCancel && (
        <div
          data-testid="export-cancel-confirm-dialog"
          role="alertdialog"
          className="bg-rose-950/60 border border-rose-700/80 rounded-lg p-3 space-y-2 text-rose-100"
        >
          <div className="font-semibold">
            {t('editor.export.cancelConfirmTitle', undefined, locale)}
          </div>
          <p className="text-rose-200/90">
            {t('editor.export.cancelConfirmBody', undefined, locale)}
          </p>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              data-testid="btn-confirm-stop-export"
              disabled={submittingCancel}
              onClick={() => void handleConfirmCancel()}
              className="bg-rose-600 hover:bg-rose-500 text-white font-semibold px-3 py-1.5 rounded transition"
            >
              {t('editor.export.cancelConfirmStop', undefined, locale)}
            </button>
            <button
              type="button"
              data-testid="btn-confirm-continue-export"
              disabled={submittingCancel}
              onClick={() => setConfirmingCancel(false)}
              className="bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-100 px-3 py-1.5 rounded transition"
            >
              {t('editor.export.cancelConfirmContinue', undefined, locale)}
            </button>
          </div>
        </div>
      )}

      {/* Success card */}
      {isSucceeded && (
        <div
          data-testid="export-success-card"
          className="bg-emerald-950/40 border border-emerald-700/70 rounded-lg p-3.5 space-y-2.5 text-emerald-100"
        >
          <strong className="text-sm text-emerald-200">
            {t('editor.export.successTitle', undefined, locale)}
          </strong>

          <div className="space-y-1 text-xs font-mono text-emerald-200/90">
            {outputPath && (
              <div data-testid="export-success-path" className="break-all">
                {t('editor.export.successOutputPath', { path: outputPath }, locale)}
              </div>
            )}
            {durationMs > 0 && (
              <div>
                {t(
                  'editor.export.successDuration',
                  { duration: formatDurationHms(durationMs / 1000) },
                  locale
                )}
              </div>
            )}
            {encoder && <div>{t('editor.export.successEncoder', { encoder, preset }, locale)}</div>}
            {fileSizeBytes > 0 && (
              <div>
                {t(
                  'editor.export.successMeta',
                  {
                    width: outputWidth,
                    height: outputHeight,
                    fps: outputFps,
                    codec: encoder || 'h264',
                    size: formatBytesHuman(fileSizeBytes),
                  },
                  locale
                )}
              </div>
            )}
            {renderSpeed && (
              <div>{t('editor.export.successSpeed', { speed: renderSpeed }, locale)}</div>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2 pt-1">
            {outputPath && (
              <>
                <button
                  type="button"
                  data-testid="btn-open-export-folder"
                  onClick={() => {
                    const dirPath = outputPath.replace(/[\\/][^\\/]+$/, '');
                    void onOpenFolder(dirPath);
                  }}
                  className="bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold px-3.5 py-1.5 rounded-lg transition"
                >
                  {t('editor.export.openFolderButton', undefined, locale)}
                </button>
                <button
                  type="button"
                  data-testid="btn-play-export"
                  onClick={() => void onPlayFile(outputPath)}
                  className="bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200 text-xs font-medium px-3.5 py-1.5 rounded-lg transition"
                >
                  {t('editor.export.playButton', undefined, locale)}
                </button>
              </>
            )}
            <button
              type="button"
              data-testid="btn-export-again"
              onClick={onExportAgain}
              className="bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200 text-xs font-medium px-3.5 py-1.5 rounded-lg transition"
            >
              {t('editor.export.exportAgainButton', undefined, locale)}
            </button>
          </div>
        </div>
      )}

      {/* Interrupted banner */}
      {isInterrupted && (
        <div
          data-testid="export-interrupted-banner"
          role="alert"
          className="bg-amber-950/70 border border-amber-700/80 text-amber-100 rounded-lg px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2"
        >
          <span>{t('editor.export.interruptedNotice', undefined, locale)}</span>
          <button
            type="button"
            data-testid="btn-retry-interrupted-export"
            disabled={retrying}
            onClick={() => void handleRetry()}
            className="bg-amber-600 hover:bg-amber-500 text-slate-950 font-semibold px-3.5 py-1.5 rounded-lg transition"
          >
            {t('editor.export.retryButton', undefined, locale)}
          </button>
        </div>
      )}

      {/* Cancelled banner */}
      {isCancelled && (
        <div
          data-testid="export-cancelled-banner"
          className="bg-slate-900 border border-slate-700 text-slate-200 rounded-lg px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2"
        >
          <span>{t('editor.export.cancelledNotice', undefined, locale)}</span>
          <div className="flex items-center gap-2">
            {job && (
              <button
                type="button"
                data-testid="btn-retry-cancelled-export"
                disabled={retrying}
                onClick={() => void handleRetry()}
                className="bg-indigo-600 hover:bg-indigo-500 text-white font-semibold px-3 py-1.5 rounded-lg transition"
              >
                {t('editor.export.retryButton', undefined, locale)}
              </button>
            )}
            <button
              type="button"
              data-testid="btn-export-again-cancelled"
              onClick={onExportAgain}
              className="bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200 font-medium px-3 py-1.5 rounded-lg transition"
            >
              {t('editor.export.exportAgainButton', undefined, locale)}
            </button>
          </div>
        </div>
      )}

      {/* Failure banner */}
      {isFailed && (
        <ErrorBanner
          testId="export-error-banner"
          locale={locale}
          error={toErrorBannerModel(
            {
              code: event?.error?.code ?? job?.error_code ?? 'E_UNKNOWN',
              message_key:
                event?.error?.messageKey ??
                `err.${event?.error?.code ?? job?.error_code ?? 'E_UNKNOWN'}.body`,
              message: job?.error_detail ?? t('err.E_UNKNOWN.body', undefined, locale),
              detail: detail.errorDetail ?? job?.error_detail ?? '',
              disk_bounds: null,
            },
            locale,
            failureActions
          )}
          onOpenDiagnostics={onOpenDiagnostics}
        />
      )}

      {renderHistorySection()}
    </section>
  );
}
