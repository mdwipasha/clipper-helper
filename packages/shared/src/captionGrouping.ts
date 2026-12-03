import type { CaptionWord } from './composition.js';
import type { CaptionStyle } from './template.js';

export const CAPTION_LINE_GAP_MS = 700;
/** Provisional safe-zone default bottom offset (percent from bottom -> block ~62-70% from top). */
export const DEFAULT_CAPTION_BOTTOM_OFFSET_PCT = 30;

export type CaptionStylePresetId = 'bersih' | 'tebal' | 'kotak';

export interface CaptionCueLine {
  words: CaptionWord[];
  text: string;
  t0: number;
  t1: number;
}

export interface CaptionCue {
  lines: CaptionCueLine[];
  t0: number;
  t1: number;
}

/**
 * Strips emoji and pictographs outside basic typography blocks for MVP compatibility
 * with bundled OFL TTF fonts (matches Rust `strip_emoji_for_mvp`).
 */
export function stripEmojiForMvp(input: string): string {
  let out = '';
  for (const ch of input) {
    const cp = ch.codePointAt(0) ?? 0;
    const isEmojiBlock =
      (cp >= 0x1f000 && cp <= 0x1faff) ||
      (cp >= 0x2600 && cp <= 0x27bf) ||
      cp === 0xfe0e ||
      cp === 0xfe0f ||
      cp === 0x200d ||
      cp === 0x20e3 ||
      (cp >= 0xe0020 && cp <= 0xe007f);
    if (!isEmojiBlock) {
      out += ch;
    }
  }
  return out;
}

export const CAPTION_STYLE_PRESETS: Record<CaptionStylePresetId, CaptionStyle> = {
  bersih: {
    fontFamily: 'Montserrat',
    fontSizePct: 4.5,
    weight: 700,
    color: '#FFFFFF',
    outlineColor: '#000000',
    outlinePx: 3,
    shadow: true,
    positionAnchor: 'bottom',
    offsetYPct: DEFAULT_CAPTION_BOTTOM_OFFSET_PCT,
    maxWordsPerLine: 4,
    maxLines: 2,
    animation: 'phrase',
    highlightColor: '#FACC15',
    uppercase: false,
  },
  tebal: {
    fontFamily: 'Anton',
    fontSizePct: 5.5,
    weight: 800,
    color: '#FFFFFF',
    outlineColor: '#000000',
    outlinePx: 6,
    shadow: true,
    positionAnchor: 'bottom',
    offsetYPct: DEFAULT_CAPTION_BOTTOM_OFFSET_PCT,
    maxWordsPerLine: 3,
    maxLines: 2,
    animation: 'word_highlight',
    highlightColor: '#FACC15',
    uppercase: true,
  },
  kotak: {
    fontFamily: 'Poppins',
    fontSizePct: 4.5,
    weight: 700,
    color: '#FFFFFF',
    outlineColor: '#111827',
    outlinePx: 8,
    shadow: false,
    positionAnchor: 'bottom',
    offsetYPct: DEFAULT_CAPTION_BOTTOM_OFFSET_PCT,
    maxWordsPerLine: 4,
    maxLines: 2,
    animation: 'phrase',
    highlightColor: '#38BDF8',
    uppercase: false,
  },
};

export function clampSafeOffsetYPct(
  anchor: CaptionStyle['positionAnchor'],
  offsetYPct: number
): number {
  if (anchor === 'top') {
    return Math.min(40, Math.max(10, offsetYPct));
  }
  if (anchor === 'center') {
    return Math.min(15, Math.max(-15, offsetYPct));
  }
  return Math.min(42, Math.max(16, offsetYPct));
}

/**
 * Mirrors Rust `effective_caption_animation`: `'word_highlight'` is active ONLY when
 * every word has `timingSource === 'dtw'`; otherwise falls back to `'phrase'`.
 */
export function effectiveCaptionAnimation(
  requested: CaptionStyle['animation'],
  words: CaptionWord[]
): 'none' | 'phrase' | 'word_highlight' {
  if (requested === 'word_highlight') {
    const allDtw = words.length > 0 && words.every((w) => w.timingSource === 'dtw');
    return allDtw ? 'word_highlight' : 'phrase';
  }
  if (requested === 'none') {
    return 'none';
  }
  return 'phrase';
}

/**
 * Pure word -> line -> cue grouper matching Rust `group_caption_words_into_cues`.
 */
export function groupCaptionWordsIntoCues(
  words: CaptionWord[],
  style: Pick<CaptionStyle, 'maxWordsPerLine' | 'maxLines' | 'uppercase'>
): CaptionCue[] {
  if (words.length === 0) {
    return [];
  }

  const maxPerLine = Math.min(50, Math.max(1, Math.trunc(style.maxWordsPerLine)));
  const maxLines = Math.min(3, Math.max(1, Math.trunc(style.maxLines)));

  const lines: CaptionCueLine[] = [];
  let currWords: CaptionWord[] = [];

  const flushLine = () => {
    if (currWords.length === 0) return;
    lines.push({
      words: currWords,
      text: currWords.map((w) => w.text).join(' '),
      t0: currWords[0].t0,
      t1: currWords[currWords.length - 1].t1,
    });
    currWords = [];
  };

  for (const w of words) {
    const cleaned = stripEmojiForMvp(w.text).trim();
    if (!cleaned) continue;
    const item: CaptionWord = {
      ...w,
      text: style.uppercase ? cleaned.toUpperCase() : cleaned,
    };

    if (currWords.length > 0) {
      const prev = currWords[currWords.length - 1];
      if (item.t0 - prev.t1 >= CAPTION_LINE_GAP_MS || currWords.length >= maxPerLine) {
        flushLine();
      }
    }

    const endsSentence = /[.!?]$/.test(item.text);
    currWords.push(item);

    if (currWords.length >= maxPerLine || (endsSentence && currWords.length >= 2)) {
      flushLine();
    }
  }
  flushLine();

  const cues: CaptionCue[] = [];
  let cueLines: CaptionCueLine[] = [];

  const flushCue = () => {
    if (cueLines.length === 0) return;
    cues.push({
      lines: cueLines,
      t0: cueLines[0].t0,
      t1: cueLines[cueLines.length - 1].t1,
    });
    cueLines = [];
  };

  for (const line of lines) {
    if (cueLines.length > 0) {
      const prev = cueLines[cueLines.length - 1];
      if (line.t0 - prev.t1 >= CAPTION_LINE_GAP_MS || cueLines.length >= maxLines) {
        flushCue();
      }
    }
    cueLines.push(line);
  }
  flushCue();

  return cues;
}
