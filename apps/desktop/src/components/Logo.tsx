import { DEFAULT_LOCALE, SupportedLocale, t } from '@klypwise/i18n';

export interface LogoProps {
  variant?: 'mark' | 'tile';
  size?: number;
  showWordmark?: boolean;
  locale?: SupportedLocale;
  className?: string;
}

export function Logo({
  variant = 'mark',
  size = variant === 'tile' ? 32 : 22,
  showWordmark = false,
  locale = DEFAULT_LOCALE,
  className = '',
}: LogoProps) {
  const markWidth = Math.round((size * 296) / 348);

  return (
    <span className={`inline-flex items-center gap-2.5 shrink-0 ${className}`.trim()}>
      {variant === 'tile' ? (
        <svg
          width={size}
          height={size}
          viewBox="0 0 512 512"
          fill="none"
          aria-hidden="true"
          data-testid="klypwise-logo-tile"
          className="shrink-0"
        >
          <rect x="0" y="0" width="512" height="512" rx="112" fill="#12131D" />
          <g transform="translate(77.5, 46.5) scale(1.204)">
            <path d="M0 0H72V123L195 0H296L123 173L296 348H195L72 225V348H0Z" fill="#F4F3EF" />
            <polygon points="217,109 283,174 217,239 152,174" fill="#A6E56D" />
          </g>
        </svg>
      ) : (
        <svg
          width={markWidth}
          height={size}
          viewBox="0 0 296 348"
          fill="none"
          aria-hidden="true"
          data-testid="klypwise-logo-mark"
          className="shrink-0"
        >
          <path d="M0 0H72V123L195 0H296L123 173L296 348H195L72 225V348H0Z" fill="#F4F3EF" />
          <polygon points="217,109 283,174 217,239 152,174" fill="#A6E56D" />
        </svg>
      )}
      {showWordmark && (
        <span className="font-semibold text-[14px] tracking-[-0.01em] text-[#E8E9EC]">
          {t('app.name', undefined, locale)}
        </span>
      )}
    </span>
  );
}
