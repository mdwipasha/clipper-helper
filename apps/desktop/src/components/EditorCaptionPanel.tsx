import { SupportedLocale, t } from '@clipper-helper/i18n';
import {
  CaptionStyle,
  CaptionStylePresetId,
  Composition,
  effectiveCaptionAnimation,
  groupCaptionWordsIntoCues,
} from '@clipper-helper/shared';
import { useMemo, useState } from 'react';
import type { EditorAction } from '../editor/editorState';
import {
  AppCommandError,
  CaptionsEtaPreview,
  JobEventPayload,
  JobRecord,
  PreviewCaptionsClipOutcome,
} from '../ipc/bindings';
import { formatDurationRangeSeconds } from '../utils/etaFormat';
import { formatTimecodeMs } from '../utils/timecode';
import { ErrorBanner, toErrorBannerModel } from './ErrorBanner';
import { OperationPanel } from './OperationPanel';

interface EditorCaptionPanelProps {
  locale: SupportedLocale;
  composition: Composition;
  playheadOutputMs: number;
  etaPreview: CaptionsEtaPreview | null;
  captionJob: JobRecord | null;
  captionLiveEvent: JobEventPayload | null;
  captionBusyError: AppCommandError | null;
  accuratePreviewLoading: boolean;
  accuratePreviewOutcome: PreviewCaptionsClipOutcome | null;
  accuratePreviewUrl: string | null;
  accuratePreviewError: AppCommandError | null;
  editingDisabled: boolean;
  onDispatch: (action: EditorAction) => void;
  onGenerateCaptions: () => Promise<void>;
  onCancelCaptions: (jobId: string) => Promise<void>;
  onSeekToOutputMs: (outputMs: number) => void;
  onRunAccuratePreview: () => Promise<void>;
  onCloseAccuratePreview: () => void;
  onOpenDiagnostics: () => void;
}

const FONT_OPTIONS: CaptionStyle['fontFamily'][] = ['Montserrat', 'Poppins', 'Inter', 'Anton'];

