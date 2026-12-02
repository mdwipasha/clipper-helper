import type {
  CaptionStyle,
  CaptionStylePresetId,
  Composition,
  Rect,
  SourceTranscript,
} from '@clipper-helper/shared';
import {
  applyPresetStyleModel,
  deleteCaptionWordModel,
  editCaptionWordTextModel,
  mergeCaptionWordWithNextModel,
  nudgeCaptionWordTimingModel,
  patchCaptionStyleModel,
  rederiveCompositionCaptions,
  resetCaptionWordModel,
  splitCaptionWordModel,
} from './captionModel';
import {
  centerCropRect,
  clampCropRect,
  defaultCropRect,
  panCropRect,
  zoomCropRect,
} from './cropMath';
import { clampTrimRange, DEFAULT_MIN_CLIP_MS, RationalFps, stepByFrames } from './frameMath';

export const MAX_UNDO_STACK = 200;

export type PlaybackRate = 0.5 | 1 | 2;

export type SaveStatus = 'saved' | 'saving' | 'dirty' | 'error';

export interface EditorUiState {
  playheadMs: number;
  isPlaying: boolean;
  loopSelection: boolean;
  muted: boolean;
  playbackRate: PlaybackRate;
}

export interface EditorHistorySnapshot {
  inMs: number;
  outMs: number;
  crop: Rect;
  captions: Composition['captions'];
}

export interface EditorHistoryEntry {
  kind: EditorAction['type'];
  coalesceKey?: string | undefined;
  before: EditorHistorySnapshot;
  after: EditorHistorySnapshot;
}

export interface EditorConfigBounds {
  fps: RationalFps;
  sourceWidth: number;
  sourceHeight: number;
  sourceDurationMs: number;
  minClipMs: number;
  maxClipMs: number;
}

export interface EditorState {
  composition: Composition;
  transcript: SourceTranscript | null;
  bounds: EditorConfigBounds;
  ui: EditorUiState;
  undoStack: EditorHistoryEntry[];
  redoStack: EditorHistoryEntry[];
  savedSignature: string;
  dirty: boolean;
}

export type EditorAction =
  | {
      type: 'setTrim';
      inMs: number;
      outMs: number;
      anchor?: 'in' | 'out' | 'both';
      coalesceKey?: string;
    }
  | { type: 'nudgeIn'; deltaFrames?: number; deltaMs?: number; coalesceKey?: string }
  | { type: 'nudgeOut'; deltaFrames?: number; deltaMs?: number; coalesceKey?: string }
  | { type: 'setCrop'; crop: Rect; coalesceKey?: string }
  | { type: 'pan'; dx: number; dy: number; coalesceKey?: string }
  | { type: 'zoom'; factor: number; coalesceKey?: string }
  | { type: 'resetCrop' }
  | { type: 'centerCrop' }
  | { type: 'setCaptionsEnabled'; enabled: boolean }
  | { type: 'setCaptionsLanguage'; language: Composition['captions']['language'] }
  | { type: 'applyCaptionPreset'; preset: CaptionStylePresetId }
  | { type: 'setCaptionStyle'; patch: Partial<CaptionStyle>; coalesceKey?: string }
  | { type: 'editCaptionWordText'; wordId: string; text: string; coalesceKey?: string }
  | { type: 'nudgeCaptionWordTiming'; wordId: string; deltaMs: number; coalesceKey?: string }
  | { type: 'deleteCaptionWord'; wordId: string }
  | { type: 'splitCaptionWord'; wordId: string }
  | { type: 'mergeCaptionWordWithNext'; wordId: string }
  | { type: 'resetCaptionWord'; wordId: string }
  | { type: 'resetAllCaptionEdits' };

export function compositionEditSignature(comp: Composition): string {
  const seg = comp.timeline[0];
  const crop = comp.layout.mode === 'fill' ? comp.layout.crop : null;
  return JSON.stringify({
    inMs: seg?.inMs ?? 0,
    outMs: seg?.outMs ?? 0,
    crop,
    captions: comp.captions,
  });
}

