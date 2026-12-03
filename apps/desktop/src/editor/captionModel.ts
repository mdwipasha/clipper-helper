import {
  CAPTION_STYLE_PRESETS,
  CaptionEdit,
  CaptionStyle,
  CaptionStylePresetId,
  CaptionWord,
  clampSafeOffsetYPct,
  Composition,
  DEFAULT_CAPTION_BOTTOM_OFFSET_PCT,
  SourceTranscript,
  stripEmojiForMvp,
  TimelineSegment,
} from '@clipper-helper/shared';

export function transcriptCoversTimelineClient(
  transcript: SourceTranscript | null | undefined,
  timeline: TimelineSegment[]
): boolean {
  if (!transcript || timeline.length === 0) return false;
  return timeline.every((seg) =>
    transcript.coverage.some(([c0, c1]) => c0 <= seg.inMs && seg.outMs <= c1)
  );
}

/**
 * Mirrors Rust `derive_caption_words_from_transcript` cleanly for instant 0 ms editor preview
 * across trim, inline edits, splits, merges, nudges, and deletions.
 */
export function deriveCaptionWordsClient(
  timeline: TimelineSegment[],
  transcript: SourceTranscript,
  edits: CaptionEdit[]
): CaptionWord[] {
  const editsById = new Map<string, CaptionEdit>();
  const insertsByAnchor = new Map<string, CaptionEdit[]>();

  for (const ed of edits) {
    if (ed.insertedAfter) {
      if (!ed.deleted) {
        const list = insertsByAnchor.get(ed.insertedAfter) ?? [];
        list.push(ed);
        insertsByAnchor.set(ed.insertedAfter, list);
      }
    } else {
      editsById.set(ed.wordId, ed);
    }
  }

  const derived: CaptionWord[] = [];
  let segOutputOffsetMs = 0;

  for (let segIdx = 0; segIdx < timeline.length; segIdx++) {
    const seg = timeline[segIdx];
    const segLen = Math.max(0, seg.outMs - seg.inMs);
    if (segLen <= 0) continue;

    const segIn = seg.inMs;
    const segOut = seg.outMs;

    for (const sw of transcript.words) {
      if (!sw.id) continue;
      const ed = editsById.get(sw.id);
      if (ed?.deleted) continue;

      const srcT0 = Math.max(0, ed?.t0 ?? sw.t0);
      const srcT1 = Math.max(srcT0 + 20, ed?.t1 ?? sw.t1);
      const center = (srcT0 + srcT1) * 0.5;
      if (center < segIn || center > segOut) continue;

      const rawText = ed?.text ?? sw.text;
      const cleanText = stripEmojiForMvp(rawText).trim();
      if (!cleanText) continue;

      const outT0 = Math.max(0, segOutputOffsetMs + (Math.max(srcT0, segIn) - segIn));
      const outT1 = Math.max(outT0 + 20, segOutputOffsetMs + (Math.min(srcT1, segOut) - segIn));
      const outputId = timeline.length === 1 || segIdx === 0 ? sw.id : `${sw.id}_s${segIdx}`;

      derived.push({
        id: outputId,
        t0: Math.round(outT0),
        t1: Math.round(outT1),
        text: cleanText,
        timingSource: sw.timingSource,
      });

      const inserts = insertsByAnchor.get(sw.id) ?? [];
      for (const ins of inserts) {
        if (ins.deleted) continue;
        const insText = stripEmojiForMvp(ins.text ?? '').trim();
        if (!insText) continue;
        const insSrcT0 = Math.max(segIn, ins.t0 ?? srcT1);
        const insSrcT1 = Math.max(insSrcT0 + 20, ins.t1 ?? insSrcT0 + 180);
        const insCenter = (insSrcT0 + insSrcT1) * 0.5;
        if (insCenter < segIn || insCenter > segOut) continue;
        const insOutT0 = Math.max(outT0, segOutputOffsetMs + (insSrcT0 - segIn));
        const insOutT1 = Math.max(
          insOutT0 + 20,
          segOutputOffsetMs + (Math.min(insSrcT1, segOut) - segIn)
        );
        derived.push({
          id: ins.wordId,
          t0: Math.round(insOutT0),
          t1: Math.round(insOutT1),
          text: insText,
          timingSource: sw.timingSource,
        });
      }
    }

    segOutputOffsetMs += segLen;
  }

  derived.sort((a, b) => a.t0 - b.t0 || a.t1 - b.t1);
  let prevT0 = 0;
  for (const w of derived) {
    if (w.t0 < prevT0) w.t0 = prevT0;
    if (w.t1 < w.t0 + 20) w.t1 = w.t0 + 20;
    prevT0 = w.t0;
  }

  return derived;
}

/**
 * Re-derives `captions.words` and `status` when timeline or edits change.
 * When `transcript` is absent, maps/filters existing `comp.captions.words` cleanly.
 */
