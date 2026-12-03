import { SupportedLocale, t } from '@clipper-helper/i18n';

export interface FirstRunNoticeModalProps {
  locale: SupportedLocale;
  isFirstRunBlocking: boolean;
  isSaving: boolean;
  onAcknowledge: () => void | Promise<void>;
  onClose?: () => void;
}

export function FirstRunNoticeModal({
  locale,
  isFirstRunBlocking,
  isSaving,
  onAcknowledge,
  onClose,
}: FirstRunNoticeModalProps) {
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="first-run-notice-title"
      data-testid="first-run-notice-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/85 backdrop-blur-sm p-4"
    >
      <div className="w-full max-w-xl bg-slate-900 border border-indigo-700/70 rounded-2xl shadow-2xl p-6 space-y-4">
        <div className="space-y-1">
          <h2 id="first-run-notice-title" className="text-lg font-bold text-white">
            {t('firstRun.title', undefined, locale)}
          </h2>
          <p className="text-sm text-slate-300">{t('firstRun.intro', undefined, locale)}</p>
        </div>

        <div className="space-y-3 text-sm">
          <div className="bg-slate-950/80 border border-slate-800 rounded-xl p-3.5 space-y-1">
            <h3 className="font-semibold text-indigo-200">
              {t('firstRun.rightsTitle', undefined, locale)}
            </h3>
            <p className="text-xs text-slate-300 leading-relaxed">
              {t('firstRun.rightsBody', undefined, locale)}
            </p>
          </div>

          <div className="bg-slate-950/80 border border-slate-800 rounded-xl p-3.5 space-y-1">
            <h3 className="font-semibold text-indigo-200">
              {t('firstRun.localDownloadTitle', undefined, locale)}
            </h3>
            <p className="text-xs text-slate-300 leading-relaxed">
              {t('firstRun.localDownloadBody', undefined, locale)}
            </p>
          </div>

          <div className="bg-slate-950/80 border border-slate-800 rounded-xl p-3.5 space-y-1">
            <h3 className="font-semibold text-indigo-200">
              {t('firstRun.diagnosticsTitle', undefined, locale)}
            </h3>
            <p className="text-xs text-slate-300 leading-relaxed">
              {t('firstRun.diagnosticsBody', undefined, locale)}
            </p>
          </div>
        </div>

        <p className="text-xs text-slate-400">{t('firstRun.rereadHint', undefined, locale)}</p>

        <div className="flex items-center justify-end gap-2 pt-2">
          {!isFirstRunBlocking && onClose && (
            <button
              type="button"
              onClick={onClose}
              className="px-4 py-2 rounded-lg text-sm font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 border border-slate-700 transition"
            >
              {t('firstRun.closeButton', undefined, locale)}
            </button>
          )}
          <button
            type="button"
            disabled={isSaving}
            onClick={() => void onAcknowledge()}
            data-testid="first-run-accept-btn"
            className="px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 text-white transition"
          >
            {isSaving
              ? t('firstRun.savingButton', undefined, locale)
              : t('firstRun.acceptButton', undefined, locale)}
          </button>
        </div>
      </div>
    </div>
  );
}