export function getTrimBounds(comp: Composition): { inMs: number; outMs: number } {
  const seg = comp.timeline[0];
  return {
    inMs: seg ? Math.round(seg.inMs) : 0,
    outMs: seg ? Math.round(seg.outMs) : 0,
  };
}

export function getFillCrop(comp: Composition, sw: number, sh: number): Rect {
  if (comp.layout.mode === 'fill') {
    return clampCropRect(comp.layout.crop, sw, sh);
  }
  return defaultCropRect(sw, sh);
}

export function createEditorState(
  initialComposition: Composition,
  bounds: Partial<EditorConfigBounds> & { fps: RationalFps; maxClipMs: number },
  transcript: SourceTranscript | null = null
): EditorState {
  const src = initialComposition.sources[0];
  const sw = bounds.sourceWidth ?? src?.width ?? 1920;
  const sh = bounds.sourceHeight ?? src?.height ?? 1080;
  const dur = bounds.sourceDurationMs ?? src?.durationMs ?? 60_000;
  const minClipMs = bounds.minClipMs ?? DEFAULT_MIN_CLIP_MS;

  const seg = initialComposition.timeline[0];
  const clamped = clampTrimRange(
    seg?.inMs ?? 0,
    seg?.outMs ?? dur,
    dur,
    bounds.fps,
    minClipMs,
    'both'
  );
  const crop = getFillCrop(initialComposition, sw, sh);

  const normalizedComp: Composition = {
    ...initialComposition,
    timeline: [
      {
        id: seg?.id ?? 'seg-1',
        sourceId: seg?.sourceId ?? src?.id ?? 'src-1',
        inMs: clamped.inMs,
        outMs: clamped.outMs,
      },
      ...initialComposition.timeline.slice(1),
    ],
    layout: { mode: 'fill', crop },
  };

  return {
    composition: normalizedComp,
    transcript,
    bounds: {
      fps: bounds.fps,
      sourceWidth: sw,
      sourceHeight: sh,
      sourceDurationMs: dur,
      minClipMs,
      maxClipMs: bounds.maxClipMs,
    },
    ui: {
      playheadMs: clamped.inMs,
      isPlaying: false,
      loopSelection: false,
      muted: false,
      playbackRate: 1,
    },
    undoStack: [],
    redoStack: [],
    savedSignature: compositionEditSignature(normalizedComp),
    dirty: false,
  };
}

function applyHistorySnapshot(comp: Composition, snap: EditorHistorySnapshot): Composition {
  const firstSeg = comp.timeline[0];
  return {
    ...comp,
    timeline: [
      {
        id: firstSeg?.id ?? 'seg-1',
        sourceId: firstSeg?.sourceId ?? comp.sources[0]?.id ?? 'src-1',
        inMs: snap.inMs,
        outMs: snap.outMs,
      },
      ...comp.timeline.slice(1),
    ],
    layout: { mode: 'fill', crop: snap.crop },
    captions: snap.captions,
  };
}