export function EditorCaptionPanel({
  locale,
  composition,
  playheadOutputMs,
  etaPreview,
  captionJob,
  captionLiveEvent,
  captionBusyError,
  accuratePreviewLoading,
  accuratePreviewOutcome,
  accuratePreviewUrl,
  accuratePreviewError,
  editingDisabled,
  onDispatch,
  onGenerateCaptions,
  onCancelCaptions,
  onSeekToOutputMs,
  onRunAccuratePreview,
  onCloseAccuratePreview,
  onOpenDiagnostics,
}: EditorCaptionPanelProps) {
  const [profanityDismissed, setProfanityDismissed] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem('clipper.captions.profanityHintDismissed') === '1';
    } catch {
      return false;
    }
  });

  const captions = composition.captions;
  const isJobRunning =
    captionJob !== null && (captionJob.status === 'queued' || captionJob.status === 'running');

  const cues = useMemo(
    () => groupCaptionWordsIntoCues(captions.words, captions.style),
    [captions.words, captions.style]
  );

  const effectiveAnim = useMemo(
    () => effectiveCaptionAnimation(captions.style.animation, captions.words),
    [captions.style.animation, captions.words]
  );
  const showDtwFallbackNotice =
    captions.style.animation === 'word_highlight' && effectiveAnim !== 'word_highlight';

  const handleDismissProfanity = () => {
    setProfanityDismissed(true);
    try {
      window.localStorage.setItem('clipper.captions.profanityHintDismissed', '1');
    } catch {
      // Ignore storage errors cleanly
    }
  };

  const etaRangeText = etaPreview
    ? formatDurationRangeSeconds(etaPreview.lowSeconds, etaPreview.highSeconds, locale)
    : null;

  return (
    <div
      data-testid="editor-caption-panel"
      className="bg-slate-900/80 border border-slate-700/80 rounded-xl p-4 space-y-4 text-xs"
    >
      {/* Header & Top Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-3">
          <h3 className="text-sm font-semibold text-white">
            {t('editor.captions.title', undefined, locale)}
          </h3>
          <label className="inline-flex items-center gap-1.5 text-slate-300 cursor-pointer">
            <input
              type="checkbox"
              data-testid="toggle-captions-enabled"
              disabled={editingDisabled}
              checked={captions.enabled}
              onChange={(ev) =>
                onDispatch({ type: 'setCaptionsEnabled', enabled: ev.target.checked })
              }
              className="rounded accent-emerald-400"
            />
            <span>{t('editor.captions.enabledToggle', undefined, locale)}</span>
          </label>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <label className="inline-flex items-center gap-1.5 text-slate-300">
            <span>{t('editor.captions.languageLabel', undefined, locale)}</span>
            <select
              data-testid="select-captions-language"
              disabled={editingDisabled || isJobRunning}
              value={captions.language}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionsLanguage',
                  language: ev.target.value as Composition['captions']['language'],
                })
              }
              className="bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-200"
            >
              <option value="id">{t('editor.captions.langId', undefined, locale)}</option>
              <option value="en">{t('editor.captions.langEn', undefined, locale)}</option>
              <option value="auto">{t('editor.captions.langAuto', undefined, locale)}</option>
            </select>
          </label>

          <button
            type="button"
            data-testid="btn-generate-captions"
            disabled={editingDisabled || isJobRunning}
            onClick={() => void onGenerateCaptions()}
            className="px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white font-semibold disabled:opacity-40 disabled:cursor-not-allowed transition"
          >
            {captions.words.length > 0 || captions.status === 'stale'
              ? t('editor.captions.regenerateButton', undefined, locale)
              : t('editor.captions.generateButton', undefined, locale)}
          </button>
        </div>
      </div>

      {/* Pre-start ETA Estimate + Slow-model note */}
      {etaPreview && etaRangeText && (
        <div
          data-testid="captions-eta-estimate"
          className="text-[11px] text-slate-300 bg-slate-950/60 border border-slate-800 rounded-lg px-3 py-2 flex flex-wrap items-center justify-between gap-2"
        >
          <span>
            {t(
              'editor.captions.etaEstimate',
              { range: etaRangeText, model: etaPreview.modelId },
              locale
            )}
          </span>
          {etaPreview.downgradeSuggested && etaPreview.suggestedLighterModel && (
            <span data-testid="captions-slow-model-hint" className="text-amber-300">
              {t(
                'editor.captions.slowModelHint',
                {
                  current: etaPreview.modelId,
                  lighter: etaPreview.suggestedLighterModel,
                },
                locale
              )}
            </span>
          )}
        </div>
      )}

      {/* Stale Banner when trim expanded outside transcribed coverage */}
      {captions.status === 'stale' && (
        <div
          data-testid="captions-stale-banner"
          role="alert"
          className="bg-amber-950/60 border border-amber-600/70 text-amber-100 rounded-lg px-3 py-2.5 flex flex-wrap items-center justify-between gap-2"
        >
          <span>{t('editor.captions.staleBanner', undefined, locale)}</span>
          <button
            type="button"
            data-testid="btn-regenerate-stale-captions"
            disabled={editingDisabled || isJobRunning}
            onClick={() => void onGenerateCaptions()}
            className="px-3 py-1 rounded bg-amber-600 hover:bg-amber-500 text-slate-950 font-semibold disabled:opacity-40"
          >
            {t('editor.captions.regenerateButton', undefined, locale)}
          </button>
        </div>
      )}

      {/* Active/Recent Caption Transcription Operation Panel */}
      {(captionJob !== null || captionBusyError !== null) && (
        <OperationPanel
          locale={locale}
          job={captionJob}
          liveEvent={captionLiveEvent}
          busyError={captionBusyError}
          onCancelJob={onCancelCaptions}
          onRetryJob={async () => {
            await onGenerateCaptions();
          }}
          onNavigateDiagnostics={onOpenDiagnostics}
        />
      )}

      {/* One-time profanity / manual edit reminder */}
      {!profanityDismissed && captions.words.length > 0 && (
        <div
          data-testid="captions-profanity-hint"
          className="bg-slate-800/70 border border-slate-700 rounded-lg px-3 py-2 flex items-center justify-between gap-2 text-slate-200"
        >
          <span>{t('editor.captions.profanityHint', undefined, locale)}</span>
          <button
            type="button"
            data-testid="btn-dismiss-profanity-hint"
            onClick={handleDismissProfanity}
            className="px-2 py-0.5 rounded bg-slate-700 hover:bg-slate-600 text-slate-100 text-[11px] shrink-0"
          >
            {t('editor.captions.dismissHint', undefined, locale)}
          </button>
        </div>
      )}

      {/* Empty state */}
      {captions.words.length === 0 && !isJobRunning && (
        <p data-testid="captions-empty-state" className="text-slate-400 py-2">
          {t('editor.captions.emptyState', undefined, locale)}
        </p>
      )}

      {/* Words & Lines Results Editor */}
      {captions.words.length > 0 && (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <span className="font-semibold text-slate-200">
                {t('editor.captions.wordsTitle', { count: String(captions.words.length) }, locale)}
              </span>
              <span className="ml-2 text-[11px] text-slate-400">
                {t('editor.captions.clickToSeekHint', undefined, locale)}
              </span>
            </div>
            {captions.edits.length > 0 && (
              <button
                type="button"
                data-testid="btn-reset-all-caption-edits"
                disabled={editingDisabled}
                onClick={() => onDispatch({ type: 'resetAllCaptionEdits' })}
                className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 text-[11px] disabled:opacity-40"
              >
                {t('editor.captions.resetAllButton', undefined, locale)}
              </button>
            )}
          </div>

          <div
            data-testid="captions-word-list"
            className="max-h-60 overflow-y-auto space-y-2 pr-1 border border-slate-800 rounded-lg p-2 bg-slate-950/50"
          >
            {cues.map((cue, cueIdx) => (
              <div
                key={`cue-${cueIdx}-${cue.t0}`}
                className="border border-slate-800/80 rounded-lg p-2 bg-slate-900/60 space-y-1.5"
              >
                <div className="flex items-center justify-between text-[11px] text-slate-400 font-mono">
                  <button
                    type="button"
                    onClick={() => onSeekToOutputMs(cue.t0)}
                    className="hover:text-emerald-300 underline decoration-dotted"
                  >
                    {formatTimecodeMs(cue.t0)}
                  </button>
                  <span>{formatTimecodeMs(cue.t1)}</span>
                </div>
                <div className="space-y-1">
                  {cue.lines.map((line, lineIdx) => (
                    <div
                      key={`line-${cueIdx}-${lineIdx}`}
                      className="flex flex-wrap gap-1.5 items-center"
                    >
                      {line.words.map((w) => {
                        const isActive = playheadOutputMs >= w.t0 && playheadOutputMs <= w.t1;
                        const isEdited = captions.edits.some(
                          (e) => e.wordId === w.id || e.insertedAfter === w.id
                        );
                        return (
                          <div
                            key={w.id}
                            data-testid={`caption-word-item-${w.id}`}
                            className={`flex items-center gap-1 rounded border px-1.5 py-1 ${
                              isActive
                                ? 'border-emerald-500 bg-emerald-950/40'
                                : 'border-slate-700/80 bg-slate-800/60'
                            }`}
                          >
                            <button
                              type="button"
                              data-testid={`btn-seek-word-${w.id}`}
                              onClick={() => onSeekToOutputMs(w.t0)}
                              className="font-mono text-[10px] text-slate-400 hover:text-emerald-300"
                            >
                              {formatTimecodeMs(w.t0)}
                            </button>
                            <input
                              type="text"
                              data-testid={`input-word-text-${w.id}`}
                              aria-label={t('editor.captions.editWordAria', undefined, locale)}
                              disabled={editingDisabled}
                              value={w.text}
                              onChange={(ev) =>
                                onDispatch({
                                  type: 'editCaptionWordText',
                                  wordId: w.id,
                                  text: ev.target.value,
                                  coalesceKey: `edit-word-${w.id}`,
                                })
                              }
                              className="w-24 bg-slate-950/80 border border-slate-700 rounded px-1.5 py-0.5 text-slate-100 text-xs"
                            />
                            <button
                              type="button"
                              data-testid={`btn-nudge-minus-${w.id}`}
                              aria-label={t('editor.captions.nudgeMinusAria', undefined, locale)}
                              disabled={editingDisabled}
                              onClick={() =>
                                onDispatch({
                                  type: 'nudgeCaptionWordTiming',
                                  wordId: w.id,
                                  deltaMs: -50,
                                  coalesceKey: `nudge-${w.id}`,
                                })
                              }
                              className="px-1 rounded bg-slate-700 hover:bg-slate-600 text-slate-200 text-[10px]"
                            >
                              ←
                            </button>
                            <button
                              type="button"
                              data-testid={`btn-nudge-plus-${w.id}`}
                              aria-label={t('editor.captions.nudgePlusAria', undefined, locale)}
                              disabled={editingDisabled}
                              onClick={() =>
                                onDispatch({
                                  type: 'nudgeCaptionWordTiming',
                                  wordId: w.id,
                                  deltaMs: 50,
                                  coalesceKey: `nudge-${w.id}`,
                                })
                              }
                              className="px-1 rounded bg-slate-700 hover:bg-slate-600 text-slate-200 text-[10px]"
                            >
                              →
                            </button>
                            <button
                              type="button"
                              data-testid={`btn-split-word-${w.id}`}
                              disabled={editingDisabled}
                              onClick={() => onDispatch({ type: 'splitCaptionWord', wordId: w.id })}
                              className="px-1 rounded bg-slate-700 hover:bg-slate-600 text-slate-200 text-[10px]"
                            >
                              {t('editor.captions.splitWordButton', undefined, locale)}
                            </button>
                            <button
                              type="button"
                              data-testid={`btn-merge-word-${w.id}`}
                              disabled={editingDisabled}
                              onClick={() =>
                                onDispatch({ type: 'mergeCaptionWordWithNext', wordId: w.id })
                              }
                              className="px-1 rounded bg-slate-700 hover:bg-slate-600 text-slate-200 text-[10px]"
                            >
                              {t('editor.captions.mergeNextButton', undefined, locale)}
                            </button>
                            {isEdited && (
                              <button
                                type="button"
                                data-testid={`btn-reset-word-${w.id}`}
                                disabled={editingDisabled}
                                onClick={() =>
                                  onDispatch({ type: 'resetCaptionWord', wordId: w.id })
                                }
                                className="px-1 rounded bg-slate-700 hover:bg-slate-600 text-amber-200 text-[10px]"
                              >
                                {t('editor.captions.resetWordButton', undefined, locale)}
                              </button>
                            )}
                            <button
                              type="button"
                              data-testid={`btn-delete-word-${w.id}`}
                              disabled={editingDisabled}
                              onClick={() =>
                                onDispatch({ type: 'deleteCaptionWord', wordId: w.id })
                              }
                              className="px-1 rounded bg-rose-900/80 hover:bg-rose-800 text-rose-100 text-[10px]"
                            >
                              {t('editor.captions.deleteWordButton', undefined, locale)}
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Style Presets & Controls (Available anytime) */}
      <div className="border-t border-slate-800 pt-3 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="font-semibold text-slate-200">
            {t('editor.captions.styleTitle', undefined, locale)}
          </span>
          <div className="flex items-center gap-1.5">
            <span className="text-slate-400">
              {t('editor.captions.presetLabel', undefined, locale)}:
            </span>
            {(
              [
                ['bersih', 'editor.captions.presetBersih'],
                ['tebal', 'editor.captions.presetTebal'],
                ['kotak', 'editor.captions.presetKotak'],
              ] as [CaptionStylePresetId, string][]
            ).map(([presetId, key]) => (
              <button
                key={presetId}
                type="button"
                data-testid={`btn-preset-${presetId}`}
                disabled={editingDisabled}
                onClick={() => onDispatch({ type: 'applyCaptionPreset', preset: presetId })}
                className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 disabled:opacity-40"
              >
                {t(key, undefined, locale)}
              </button>
            ))}
          </div>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5 text-slate-300">
          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t('editor.captions.fontLabel', undefined, locale)}
            </span>
            <select
              data-testid="select-caption-font"
              disabled={editingDisabled}
              value={captions.style.fontFamily}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { fontFamily: ev.target.value as CaptionStyle['fontFamily'] },
                })
              }
              className="w-full bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-100"
            >
              {FONT_OPTIONS.map((font) => (
                <option key={font} value={font}>
                  {font}
                </option>
              ))}
            </select>
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t(
                'editor.captions.fontSizeLabel',
                { pct: captions.style.fontSizePct.toFixed(1) },
                locale
              )}
            </span>
            <input
              type="range"
              data-testid="slider-caption-size"
              disabled={editingDisabled}
              min={2.5}
              max={8.0}
              step={0.25}
              value={captions.style.fontSizePct}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { fontSizePct: Number(ev.target.value) },
                  coalesceKey: 'caption-size',
                })
              }
              className="w-full accent-emerald-400"
            />
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t('editor.captions.animationLabel', undefined, locale)}
            </span>
            <select
              data-testid="select-caption-animation"
              disabled={editingDisabled}
              value={captions.style.animation}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { animation: ev.target.value as CaptionStyle['animation'] },
                })
              }
              className="w-full bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-100"
            >
              <option value="none">{t('editor.captions.animNone', undefined, locale)}</option>
              <option value="phrase">{t('editor.captions.animPhrase', undefined, locale)}</option>
              <option value="word_highlight">
                {t('editor.captions.animWordHighlight', undefined, locale)}
              </option>
            </select>
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t('editor.captions.positionLabel', undefined, locale)}
            </span>
            <select
              data-testid="select-caption-anchor"
              disabled={editingDisabled}
              value={captions.style.positionAnchor}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: {
                    positionAnchor: ev.target.value as CaptionStyle['positionAnchor'],
                  },
                })
              }
              className="w-full bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-100"
            >
              <option value="top">{t('editor.captions.anchorTop', undefined, locale)}</option>
              <option value="center">{t('editor.captions.anchorCenter', undefined, locale)}</option>
              <option value="bottom">{t('editor.captions.anchorBottom', undefined, locale)}</option>
            </select>
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t(
                'editor.captions.offsetYLabel',
                { pct: captions.style.offsetYPct.toFixed(0) },
                locale
              )}
            </span>
            <input
              type="range"
              data-testid="slider-caption-offset-y"
              disabled={editingDisabled || captions.style.positionAnchor === 'center'}
              min={10}
              max={42}
              step={1}
              value={captions.style.offsetYPct}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { offsetYPct: Number(ev.target.value) },
                  coalesceKey: 'caption-offset-y',
                })
              }
              className="w-full accent-emerald-400"
            />
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t(
                'editor.captions.outlinePxLabel',
                { px: captions.style.outlinePx.toFixed(1) },
                locale
              )}
            </span>
            <input
              type="range"
              data-testid="slider-caption-outline"
              disabled={editingDisabled}
              min={0}
              max={10}
              step={0.5}
              value={captions.style.outlinePx}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { outlinePx: Number(ev.target.value) },
                  coalesceKey: 'caption-outline',
                })
              }
              className="w-full accent-emerald-400"
            />
          </label>

          <label className="flex items-center gap-2">
            <input
              type="color"
              data-testid="color-caption-text"
              disabled={editingDisabled}
              value={captions.style.color}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { color: ev.target.value.toUpperCase() },
                })
              }
              className="h-6 w-8 rounded border border-slate-700 bg-transparent"
            />
            <span>{t('editor.captions.colorLabel', undefined, locale)}</span>
          </label>

          <label className="flex items-center gap-2">
            <input
              type="color"
              data-testid="color-caption-outline"
              disabled={editingDisabled}
              value={captions.style.outlineColor}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { outlineColor: ev.target.value.toUpperCase() },
                })
              }
              className="h-6 w-8 rounded border border-slate-700 bg-transparent"
            />
            <span>{t('editor.captions.outlineColorLabel', undefined, locale)}</span>
          </label>

          <label className="flex items-center gap-2">
            <input
              type="color"
              data-testid="color-caption-highlight"
              disabled={editingDisabled}
              value={captions.style.highlightColor}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { highlightColor: ev.target.value.toUpperCase() },
                })
              }
              className="h-6 w-8 rounded border border-slate-700 bg-transparent"
            />
            <span>{t('editor.captions.highlightColorLabel', undefined, locale)}</span>
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t('editor.captions.maxWordsLabel', undefined, locale)}
            </span>
            <input
              type="number"
              data-testid="input-caption-max-words"
              disabled={editingDisabled}
              min={1}
              max={10}
              value={captions.style.maxWordsPerLine}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { maxWordsPerLine: Number(ev.target.value) },
                })
              }
              className="w-full bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-100"
            />
          </label>

          <label className="space-y-1">
            <span className="block text-[11px] text-slate-400">
              {t('editor.captions.maxLinesLabel', undefined, locale)}
            </span>
            <select
              data-testid="select-caption-max-lines"
              disabled={editingDisabled}
              value={captions.style.maxLines}
              onChange={(ev) =>
                onDispatch({
                  type: 'setCaptionStyle',
                  patch: { maxLines: Number(ev.target.value) as 1 | 2 | 3 },
                })
              }
              className="w-full bg-slate-800 border border-slate-700 rounded px-2 py-1 text-slate-100"
            >
              {([1, 2, 3] as const).map((n) => (
                <option key={n} value={n}>
                  {String(n)}
                </option>
              ))}
            </select>
          </label>

          <div className="flex flex-col justify-end gap-1.5">
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                data-testid="toggle-caption-shadow"
                disabled={editingDisabled}
                checked={captions.style.shadow}
                onChange={(ev) =>
                  onDispatch({
                    type: 'setCaptionStyle',
                    patch: { shadow: ev.target.checked },
                  })
                }
                className="rounded accent-emerald-400"
              />
              <span>{t('editor.captions.shadowToggle', undefined, locale)}</span>
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                data-testid="toggle-caption-uppercase"
                disabled={editingDisabled}
                checked={captions.style.uppercase}
                onChange={(ev) =>
                  onDispatch({
                    type: 'setCaptionStyle',
                    patch: { uppercase: ev.target.checked },
                  })
                }
                className="rounded accent-emerald-400"
              />
              <span>{t('editor.captions.uppercaseToggle', undefined, locale)}</span>
            </label>
          </div>
        </div>

        {showDtwFallbackNotice && (
          <p data-testid="captions-dtw-fallback-note" className="text-[11px] text-amber-300">
            {t('editor.captions.dtwFallbackNote', undefined, locale)}
          </p>
        )}

        <p className="text-[11px] text-slate-400">
          {t('editor.captions.emojiNote', undefined, locale)} ·{' '}
          {t('editor.captions.previewMethodNote', undefined, locale)}
        </p>

        {/* Accurate 5-second FFmpeg/libass render preview action */}
        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          <button
            type="button"
            data-testid="btn-accurate-preview"
            disabled={editingDisabled || accuratePreviewLoading || captions.words.length === 0}
            onClick={() => void onRunAccuratePreview()}
            className="px-3 py-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white font-semibold disabled:opacity-40 disabled:cursor-not-allowed transition"
          >
            {accuratePreviewLoading
              ? t('editor.captions.accuratePreviewLoading', undefined, locale)
              : t('editor.captions.accuratePreviewButton', undefined, locale)}
          </button>
        </div>

        {accuratePreviewError && (
          <ErrorBanner
            testId="captions-accurate-preview-error"
            locale={locale}
            error={toErrorBannerModel(accuratePreviewError, locale)}
            onOpenDiagnostics={onOpenDiagnostics}
          />
        )}

        {accuratePreviewOutcome && accuratePreviewUrl && (
          <div
            data-testid="captions-accurate-preview-player"
            className="bg-slate-950 border border-indigo-700/70 rounded-lg p-3 space-y-2"
          >
            <div className="flex items-center justify-between">
              <span className="font-semibold text-indigo-200">
                {t('editor.captions.accuratePreviewTitle', undefined, locale)}
              </span>
              <button
                type="button"
                data-testid="btn-close-accurate-preview"
                onClick={onCloseAccuratePreview}
                className="px-2 py-0.5 rounded bg-slate-800 hover:bg-slate-700 text-slate-200 text-[11px]"
              >
                {t('editor.captions.accuratePreviewClose', undefined, locale)}
              </button>
            </div>
            <video
              controls
              autoPlay
              src={accuratePreviewUrl}
              className="w-40 aspect-[9/16] mx-auto rounded border border-slate-700 bg-black"
            />
          </div>
        )}
      </div>
    </div>
  );
}