export function rederiveCompositionCaptions(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  nextEdits: CaptionEdit[]
): Composition['captions'] {
  if (!transcript) {
    return {
      ...comp.captions,
      edits: nextEdits,
    };
  }
  const words = deriveCaptionWordsClient(comp.timeline, transcript, nextEdits);
  const status =
    comp.captions.status === 'running'
      ? 'running'
      : transcriptCoversTimelineClient(transcript, comp.timeline)
        ? 'ready'
        : 'stale';
  return {
    ...comp.captions,
    status,
    words,
    edits: nextEdits,
  };
}

/** Converts an output-timeline ms timestamp to SOURCE ms for the matching timeline segment. */
function outputMsToSourceMs(timeline: TimelineSegment[], outMs: number): number {
  let cursor = 0;
  for (const seg of timeline) {
    const dur = Math.max(0, seg.outMs - seg.inMs);
    if (outMs <= cursor + dur || seg === timeline[timeline.length - 1]) {
      return Math.max(seg.inMs, seg.inMs + (outMs - cursor));
    }
    cursor += dur;
  }
  return outMs;
}

function upsertCaptionEdit(edits: CaptionEdit[], patch: CaptionEdit): CaptionEdit[] {
  const idx = edits.findIndex((e) => e.wordId === patch.wordId);
  if (idx === -1) return [...edits, patch];
  const merged: CaptionEdit = { ...edits[idx], ...patch };
  return [...edits.slice(0, idx), merged, ...edits.slice(idx + 1)];
}

/** Resolves current SOURCE timestamps for `word` cleanly across transcript / edits / timeline. */
function resolveWordSourceBounds(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  word: CaptionWord
): { srcT0: number; srcT1: number } {
  const existingEdit = comp.captions.edits.find((e) => e.wordId === word.id);
  if (existingEdit?.t0 !== undefined && existingEdit?.t1 !== undefined) {
    return { srcT0: existingEdit.t0, srcT1: existingEdit.t1 };
  }
  const baseWord = transcript?.words.find((sw) => sw.id === word.id);
  if (baseWord) {
    return {
      srcT0: existingEdit?.t0 ?? baseWord.t0,
      srcT1: existingEdit?.t1 ?? baseWord.t1,
    };
  }
  const srcT0 = outputMsToSourceMs(comp.timeline, word.t0);
  const srcT1 = Math.max(srcT0 + 20, outputMsToSourceMs(comp.timeline, word.t1));
  return { srcT0, srcT1 };
}

export function editCaptionWordTextModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string,
  rawText: string
): Composition['captions'] {
  const cleanText = stripEmojiForMvp(rawText).trim();
  if (!cleanText) {
    return deleteCaptionWordModel(comp, transcript, wordId);
  }
  const nextEdits = upsertCaptionEdit(comp.captions.edits, { wordId, text: cleanText });
  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }
  return {
    ...comp.captions,
    edits: nextEdits,
    words: comp.captions.words.map((w) => (w.id === wordId ? { ...w, text: cleanText } : w)),
  };
}

export function nudgeCaptionWordTimingModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string,
  deltaMs: number
): Composition['captions'] {
  const word = comp.captions.words.find((w) => w.id === wordId);
  if (!word) return comp.captions;

  const { srcT0, srcT1 } = resolveWordSourceBounds(comp, transcript, word);
  const dur = Math.max(20, srcT1 - srcT0);
  const nextSrcT0 = Math.max(0, Math.round(srcT0 + deltaMs));
  const nextSrcT1 = nextSrcT0 + dur;

  const nextEdits = upsertCaptionEdit(comp.captions.edits, {
    wordId,
    t0: nextSrcT0,
    t1: nextSrcT1,
  });
  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }
  const nextOutT0 = Math.max(0, Math.round(word.t0 + deltaMs));
  const nextOutT1 = nextOutT0 + Math.max(20, word.t1 - word.t0);
  const updatedWords = comp.captions.words
    .map((w) => (w.id === wordId ? { ...w, t0: nextOutT0, t1: nextOutT1 } : w))
    .sort((a, b) => a.t0 - b.t0 || a.t1 - b.t1);
  return {
    ...comp.captions,
    edits: nextEdits,
    words: updatedWords,
  };
}

export function deleteCaptionWordModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string
): Composition['captions'] {
  const existingInsert = comp.captions.edits.find((e) => e.wordId === wordId && e.insertedAfter);
  const nextEdits = existingInsert
    ? comp.captions.edits.filter((e) => e.wordId !== wordId)
    : upsertCaptionEdit(comp.captions.edits, { wordId, deleted: true });
  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }
  return {
    ...comp.captions,
    edits: nextEdits,
    words: comp.captions.words.filter((w) => w.id !== wordId),
  };
}