export function executeEditorCommand(state: EditorState, action: EditorAction): EditorState {
  const { fps, sourceWidth, sourceHeight, sourceDurationMs, minClipMs } = state.bounds;
  const beforeTrim = getTrimBounds(state.composition);
  const beforeCrop = getFillCrop(state.composition, sourceWidth, sourceHeight);
  const beforeCaptions = state.composition.captions;

  let nextTrim = beforeTrim;
  let nextCrop = beforeCrop;
  let nextCaptions = beforeCaptions;
  let coalesceKey: string | undefined;
  let trimChanged = false;

  switch (action.type) {
    case 'setTrim': {
      nextTrim = clampTrimRange(
        action.inMs,
        action.outMs,
        sourceDurationMs,
        fps,
        minClipMs,
        action.anchor ?? 'both'
      );
      coalesceKey = action.coalesceKey;
      trimChanged = true;
      break;
    }
    case 'nudgeIn': {
      const targetIn =
        typeof action.deltaFrames === 'number'
          ? stepByFrames(beforeTrim.inMs, action.deltaFrames, fps, sourceDurationMs)
          : beforeTrim.inMs + (action.deltaMs ?? 0);
      nextTrim = clampTrimRange(targetIn, beforeTrim.outMs, sourceDurationMs, fps, minClipMs, 'in');
      coalesceKey = action.coalesceKey;
      trimChanged = true;
      break;
    }
    case 'nudgeOut': {
      const targetOut =
        typeof action.deltaFrames === 'number'
          ? stepByFrames(beforeTrim.outMs, action.deltaFrames, fps, sourceDurationMs)
          : beforeTrim.outMs + (action.deltaMs ?? 0);
      nextTrim = clampTrimRange(
        beforeTrim.inMs,
        targetOut,
        sourceDurationMs,
        fps,
        minClipMs,
        'out'
      );
      coalesceKey = action.coalesceKey;
      trimChanged = true;
      break;
    }
    case 'setCrop': {
      nextCrop = clampCropRect(action.crop, sourceWidth, sourceHeight);
      coalesceKey = action.coalesceKey;
      break;
    }
    case 'pan': {
      nextCrop = panCropRect(beforeCrop, action.dx, action.dy, sourceWidth, sourceHeight);
      coalesceKey = action.coalesceKey;
      break;
    }
    case 'zoom': {
      nextCrop = zoomCropRect(beforeCrop, action.factor, sourceWidth, sourceHeight);
      coalesceKey = action.coalesceKey;
      break;
    }
    case 'resetCrop': {
      nextCrop = defaultCropRect(sourceWidth, sourceHeight);
      break;
    }
    case 'centerCrop': {
      nextCrop = centerCropRect(beforeCrop, sourceWidth, sourceHeight);
      break;
    }
    case 'setCaptionsEnabled': {
      nextCaptions = { ...beforeCaptions, enabled: action.enabled };
      break;
    }
    case 'setCaptionsLanguage': {
      nextCaptions = { ...beforeCaptions, language: action.language };
      break;
    }
    case 'applyCaptionPreset': {
      nextCaptions = {
        ...beforeCaptions,
        style: applyPresetStyleModel(beforeCaptions.style, action.preset),
      };
      break;
    }
    case 'setCaptionStyle': {
      coalesceKey = action.coalesceKey;
      nextCaptions = {
        ...beforeCaptions,
        style: patchCaptionStyleModel(beforeCaptions.style, action.patch),
      };
      break;
    }
    case 'editCaptionWordText': {
      coalesceKey = action.coalesceKey;
      nextCaptions = editCaptionWordTextModel(
        state.composition,
        state.transcript,
        action.wordId,
        action.text
      );
      break;
    }
    case 'nudgeCaptionWordTiming': {
      coalesceKey = action.coalesceKey;
      nextCaptions = nudgeCaptionWordTimingModel(
        state.composition,
        state.transcript,
        action.wordId,
        action.deltaMs
      );
      break;
    }
    case 'deleteCaptionWord': {
      nextCaptions = deleteCaptionWordModel(state.composition, state.transcript, action.wordId);
      break;
    }
    case 'splitCaptionWord': {
      nextCaptions = splitCaptionWordModel(state.composition, state.transcript, action.wordId);
      break;
    }
    case 'mergeCaptionWordWithNext': {
      nextCaptions = mergeCaptionWordWithNextModel(
        state.composition,
        state.transcript,
        action.wordId
      );
      break;
    }
    case 'resetCaptionWord': {
      nextCaptions = resetCaptionWordModel(state.composition, state.transcript, action.wordId);
      break;
    }
    case 'resetAllCaptionEdits': {
      nextCaptions = rederiveCompositionCaptions(state.composition, state.transcript, []);
      break;
    }
  }

  if (trimChanged && state.transcript) {
    const tempComp = applyHistorySnapshot(state.composition, {
      inMs: nextTrim.inMs,
      outMs: nextTrim.outMs,
      crop: nextCrop,
      captions: nextCaptions,
    });
    nextCaptions = rederiveCompositionCaptions(tempComp, state.transcript, nextCaptions.edits);
  }

  const nextComp = applyHistorySnapshot(state.composition, {
    inMs: nextTrim.inMs,
    outMs: nextTrim.outMs,
    crop: nextCrop,
    captions: nextCaptions,
  });

  const beforeSnap: EditorHistorySnapshot = {
    inMs: beforeTrim.inMs,
    outMs: beforeTrim.outMs,
    crop: beforeCrop,
    captions: beforeCaptions,
  };
  const afterSnap: EditorHistorySnapshot = {
    inMs: nextTrim.inMs,
    outMs: nextTrim.outMs,
    crop: nextCrop,
    captions: nextCaptions,
  };

  if (JSON.stringify(beforeSnap) === JSON.stringify(afterSnap)) {
    return state;
  }

  const top = state.undoStack[state.undoStack.length - 1];
  const shouldCoalesce =
    Boolean(coalesceKey) && top && top.kind === action.type && top.coalesceKey === coalesceKey;

  let nextUndo: EditorHistoryEntry[];
  if (shouldCoalesce && top) {
    const merged: EditorHistoryEntry = {
      ...top,
      after: afterSnap,
    };
    nextUndo = [...state.undoStack.slice(0, -1), merged];
  } else {
    const entry: EditorHistoryEntry = {
      kind: action.type,
      coalesceKey,
      before: beforeSnap,
      after: afterSnap,
    };
    nextUndo = [...state.undoStack, entry].slice(-MAX_UNDO_STACK);
  }

  return {
    ...state,
    composition: nextComp,
    undoStack: nextUndo,
    redoStack: [],
    dirty: compositionEditSignature(nextComp) !== state.savedSignature,
  };
}

export function undoEditorCommand(state: EditorState): EditorState {
  const entry = state.undoStack[state.undoStack.length - 1];
  if (!entry) return state;

  const nextComp = applyHistorySnapshot(state.composition, entry.before);
  return {
    ...state,
    composition: nextComp,
    undoStack: state.undoStack.slice(0, -1),
    redoStack: [...state.redoStack, entry].slice(-MAX_UNDO_STACK),
    dirty: compositionEditSignature(nextComp) !== state.savedSignature,
  };
}

export function redoEditorCommand(state: EditorState): EditorState {
  const entry = state.redoStack[state.redoStack.length - 1];
  if (!entry) return state;

  const nextComp = applyHistorySnapshot(state.composition, entry.after);
  return {
    ...state,
    composition: nextComp,
    undoStack: [...state.undoStack, entry].slice(-MAX_UNDO_STACK),
    redoStack: state.redoStack.slice(0, -1),
    dirty: compositionEditSignature(nextComp) !== state.savedSignature,
  };
}

export function markEditorSaved(
  state: EditorState,
  persistedComposition?: Composition
): EditorState {
  const comp = persistedComposition ?? state.composition;
  const sig = compositionEditSignature(comp);
  return {
    ...state,
    composition: persistedComposition ?? state.composition,
    savedSignature: sig,
    dirty: compositionEditSignature(persistedComposition ?? state.composition) !== sig,
  };
}

export function syncTranscriptAndCaptionsFromBackend(
  state: EditorState,
  persistedComposition: Composition,
  transcript: SourceTranscript | null
): EditorState {
  const mergedComp: Composition = {
    ...state.composition,
    captions: persistedComposition.captions,
  };
  return {
    ...state,
    composition: mergedComp,
    transcript,
    savedSignature: compositionEditSignature(mergedComp),
    dirty: false,
  };
}