export function splitCaptionWordModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string
): Composition['captions'] {
  const idx = comp.captions.words.findIndex((w) => w.id === wordId);
  if (idx === -1) return comp.captions;
  const target = comp.captions.words[idx];
  const trimmed = target.text.trim();
  if (trimmed.length < 2) return comp.captions;

  // Prefer whitespace split; else split roughly half chars
  const partsBySpace = trimmed.split(/\s+/);
  let leftText: string;
  let rightText: string;
  if (partsBySpace.length >= 2) {
    const mid = Math.ceil(partsBySpace.length / 2);
    leftText = partsBySpace.slice(0, mid).join(' ');
    rightText = partsBySpace.slice(mid).join(' ');
  } else {
    const midChar = Math.ceil(trimmed.length / 2);
    leftText = trimmed.slice(0, midChar);
    rightText = trimmed.slice(midChar);
  }
  if (!leftText || !rightText) return comp.captions;

  const { srcT0, srcT1 } = resolveWordSourceBounds(comp, transcript, target);
  const span = Math.max(40, srcT1 - srcT0);
  const splitSrcMs = Math.round(srcT0 + span * 0.5);
  const anchorId = comp.captions.edits.find((e) => e.wordId === wordId)?.insertedAfter ?? wordId;
  const newWordId = `ins_${wordId.slice(0, 8)}_${Math.round(splitSrcMs)}`;

  let nextEdits = upsertCaptionEdit(comp.captions.edits, {
    wordId,
    text: leftText,
    t0: srcT0,
    t1: splitSrcMs,
  });
  nextEdits = upsertCaptionEdit(nextEdits, {
    wordId: newWordId,
    insertedAfter: anchorId,
    text: rightText,
    t0: splitSrcMs,
    t1: Math.max(splitSrcMs + 20, srcT1),
  });

  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }

  const outSpan = Math.max(40, target.t1 - target.t0);
  const splitOutMs = Math.round(target.t0 + outSpan * 0.5);
  const updatedWords = [...comp.captions.words];
  updatedWords.splice(
    idx,
    1,
    { ...target, text: leftText, t1: splitOutMs },
    {
      id: newWordId,
      text: rightText,
      t0: splitOutMs,
      t1: Math.max(splitOutMs + 20, target.t1),
      timingSource: target.timingSource,
    }
  );
  return {
    ...comp.captions,
    edits: nextEdits,
    words: updatedWords,
  };
}

export function mergeCaptionWordWithNextModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string
): Composition['captions'] {
  const idx = comp.captions.words.findIndex((w) => w.id === wordId);
  if (idx === -1 || idx + 1 >= comp.captions.words.length) return comp.captions;

  const first = comp.captions.words[idx];
  const second = comp.captions.words[idx + 1];
  const firstSrc = resolveWordSourceBounds(comp, transcript, first);
  const secondSrc = resolveWordSourceBounds(comp, transcript, second);
  const mergedText = `${first.text} ${second.text}`.trim();

  let nextEdits = upsertCaptionEdit(comp.captions.edits, {
    wordId: first.id,
    text: mergedText,
    t0: firstSrc.srcT0,
    t1: Math.max(firstSrc.srcT0 + 20, secondSrc.srcT1),
  });
  const secondIsInsert = Boolean(
    comp.captions.edits.find((e) => e.wordId === second.id && e.insertedAfter)
  );
  nextEdits = secondIsInsert
    ? nextEdits.filter((e) => e.wordId !== second.id)
    : upsertCaptionEdit(nextEdits, { wordId: second.id, deleted: true });

  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }

  const updatedWords = [...comp.captions.words];
  updatedWords.splice(idx, 2, {
    ...first,
    text: mergedText,
    t1: Math.max(first.t0 + 20, second.t1),
  });
  return {
    ...comp.captions,
    edits: nextEdits,
    words: updatedWords,
  };
}

export function resetCaptionWordModel(
  comp: Composition,
  transcript: SourceTranscript | null | undefined,
  wordId: string
): Composition['captions'] {
  const nextEdits = comp.captions.edits.filter(
    (e) => e.wordId !== wordId && e.insertedAfter !== wordId
  );
  if (transcript) {
    return rederiveCompositionCaptions(comp, transcript, nextEdits);
  }
  return {
    ...comp.captions,
    edits: nextEdits,
  };
}

export function applyPresetStyleModel(
  _style: CaptionStyle,
  presetId: CaptionStylePresetId
): CaptionStyle {
  const base = CAPTION_STYLE_PRESETS[presetId];
  return {
    ...base,
    // Keep positionAnchor if caller expects preset to reset full look cleanly:
    offsetYPct: clampSafeOffsetYPct(base.positionAnchor, base.offsetYPct),
  };
}

export function patchCaptionStyleModel(
  style: CaptionStyle,
  patch: Partial<CaptionStyle>
): CaptionStyle {
  const merged: CaptionStyle = { ...style, ...patch };
  return {
    ...merged,
    fontSizePct: Math.min(15, Math.max(1, Number(merged.fontSizePct) || 4.5)),
    outlinePx: Math.min(15, Math.max(0, Number(merged.outlinePx) || 0)),
    maxWordsPerLine: Math.min(50, Math.max(1, Math.round(Number(merged.maxWordsPerLine) || 4))),
    offsetYPct: clampSafeOffsetYPct(
      merged.positionAnchor,
      Number(merged.offsetYPct) || DEFAULT_CAPTION_BOTTOM_OFFSET_PCT
    ),
  };
}
