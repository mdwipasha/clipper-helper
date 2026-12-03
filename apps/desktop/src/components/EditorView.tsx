import { SupportedLocale, t } from '@clipper-helper/i18n';
import {
  clampSafeOffsetYPct,
  Composition,
  CompositionSchema,
  effectiveCaptionAnimation,
  groupCaptionWordsIntoCues,
  Rect,
  SourceTranscriptSchema,
} from '@clipper-helper/shared';
import { convertFileSrc } from '@tauri-apps/api/core';
import {
  MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  WheelEvent as ReactWheelEvent,
} from 'react';
import {
  cropRectToCssTransform,
  evaluateCropSourceQuality,
  getZoomFromCropRect,
  MAX_CROP_ZOOM,
  MIN_CROP_ZOOM,
} from '../editor/cropMath';
import {
  createEditorState,
  EditorAction,
  EditorState,
  executeEditorCommand,
  getFillCrop,
  getTrimBounds,
  markEditorSaved,
  redoEditorCommand,
  syncTranscriptAndCaptionsFromBackend,
  undoEditorCommand,
} from '../editor/editorState';
import {
  DEFAULT_MIN_CLIP_MS,
  frameDurationMs,
  snapMsToFrame,
  stepByFramesTarget,
} from '../editor/frameMath';
import {
  AppCommandError,
  CaptionsEtaPreview,
  commands,
  events,
  JobEventPayload,
  JobRecord,
  PreviewCaptionsClipOutcome,
  ProjectMediaInfo,
  ProjectRecord,
  ThumbnailProgressEvent,
} from '../ipc/bindings';
import { EditorCaptionPanel } from './EditorCaptionPanel';
import { EditorTimeline, FilmstripStatus } from './EditorTimeline';
import { ErrorBanner, toErrorBannerModel } from './ErrorBanner';
import { estimateExportOutputSizeBytes, ExportPanel, ExportPanelMode } from './ExportPanel';

export interface EditorViewProps {
  locale: SupportedLocale;
  project: ProjectRecord;
  workspaceRoot: string | null;
  onBackHome: () => void;
  onChangeRange: (updated?: ProjectRecord) => void;
  onOpenDiagnostics: () => void;
  onProjectUpdated: (project: ProjectRecord) => void;
  onStartGenerate?: (projectId: string) => Promise<JobRecord | null>;
}

type SaveStatus = 'saved' | 'dirty' | 'saving' | 'error';

const ALLOWED_REL_PREFIX = /^(cache|projects)\//;

export function buildWorkspaceAssetUrl(
  workspaceRoot: string | null,
  relPath: string | null
): string | null {
  if (!relPath || !ALLOWED_REL_PREFIX.test(relPath) || relPath.includes('..')) {
    return null;
  }
  if (!workspaceRoot) {
    return convertFileSrc(relPath);
  }
  const cleanRoot = workspaceRoot.replace(/[\\/]+$/, '');
  const sep = cleanRoot.includes('\\') && !cleanRoot.includes('/') ? '\\' : '/';
  const joined = `${cleanRoot}${sep}${relPath.split('/').join(sep)}`;
  return convertFileSrc(joined);
}

type VideoFrameCb = (now: number, meta: { mediaTime?: number }) => void;

type VideoWithFrameCallback = HTMLVideoElement & {
  requestVideoFrameCallback?: (cb: VideoFrameCb) => number;
  cancelVideoFrameCallback?: (handle: number) => void;
};

export function EditorView({
  locale,
  project,
  workspaceRoot,
  onBackHome,
  onChangeRange,
  onOpenDiagnostics,
  onProjectUpdated,
  onStartGenerate,
}: EditorViewProps) {
  const [media, setMedia] = useState<ProjectMediaInfo | null>(null);
  const [loadError, setLoadError] = useState<AppCommandError | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [editorState, setEditorState] = useState<EditorState | null>(null);

  const [saveStatus, setSaveStatus] = useState<SaveStatus>('saved');
  const [saveError, setSaveError] = useState<AppCommandError | null>(null);
  const [decodeError, setDecodeError] = useState<boolean>(false);
  const [reproxyLoading, setReproxyLoading] = useState<boolean>(false);

  const [pendingNav, setPendingNav] = useState<'home' | 'range' | null>(null);

  const [isPlaying, setIsPlaying] = useState<boolean>(false);
  const [loopSelection, setLoopSelection] = useState<boolean>(true);
  const [muted, setMuted] = useState<boolean>(false);
  const [playbackRate, setPlaybackRate] = useState<0.5 | 1 | 2>(1);
  const [playheadMs, setPlayheadMs] = useState<number>(0);

  const [filmstripFrames, setFilmstripFrames] = useState<string[]>([]);
  const [filmstripStatus, setFilmstripStatus] = useState<FilmstripStatus>('idle');
  const [filmstripProgress, setFilmstripProgress] = useState<ThumbnailProgressEvent | null>(null);

  // Export state
  const [exportMode, setExportMode] = useState<ExportPanelMode | null>(null);
  const [exportJob, setExportJob] = useState<JobRecord | null>(null);
  const [exportLiveEvent, setExportLiveEvent] = useState<JobEventPayload | null>(null);
  const [exportOutputDir, setExportOutputDir] = useState<string>('');
  const [exportEncoderLabel, setExportEncoderLabel] = useState<string>('');
  const [exportBusyError, setExportBusyError] = useState<AppCommandError | null>(null);
  const [exportHistory, setExportHistory] = useState<JobRecord[]>([]);

  // Right-side panel tab + Captions state (M1.6)
  const [activeTab, setActiveTab] = useState<'frame' | 'captions'>('frame');
  const [captionsEtaPreview, setCaptionsEtaPreview] = useState<CaptionsEtaPreview | null>(null);
  const [captionJob, setCaptionJob] = useState<JobRecord | null>(null);
  const [captionLiveEvent, setCaptionLiveEvent] = useState<JobEventPayload | null>(null);
  const [captionBusyError, setCaptionBusyError] = useState<AppCommandError | null>(null);
  const [accuratePreviewLoading, setAccuratePreviewLoading] = useState<boolean>(false);
  const [accuratePreviewOutcome, setAccuratePreviewOutcome] =
    useState<PreviewCaptionsClipOutcome | null>(null);
  const [accuratePreviewError, setAccuratePreviewError] = useState<AppCommandError | null>(null);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const overviewCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const overviewContainerRef = useRef<HTMLDivElement | null>(null);
  const previewContainerRef = useRef<HTMLDivElement | null>(null);
  const lastOverviewDrawRef = useRef<number>(0);
  const editorStateRef = useRef<EditorState | null>(null);
  const savingInFlightRef = useRef<boolean>(false);
  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const loopSelectionRef = useRef<boolean>(true);
  const mediaTimeSecRef = useRef<number>(0);
  const stepVerifyCancelRef = useRef<(() => void) | null>(null);
  const isExportActiveRef = useRef<boolean>(false);

  const isExportActive = exportMode === 'running';
  isExportActiveRef.current = isExportActive;
  editorStateRef.current = editorState;
  loopSelectionRef.current = loopSelection;

  // Load media metadata & initial/saved composition
  const loadMedia = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    setDecodeError(false);
    const res = await commands.getProjectMedia(project.id);
    if (res.status === 'error') {
      setLoadError(res.error);
      setLoading(false);
      return;
    }
    const info = res.data;
    setMedia(info);
    try {
      const parsedJson = JSON.parse(info.composition_json) as unknown;
      const parsedComp = CompositionSchema.safeParse(parsedJson);
      if (!parsedComp.success) {
        setLoadError({
          code: 'E_TEMPLATE_INVALID',
          message_key: 'err.E_TEMPLATE_INVALID.body',
          message: 'Saved composition failed validation',
          detail: parsedComp.error.issues.map((issue) => issue.message).join('; '),
          disk_bounds: null,
        });
        setLoading(false);
        return;
      }
      let loadedTranscript = null;
      if (typeof commands.getProjectTranscript === 'function') {
        try {
          const trRes = await commands.getProjectTranscript(project.id);
          if (trRes.status === 'ok' && trRes.data) {
            const parsedTr = SourceTranscriptSchema.safeParse(trRes.data);
            if (parsedTr.success) loadedTranscript = parsedTr.data;
          }
        } catch {
          loadedTranscript = null;
        }
      }
      const initial = createEditorState(
        parsedComp.data,
        {
          fps: { num: info.fps_num, den: info.fps_den },
          sourceWidth: info.width,
          sourceHeight: info.height,
          sourceDurationMs: info.duration_ms,
          minClipMs: DEFAULT_MIN_CLIP_MS,
          maxClipMs: Math.max(1000, info.max_clip_seconds * 1000),
        },
        loadedTranscript
      );
      setEditorState(initial);
      const trim = getTrimBounds(initial.composition);
      mediaTimeSecRef.current = trim.inMs / 1000;
      setPlayheadMs(trim.inMs);
      setSaveStatus('saved');
      setSaveError(null);
    } catch (err: unknown) {
      setLoadError({
        code: 'E_TEMPLATE_INVALID',
        message_key: 'err.E_TEMPLATE_INVALID.body',
        message: 'Failed to parse composition JSON',
        detail: err instanceof Error ? err.message : String(err),
        disk_bounds: null,
      });
    } finally {
      setLoading(false);
    }
  }, [project.id]);

  useEffect(() => {
    void loadMedia();
  }, [loadMedia]);

  // Listen for thumbnail progress events + start filmstrip job when playable
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    if (typeof events?.thumbnailProgressEvent?.listen === 'function') {
      events.thumbnailProgressEvent
        .listen((ev) => {
          if (disposed || ev.payload.project_id !== project.id) return;
          setFilmstripProgress(ev.payload);
        })
        .then((fn) => {
          if (disposed) fn();
          else unlisten = fn;
        })
        .catch(() => undefined);
    }
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, [project.id]);

  // Listen for export & captions job events
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    if (typeof events?.jobEventPayload?.listen === 'function') {
      events.jobEventPayload
        .listen((ev) => {
          if (disposed || ev.payload.projectId !== project.id) return;
          if (ev.payload.kind === 'captions') {
            setCaptionLiveEvent(ev.payload);
            const cState = ev.payload.state;
            setCaptionJob((prev) =>
              prev && prev.id === ev.payload.jobId
                ? {
                    ...prev,
                    status: cState,
                    stage: ev.payload.stage.id,
                    error_code: ev.payload.error?.code ?? prev.error_code,
                  }
                : prev
            );
            if (cState === 'succeeded') {
              void Promise.all([
                commands.getProjectMedia(project.id),
                typeof commands.getProjectTranscript === 'function'
                  ? commands.getProjectTranscript(project.id)
                  : Promise.resolve({ status: 'ok' as const, data: null }),
              ])
                .then(([mediaRes, trRes]) => {
                  if (disposed || mediaRes.status !== 'ok') return;
                  const parsedComp = CompositionSchema.safeParse(
                    JSON.parse(mediaRes.data.composition_json) as unknown
                  );
                  if (!parsedComp.success) return;
                  const parsedTr =
                    trRes.status === 'ok' && trRes.data
                      ? SourceTranscriptSchema.safeParse(trRes.data)
                      : null;
                  setEditorState((prev) =>
                    prev
                      ? syncTranscriptAndCaptionsFromBackend(
                          prev,
                          parsedComp.data,
                          parsedTr && parsedTr.success ? parsedTr.data : prev.transcript
                        )
                      : prev
                  );
                })
                .catch(() => undefined);
            }
            return;
          }
          if (ev.payload.kind !== 'export') return;
          setExportLiveEvent(ev.payload);
          const state = ev.payload.state;
          if (state === 'running' || state === 'queued') {
            setExportMode('running');
          } else if (state === 'succeeded') {
            setExportMode('succeeded');
            // Refresh history after success
            void Promise.resolve(commands.listExportJobs?.(project.id))
              .then((res) => {
                if (!disposed && res && res.status === 'ok') setExportHistory(res.data);
              })
              .catch(() => undefined);
          } else if (state === 'failed') {
            setExportMode('failed');
            void Promise.resolve(commands.listExportJobs?.(project.id))
              .then((res) => {
                if (!disposed && res && res.status === 'ok') setExportHistory(res.data);
              })
              .catch(() => undefined);
          } else if (state === 'cancelled') {
            setExportMode('cancelled');
          } else if (state === 'interrupted') {
            setExportMode('interrupted');
          }
        })
        .then((fn) => {
          if (disposed) fn();
          else unlisten = fn;
        })
        .catch(() => undefined);
    }
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, [project.id]);

  // Load export history, default output dir, and encoder summary on mount
  useEffect(() => {
    let disposed = false;
    void Promise.resolve(commands.listExportJobs?.(project.id))
      .then((res) => {
        if (disposed || !res || res.status !== 'ok') return;
        setExportHistory(res.data);
        const latest = res.data[0];
        if (
          latest &&
          (latest.status === 'running' ||
            latest.status === 'queued' ||
            latest.status === 'interrupted')
        ) {
          setExportJob(latest);
          setExportMode(latest.status === 'interrupted' ? 'interrupted' : 'running');
        }
      })
      .catch(() => undefined);
    void Promise.resolve(commands.getExportOutputDir?.())
      .then((res) => {
        if (!disposed && res && res.status === 'ok') setExportOutputDir(res.data);
      })
      .catch(() => undefined);
    void Promise.resolve(commands.getSettingsOverview?.())
      .then((res) => {
        if (!disposed && res && res.status === 'ok') {
          const enc = res.data.encoder_status;
          if (enc.cached_encoder && enc.fingerprint_matches) {
            setExportEncoderLabel(enc.cached_encoder);
          } else if (enc.chain_order.length > 0) {
            setExportEncoderLabel(
              t('editor.export.confirmEncoderAuto', { chain: enc.chain_order.join(' → ') }, locale)
            );
          }
        }
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
    };
  }, [locale, project.id]);

  const startFilmstrip = useCallback(async () => {
    setFilmstripStatus('generating');
    setFilmstripProgress(null);
    const res = await commands.generateProjectThumbnails(project.id);
    if (res.status === 'ok') {
      const urls = res.data.frame_rel_paths
        .map((rel) => buildWorkspaceAssetUrl(workspaceRoot, rel))
        .filter((u): u is string => u !== null);
      setFilmstripFrames(urls);
      setFilmstripStatus('ready');
    } else if (res.error.code === 'E_JOB_CANCELLED') {
      setFilmstripStatus('cancelled');
    } else {
      setFilmstripStatus('error');
    }
  }, [project.id, workspaceRoot]);

  useEffect(() => {
    if (!media || media.media_missing || media.proxy_missing || !media.playable_rel_path) {
      return undefined;
    }
    void startFilmstrip();
    return () => {
      void Promise.resolve(commands.cancelProjectThumbnails(project.id)).catch(() => undefined);
    };
  }, [media, project.id, startFilmstrip]);

  // Autosave logic (debounced ~1s + blur + unmount flush)
  const flushSave = useCallback(async (): Promise<boolean> => {
    const current = editorStateRef.current;
    if (!current || !current.dirty || savingInFlightRef.current) {
      return current ? !current.dirty : true;
    }
    savingInFlightRef.current = true;
    setSaveStatus('saving');
    setSaveError(null);
    const payload = JSON.stringify(current.composition);
    try {
      const res = await commands.saveComposition(project.id, payload);
      if (res.status === 'ok') {
        let parsedPersisted: Composition | undefined;
        try {
          const parsed = CompositionSchema.safeParse(JSON.parse(res.data.composition_json));
          if (parsed.success) parsedPersisted = parsed.data;
        } catch {
          parsedPersisted = undefined;
        }
        setEditorState((prev) => {
          if (!prev) return prev;
          // Keep dirty=true if another edit happened while awaiting IPC
          if (JSON.stringify(prev.composition) !== payload) {
            return prev;
          }
          return markEditorSaved(prev, parsedPersisted);
        });
        setSaveStatus('saved');
        onProjectUpdated(res.data.project);
        return true;
      }
      setSaveStatus('error');
      setSaveError(res.error);
      return false;
    } catch (err: unknown) {
      setSaveStatus('error');
      setSaveError({
        code: 'E_UNKNOWN',
        message_key: 'err.E_UNKNOWN.body',
        message: err instanceof Error ? err.message : String(err),
        detail: err instanceof Error ? err.message : String(err),
        disk_bounds: null,
      });
      return false;
    } finally {
      savingInFlightRef.current = false;
    }
  }, [onProjectUpdated, project.id]);

  useEffect(() => {
    if (!editorState?.dirty) return undefined;
    setSaveStatus((prev) => (prev === 'saving' ? prev : 'dirty'));
    if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
    saveTimerRef.current = setTimeout(() => {
      void flushSave();
    }, 1000);
    return () => {
      if (saveTimerRef.current) {
        clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
    };
  }, [editorState?.composition, editorState?.dirty, flushSave]);

  useEffect(() => {
    const onBlur = () => {
      if (editorStateRef.current?.dirty) {
        void flushSave();
      }
    };
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('blur', onBlur);
      if (editorStateRef.current?.dirty) {
        void Promise.resolve(
          commands.saveComposition(project.id, JSON.stringify(editorStateRef.current.composition))
        ).catch(() => undefined);
      }
    };
  }, [flushSave, project.id]);

  const dispatchCommand = useCallback((action: EditorAction) => {
    if (isExportActiveRef.current) return;
    setEditorState((prev) => (prev ? executeEditorCommand(prev, action) : prev));
  }, []);

  const handleUndo = useCallback(() => {
    if (isExportActiveRef.current) return;
    setEditorState((prev) => (prev ? undoEditorCommand(prev) : prev));
  }, []);

  const handleRedo = useCallback(() => {
    if (isExportActiveRef.current) return;
    setEditorState((prev) => (prev ? redoEditorCommand(prev) : prev));
  }, []);

  const currentTrim = useMemo(
    () => (editorState ? getTrimBounds(editorState.composition) : { inMs: 0, outMs: 1000 }),
    [editorState]
  );

  const currentCrop: Rect = useMemo(() => {
    if (!editorState || !media) {
      return { x: 0.34, y: 0, w: 0.32, h: 1 };
    }
    return getFillCrop(editorState.composition, media.width, media.height);
  }, [editorState, media]);

  const cropZoom = useMemo(() => {
    if (!media) return 1;
    return getZoomFromCropRect(currentCrop, media.width, media.height);
  }, [currentCrop, media]);

  // Throttled ~5 fps overview canvas redraw
  const drawOverviewFrame = useCallback(
    (force = false) => {
      const canvas = overviewCanvasRef.current;
      const video = videoRef.current;
      if (!canvas || !video) return;
      const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
      if (!force && now - lastOverviewDrawRef.current < 200) {
        return;
      }
      lastOverviewDrawRef.current = now;
      try {
        const ctx = canvas.getContext('2d');
        if (!ctx) return;
        const cw = canvas.width;
        const ch = canvas.height;
        ctx.clearRect(0, 0, cw, ch);
        if (video.readyState >= 2) {
          ctx.drawImage(video, 0, 0, cw, ch);
        } else {
          ctx.fillStyle = '#0f172a';
          ctx.fillRect(0, 0, cw, ch);
        }
        // Subtle vignette outside crop box
        ctx.fillStyle = 'rgba(2, 6, 23, 0.55)';
        ctx.fillRect(0, 0, cw, ch);
        const rx = currentCrop.x * cw;
        const ry = currentCrop.y * ch;
        const rw = currentCrop.w * cw;
        const rh = currentCrop.h * ch;
        if (video.readyState >= 2) {
          ctx.save();
          ctx.beginPath();
          ctx.rect(rx, ry, rw, rh);
          ctx.clip();
          ctx.drawImage(video, 0, 0, cw, ch);
          ctx.restore();
        }
        ctx.strokeStyle = '#34d399';
        ctx.lineWidth = 2;
        ctx.strokeRect(rx, ry, rw, rh);
      } catch {
        // Ignore JSDOM / headless canvas errors cleanly
      }
    },
    [currentCrop]
  );

  useEffect(() => {
    drawOverviewFrame(true);
  }, [drawOverviewFrame]);

  // Cancel any pending rVFC seek-and-verify operation
  const cancelPendingStepVerify = useCallback(() => {
    if (stepVerifyCancelRef.current) {
      stepVerifyCancelRef.current();
      stepVerifyCancelRef.current = null;
    }
  }, []);

  // Seek helper (used for timeline clicks, Home/End, +/-1s jumps)
  const seekToMs = useCallback(
    (rawMs: number) => {
      if (!editorState) return;
      cancelPendingStepVerify();
      const snapped = snapMsToFrame(
        rawMs,
        editorState.bounds.fps,
        editorState.bounds.sourceDurationMs
      );
      const sec = snapped / 1000;
      mediaTimeSecRef.current = sec;
      setPlayheadMs(snapped);
      const vid = videoRef.current as VideoWithFrameCallback | null;
      if (vid) {
        if (typeof vid.requestVideoFrameCallback === 'function') {
          let cancelled = false;
          const handle = vid.requestVideoFrameCallback((_now, metadata) => {
            if (cancelled) return;
            stepVerifyCancelRef.current = null;
            if (typeof metadata?.mediaTime === 'number' && Number.isFinite(metadata.mediaTime)) {
              mediaTimeSecRef.current = metadata.mediaTime;
              setPlayheadMs(
                Math.min(editorState.bounds.sourceDurationMs, Math.round(metadata.mediaTime * 1000))
              );
              drawOverviewFrame(true);
            }
          });
          stepVerifyCancelRef.current = () => {
            cancelled = true;
            vid.cancelVideoFrameCallback?.(handle);
          };
        }
        vid.currentTime = sec;
      }
      drawOverviewFrame(true);
    },
    [cancelPendingStepVerify, drawOverviewFrame, editorState]
  );

  // Frame-accurate step with WebView2 rVFC metadata.mediaTime seek-and-verify
  const stepFrames = useCallback(
    (deltaFrames: number) => {
      const st = editorStateRef.current;
      if (!st || deltaFrames === 0) return;
      cancelPendingStepVerify();

      const prevSec = mediaTimeSecRef.current;
      const { targetIndex, targetSec, targetMs } = stepByFramesTarget(
        prevSec,
        deltaFrames,
        st.bounds.fps,
        st.bounds.sourceDurationMs
      );
      const frameDurSec = frameDurationMs(st.bounds.fps) / 1000;
      const durSec = st.bounds.sourceDurationMs / 1000;

      // Optimistic readout update (later refined by rVFC metadata.mediaTime if available)
      mediaTimeSecRef.current = targetMs / 1000;
      setPlayheadMs(targetMs);

      const vid = videoRef.current as VideoWithFrameCallback | null;
      if (!vid) {
        drawOverviewFrame(true);
        return;
      }

      if (typeof vid.requestVideoFrameCallback !== 'function') {
        vid.currentTime = targetSec;
        drawOverviewFrame(true);
        return;
      }

      let cancelled = false;
      let currentHandle: number | null = null;
      let currentTargetSec = targetSec;
      let attempts = 0;

      const armVerify = () => {
        if (cancelled) return;
        attempts += 1;
        currentHandle = vid.requestVideoFrameCallback((_now, metadata) => {
          if (cancelled) return;
          const mt =
            typeof metadata?.mediaTime === 'number' && Number.isFinite(metadata.mediaTime)
              ? metadata.mediaTime
              : vid.currentTime;

          const stuckForward =
            deltaFrames > 0 &&
            currentTargetSec < durSec - frameDurSec * 0.1 &&
            mt <= prevSec + frameDurSec * 0.25;
          const stuckBackward =
            deltaFrames < 0 && targetIndex > 0 && mt >= prevSec - frameDurSec * 0.25;

          if ((stuckForward || stuckBackward) && attempts < 3) {
            currentTargetSec = Math.max(
              0,
              Math.min(durSec, currentTargetSec + (deltaFrames > 0 ? 0.5 : -0.5) * frameDurSec)
            );
            armVerify();
            vid.currentTime = currentTargetSec;
            return;
          }

          stepVerifyCancelRef.current = null;
          mediaTimeSecRef.current = mt;
          setPlayheadMs(Math.min(st.bounds.sourceDurationMs, Math.round(mt * 1000)));
          drawOverviewFrame(true);
        });
      };

      stepVerifyCancelRef.current = () => {
        cancelled = true;
        if (currentHandle !== null) {
          vid.cancelVideoFrameCallback?.(currentHandle);
        }
      };

      armVerify();
      vid.currentTime = currentTargetSec;
    },
    [cancelPendingStepVerify, drawOverviewFrame]
  );

  const togglePlayPause = useCallback(async () => {
    const vid = videoRef.current;
    if (!vid) return;
    if (!vid.paused) {
      vid.pause();
      setIsPlaying(false);
      return;
    }
    if (
      loopSelectionRef.current &&
      (playheadMs < currentTrim.inMs || playheadMs >= currentTrim.outMs)
    ) {
      vid.currentTime = currentTrim.inMs / 1000;
      setPlayheadMs(currentTrim.inMs);
    }
    try {
      await vid.play();
      setIsPlaying(true);
    } catch {
      setIsPlaying(false);
    }
  }, [currentTrim.inMs, currentTrim.outMs, playheadMs]);

  // Frame-accurate time synchronization (requestVideoFrameCallback + rAF fallback)
  useEffect(() => {
    const vid = videoRef.current as VideoWithFrameCallback | null;
    if (!vid || !media) return undefined;

    let stopped = false;
    let vfcHandle: number | null = null;
    let rafHandle: number | null = null;

    const handleFrameTime = (seconds: number) => {
      mediaTimeSecRef.current = seconds;
      const rawMs = Math.round(seconds * 1000);
      if (loopSelectionRef.current && !vid.paused && rawMs >= currentTrim.outMs) {
        const loopSec = currentTrim.inMs / 1000;
        mediaTimeSecRef.current = loopSec;
        vid.currentTime = loopSec;
        setPlayheadMs(currentTrim.inMs);
      } else {
        setPlayheadMs(rawMs);
      }
      drawOverviewFrame(false);
    };

    const scheduleVfc = () => {
      if (stopped || typeof vid.requestVideoFrameCallback !== 'function') return;
      vfcHandle = vid.requestVideoFrameCallback((_now, metadata) => {
        if (stopped) return;
        const sec =
          typeof metadata?.mediaTime === 'number' && Number.isFinite(metadata.mediaTime)
            ? metadata.mediaTime
            : vid.currentTime;
        handleFrameTime(sec);
        if (!vid.paused) {
          scheduleVfc();
        }
      });
    };

    const onPlay = () => {
      cancelPendingStepVerify();
      setIsPlaying(true);
      if (typeof vid.requestVideoFrameCallback === 'function') {
        scheduleVfc();
      } else {
        const tick = () => {
          if (stopped || vid.paused) return;
          handleFrameTime(vid.currentTime);
          rafHandle = window.requestAnimationFrame(tick);
        };
        rafHandle = window.requestAnimationFrame(tick);
      }
    };

    const onPause = () => {
      setIsPlaying(false);
      drawOverviewFrame(true);
    };

    const onTimeUpdate = () => {
      if (vid.paused && typeof vid.requestVideoFrameCallback === 'function') {
        return;
      }
      handleFrameTime(vid.currentTime);
    };

    const onSeeked = () => {
      if (typeof vid.requestVideoFrameCallback !== 'function') {
        mediaTimeSecRef.current = vid.currentTime;
        setPlayheadMs(Math.round(vid.currentTime * 1000));
      }
      drawOverviewFrame(true);
    };

    const onLoadedData = () => {
      if (vid.currentTime === 0 && currentTrim.inMs > 0) {
        mediaTimeSecRef.current = currentTrim.inMs / 1000;
        vid.currentTime = currentTrim.inMs / 1000;
      }
      drawOverviewFrame(true);
    };

    vid.addEventListener('play', onPlay);
    vid.addEventListener('pause', onPause);
    vid.addEventListener('timeupdate', onTimeUpdate);
    vid.addEventListener('seeked', onSeeked);
    vid.addEventListener('loadeddata', onLoadedData);
    return () => {
      stopped = true;
      cancelPendingStepVerify();
      vid.removeEventListener('play', onPlay);
      vid.removeEventListener('pause', onPause);
      vid.removeEventListener('timeupdate', onTimeUpdate);
      vid.removeEventListener('seeked', onSeeked);
      vid.removeEventListener('loadeddata', onLoadedData);
      if (vfcHandle !== null && typeof vid.cancelVideoFrameCallback === 'function') {
        vid.cancelVideoFrameCallback(vfcHandle);
      }
      if (rafHandle !== null) {
        window.cancelAnimationFrame(rafHandle);
      }
    };
  }, [currentTrim.inMs, currentTrim.outMs, drawOverviewFrame, media]);

  // Sync mute and playback rate to `<video>`
  useEffect(() => {
    const vid = videoRef.current;
    if (!vid) return;
    vid.muted = muted;
    vid.playbackRate = playbackRate;
  }, [muted, playbackRate, media]);

  // Keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      const target = ev.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable)
      ) {
        return;
      }
      const mod = ev.ctrlKey || ev.metaKey;
      const lower = ev.key.toLowerCase();

      if (mod && lower === 'z') {
        ev.preventDefault();
        if (ev.shiftKey) handleRedo();
        else handleUndo();
        return;
      }
      if (mod && lower === 'y') {
        ev.preventDefault();
        handleRedo();
        return;
      }

      if (!editorStateRef.current) return;

      if (ev.code === 'Space') {
        ev.preventDefault();
        void togglePlayPause();
      } else if (ev.key === 'ArrowLeft') {
        ev.preventDefault();
        if (ev.shiftKey) {
          const st = editorStateRef.current;
          seekToMs(snapMsToFrame(playheadMs - 1000, st.bounds.fps, st.bounds.sourceDurationMs));
        } else {
          stepFrames(-1);
        }
      } else if (ev.key === 'ArrowRight') {
        ev.preventDefault();
        if (ev.shiftKey) {
          const st = editorStateRef.current;
          seekToMs(snapMsToFrame(playheadMs + 1000, st.bounds.fps, st.bounds.sourceDurationMs));
        } else {
          stepFrames(1);
        }
      } else if (lower === 'i' && !mod) {
        ev.preventDefault();
        dispatchCommand({
          type: 'setTrim',
          inMs: playheadMs,
          outMs: Math.max(playheadMs + 1, getTrimBounds(editorStateRef.current.composition).outMs),
        });
      } else if (lower === 'o' && !mod) {
        ev.preventDefault();
        dispatchCommand({
          type: 'setTrim',
          inMs: Math.min(getTrimBounds(editorStateRef.current.composition).inMs, playheadMs - 1),
          outMs: playheadMs,
        });
      } else if (ev.key === 'Home') {
        ev.preventDefault();
        seekToMs(getTrimBounds(editorStateRef.current.composition).inMs);
      } else if (ev.key === 'End') {
        ev.preventDefault();
        seekToMs(getTrimBounds(editorStateRef.current.composition).outMs);
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [dispatchCommand, handleRedo, handleUndo, playheadMs, seekToMs, stepFrames, togglePlayPause]);

  // Interactive crop drag on 9:16 preview or overview box
  const cropCss = useMemo(() => {
    if (!media) {
      return cropRectToCssTransform(currentCrop, 270, 480, 1920, 1080);
    }
    return cropRectToCssTransform(currentCrop, 270, 480, media.width, media.height);
  }, [currentCrop, media]);

  const handlePreviewMouseDown = (ev: ReactMouseEvent<HTMLDivElement>) => {
    if (ev.button !== 0 || !media || isExportActive) return;
    ev.preventDefault();
    let lastX = ev.clientX;
    let lastY = ev.clientY;
    const containerW = Math.max(1, previewContainerRef.current?.clientWidth || 270);
    const containerH = Math.max(1, previewContainerRef.current?.clientHeight || 480);
    const transformScaleX = containerW / Math.max(1e-4, currentCrop.w);
    const transformScaleY = containerH / Math.max(1e-4, currentCrop.h);

    const onMove = (moveEv: MouseEvent) => {
      const dxPx = moveEv.clientX - lastX;
      const dyPx = moveEv.clientY - lastY;
      lastX = moveEv.clientX;
      lastY = moveEv.clientY;
      dispatchCommand({
        type: 'pan',
        dx: -dxPx / transformScaleX,
        dy: -dyPx / transformScaleY,
        coalesceKey: 'preview-pan',
      });
    };

    const onUp = () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };

    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
  };

  const handleOverviewMouseDown = (ev: ReactMouseEvent<HTMLDivElement>) => {
    if (ev.button !== 0 || !media || isExportActive) return;
    ev.preventDefault();
    let lastX = ev.clientX;
    let lastY = ev.clientY;
    const boxW = Math.max(1, overviewContainerRef.current?.clientWidth || 320);
    const boxH = Math.max(1, overviewContainerRef.current?.clientHeight || 180);

    const onMove = (moveEv: MouseEvent) => {
      const dxPx = moveEv.clientX - lastX;
      const dyPx = moveEv.clientY - lastY;
      lastX = moveEv.clientX;
      lastY = moveEv.clientY;
      dispatchCommand({
        type: 'pan',
        dx: dxPx / boxW,
        dy: dyPx / boxH,
        coalesceKey: 'overview-pan',
      });
    };

    const onUp = () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };

    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
  };

  const handlePreviewWheel = (ev: ReactWheelEvent<HTMLDivElement>) => {
    if (isExportActive) return;
    ev.preventDefault();
    const step = ev.deltaY < 0 ? 0.1 : -0.1;
    const nextZoom = Math.min(MAX_CROP_ZOOM, Math.max(MIN_CROP_ZOOM, cropZoom + step));
    dispatchCommand({ type: 'zoom', factor: nextZoom, coalesceKey: 'preview-wheel-zoom' });
  };

  const handleVideoDecodeError = () => {
    setDecodeError(true);
    setIsPlaying(false);
    void Promise.resolve(
      commands.recordWebviewError('editor-video', 'WebView HTMLVideoElement decode error', null)
    ).catch(() => undefined);
  };

  const handleReproxy = async () => {
    setReproxyLoading(true);
    try {
      if (onStartGenerate) {
        await onStartGenerate(project.id);
      } else {
        await commands.startGenerateJob(project.id);
      }
      onChangeRange(project);
    } finally {
      setReproxyLoading(false);
    }
  };

  // --- Export handlers ---
  const handleShowExportConfirm = useCallback(() => {
    setExportBusyError(null);
    setExportLiveEvent(null);
    setExportMode('confirm');
    if (!exportOutputDir) {
      void Promise.resolve(commands.getExportOutputDir?.())
        .then((res) => {
          if (res && res.status === 'ok') setExportOutputDir(res.data);
        })
        .catch(() => undefined);
    }
  }, [exportOutputDir]);

  const handleStartExport = useCallback(async () => {
    setExportBusyError(null);
    // Flush save first
    if (editorStateRef.current?.dirty) {
      const ok = await flushSave();
      if (!ok) return;
    }
    const res = await commands.startExportJob(project.id, exportOutputDir || null);
    if (res.status === 'ok') {
      setExportJob(res.data);
      setExportMode('running');
    } else {
      setExportBusyError(res.error);
    }
  }, [exportOutputDir, flushSave, project.id]);

  const handleCancelExport = useCallback(
    async (jobId: string) => {
      const res = await commands.cancelJob(jobId);
      if (res.status === 'ok') {
        setExportMode('cancelled');
        void Promise.resolve(commands.listExportJobs?.(project.id))
          .then((histRes) => {
            if (histRes && histRes.status === 'ok') setExportHistory(histRes.data);
          })
          .catch(() => undefined);
      }
    },
    [project.id]
  );

  const handleRetryExport = useCallback(async (jobId: string) => {
    setExportBusyError(null);
    const res = await commands.retryExportJob(jobId);
    if (res.status === 'ok') {
      setExportJob(res.data);
      setExportLiveEvent(null);
      setExportMode('running');
    } else {
      setExportBusyError(res.error);
    }
  }, []);

  const handleOpenExportFolder = useCallback(async (folderPath: string) => {
    await commands.openExportFolder(folderPath);
  }, []);

  const handlePlayExportedFile = useCallback(async (filePath: string) => {
    await commands.playExportedFile(filePath);
  }, []);

  const handleExportAgain = useCallback(() => {
    setExportJob(null);
    setExportLiveEvent(null);
    setExportBusyError(null);
    setExportMode('confirm');
  }, []);

  const handleDismissExport = useCallback(() => {
    setExportMode(null);
    setExportJob(null);
    setExportLiveEvent(null);
    setExportBusyError(null);
  }, []);

  const exportDurationMs = Math.max(0, currentTrim.outMs - currentTrim.inMs);
  const exportEstimatedSizeBytes = useMemo(() => {
    const compExport = editorState?.composition.export;
    const preset = compExport?.preset === 'small_file' ? 'small_file' : 'standard';
    const audioKbps = compExport?.audioKbps ?? 160;
    return estimateExportOutputSizeBytes(exportDurationMs, preset, audioKbps);
  }, [editorState?.composition.export, exportDurationMs]);
  const exportEstimatedTimeSeconds = useMemo(
    () => Math.max(3, Math.round(exportDurationMs / 1000 + 3)),
    [exportDurationMs]
  );

  // Refresh pre-start caption ETA preview when trim duration or active tab changes
  useEffect(() => {
    if (typeof commands.estimateCaptionsEta !== 'function') return undefined;
    let disposed = false;
    const secs = Math.max(1, exportDurationMs / 1000);
    const timer = setTimeout(() => {
      void Promise.resolve(commands.estimateCaptionsEta(project.id, secs))
        .then((res) => {
          if (!disposed && res.status === 'ok') {
            setCaptionsEtaPreview(res.data);
          }
        })
        .catch(() => undefined);
    }, 150);
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [exportDurationMs, project.id]);

  const handleStartCaptions = useCallback(async () => {
    if (isExportActiveRef.current) return;
    setCaptionBusyError(null);
    if (editorStateRef.current?.dirty) {
      const ok = await flushSave();
      if (!ok) return;
    }
    const lang = editorStateRef.current?.composition.captions.language ?? 'id';
    const res = await commands.startCaptionsJob(project.id, lang);
    if (res.status === 'ok') {
      setCaptionLiveEvent(null);
      setCaptionJob(res.data);
    } else {
      setCaptionBusyError(res.error);
    }
  }, [flushSave, project.id]);

  const handleCancelCaptions = useCallback(async (jobId: string) => {
    const res = await commands.cancelJob(jobId);
    if (res.status === 'ok') {
      setCaptionJob((prev) =>
        prev && prev.id === jobId ? { ...prev, status: 'cancelled' } : prev
      );
    }
  }, []);

  const playheadOutputMs = Math.max(0, playheadMs - currentTrim.inMs);

  const handleRunAccuratePreview = useCallback(async () => {
    const current = editorStateRef.current;
    if (!current || isExportActiveRef.current) return;
    setAccuratePreviewLoading(true);
    setAccuratePreviewError(null);
    try {
      const res = await commands.previewCaptionsClip(
        project.id,
        JSON.stringify(current.composition),
        Math.round(playheadOutputMs)
      );
      if (res.status === 'ok') {
        setAccuratePreviewOutcome(res.data);
      } else {
        setAccuratePreviewError(res.error);
      }
    } catch (err: unknown) {
      setAccuratePreviewError({
        code: 'E_RENDER_FAILED',
        message_key: 'err.E_RENDER_FAILED.body',
        message: err instanceof Error ? err.message : String(err),
        detail: err instanceof Error ? err.message : String(err),
        disk_bounds: null,
      });
    } finally {
      setAccuratePreviewLoading(false);
    }
  }, [playheadOutputMs, project.id]);

  const accuratePreviewUrl = useMemo(
    () =>
      accuratePreviewOutcome
        ? buildWorkspaceAssetUrl(workspaceRoot, accuratePreviewOutcome.relPath)
        : null,
    [accuratePreviewOutcome, workspaceRoot]
  );

  const activeCaptionCues = useMemo(() => {
    const cap = editorState?.composition.captions;
    if (!cap || !cap.enabled || cap.words.length === 0) return [];
    return groupCaptionWordsIntoCues(cap.words, cap.style);
  }, [editorState?.composition.captions]);

  const activeCaptionCue = useMemo(
    () =>
      activeCaptionCues.find((c) => playheadOutputMs >= c.t0 && playheadOutputMs <= c.t1) ?? null,
    [activeCaptionCues, playheadOutputMs]
  );

  const handleNavigateRequest = async (dest: 'home' | 'range') => {
    if (editorState?.dirty || saveStatus === 'error') {
      const ok = await flushSave();
      if (!ok) {
        setPendingNav(dest);
        return;
      }
    }
    if (dest === 'home') onBackHome();
    else onChangeRange(project);
  };

  const playableAssetUrl = useMemo(() => {
    if (!media || !media.playable_rel_path) return null;
    return buildWorkspaceAssetUrl(workspaceRoot, media.playable_rel_path);
  }, [media, workspaceRoot]);

  const saveLabelKey =
    saveStatus === 'saving'
      ? 'editor.saveStatus.saving'
      : saveStatus === 'dirty'
        ? 'editor.saveStatus.dirty'
        : saveStatus === 'error'
          ? 'editor.saveStatus.error'
          : 'editor.saveStatus.saved';

  const saveBadgeTone =
    saveStatus === 'error'
      ? 'bg-rose-950/70 border-rose-700 text-rose-200'
      : saveStatus === 'saving' || saveStatus === 'dirty'
        ? 'bg-amber-950/70 border-amber-700 text-amber-200'
        : 'bg-emerald-950/70 border-emerald-700 text-emerald-200';

  return (
    <section data-testid="editor-view" className="space-y-4">
      {/* Header Toolbar */}
      <div className="bg-slate-900/90 border border-slate-700/80 rounded-xl px-4 py-3 flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            data-testid="btn-editor-back-home"
            onClick={() => void handleNavigateRequest('home')}
            className="text-xs px-3 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200"
          >
            ← {t('editor.backHome', undefined, locale)}
          </button>
          <button
            type="button"
            data-testid="btn-editor-change-range"
            disabled={isExportActive}
            onClick={() => void handleNavigateRequest('range')}
            className="text-xs px-3 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-300 disabled:opacity-40 disabled:cursor-not-allowed"
          >
            {t('editor.changeRange', undefined, locale)}
          </button>
          <div className="min-w-0 pl-1">
            <h2 className="text-sm font-semibold text-white truncate max-w-xs sm:max-w-md">
              {project.title}
            </h2>
            <p className="text-[11px] text-slate-400">
              {t('editor.title', undefined, locale)}
              {media && (
                <>
                  {' '}
                  ·{' '}
                  {media.using_proxy
                    ? t('editor.proxyBadge', undefined, locale)
                    : t('editor.originalBadge', undefined, locale)}
                </>
              )}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            data-testid="btn-undo"
            disabled={isExportActive || !editorState || editorState.undoStack.length === 0}
            onClick={handleUndo}
            className="text-xs px-2.5 py-1.5 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 disabled:opacity-40"
          >
            ↶ {t('editor.undo', undefined, locale)}
          </button>
          <button
            type="button"
            data-testid="btn-redo"
            disabled={isExportActive || !editorState || editorState.redoStack.length === 0}
            onClick={handleRedo}
            className="text-xs px-2.5 py-1.5 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 disabled:opacity-40"
          >
            ↷ {t('editor.redo', undefined, locale)}
          </button>

          <span
            data-testid="editor-save-status"
            className={`text-[11px] font-medium px-2.5 py-1 rounded-full border ${saveBadgeTone}`}
          >
            {t(saveLabelKey, undefined, locale)}
          </span>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="btn-export"
              disabled={isExportActive || !editorState}
              onClick={handleShowExportConfirm}
              className={
                isExportActive || !editorState
                  ? 'text-xs px-3 py-1.5 rounded-lg bg-slate-800 border border-slate-700 text-slate-400 cursor-not-allowed'
                  : 'text-xs px-3 py-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 border border-indigo-500 text-white font-semibold transition'
              }
            >
              {t('editor.exportButton', undefined, locale)}
            </button>
            {isExportActive && (
              <span className="text-[11px] text-amber-300">
                {t('editor.export.editingBlockedNotice', undefined, locale)}
              </span>
            )}
          </div>
        </div>
      </div>

      {/* Export Confirmation / Progress / Result / History Panel */}
      {(exportMode !== null || exportHistory.length > 0) && (
        <ExportPanel
          locale={locale}
          mode={exportMode}
          job={exportJob}
          liveEvent={exportLiveEvent}
          outputDir={exportOutputDir}
          estimatedSizeBytes={exportEstimatedSizeBytes}
          estimatedTimeSeconds={exportEstimatedTimeSeconds}
          encoderLabel={exportEncoderLabel}
          onStartExport={handleStartExport}
          onCancelExport={handleCancelExport}
          onRetryExport={handleRetryExport}
          onOpenFolder={handleOpenExportFolder}
          onPlayFile={handlePlayExportedFile}
          onExportAgain={handleExportAgain}
          onDismiss={handleDismissExport}
          onOpenDiagnostics={onOpenDiagnostics}
          busyError={exportBusyError}
          exportHistory={exportHistory}
        />
      )}

      {/* Unsaved navigation guard */}
      {pendingNav && (
        <div
          data-testid="editor-unsaved-guard"
          role="alertdialog"
          className="bg-amber-950/70 border border-amber-700 rounded-xl p-3 flex flex-wrap items-center justify-between gap-3 text-xs text-amber-100"
        >
          <div>
            <p className="font-semibold">{t('editor.unsavedGuard.title', undefined, locale)}</p>
            <p className="text-amber-200/90">{t('editor.unsavedGuard.body', undefined, locale)}</p>
          </div>
          <div className="flex gap-2">
            <button
              type="button"
              data-testid="btn-guard-stay"
              onClick={() => setPendingNav(null)}
              className="px-3 py-1.5 rounded bg-slate-800 hover:bg-slate-700 border border-slate-600 text-white"
            >
              {t('editor.unsavedGuard.stay', undefined, locale)}
            </button>
            <button
              type="button"
              data-testid="btn-guard-leave"
              onClick={() => {
                const dest = pendingNav;
                setPendingNav(null);
                if (dest === 'home') onBackHome();
                else onChangeRange(project);
              }}
              className="px-3 py-1.5 rounded bg-amber-600 hover:bg-amber-500 text-slate-950 font-semibold"
            >
              {t('editor.unsavedGuard.leaveAnyway', undefined, locale)}
            </button>
          </div>
        </div>
      )}

      {/* Save error banner */}
      {saveError && (
        <ErrorBanner
          testId="editor-save-error-banner"
          locale={locale}
          error={toErrorBannerModel(saveError, locale, [
            {
              label: t('job.actionRetry', undefined, locale),
              variant: 'primary',
              onClick: () => void flushSave(),
            },
          ])}
          onOpenDiagnostics={onOpenDiagnostics}
        />
      )}

      {loading && (
        <div
          data-testid="editor-loading"
          className="bg-slate-900/70 border border-slate-800 rounded-xl p-6 text-xs text-slate-300"
        >
          {t('editor.loadingMedia', undefined, locale)}
        </div>
      )}

      {loadError && !loading && (
        <ErrorBanner
          testId="editor-load-error-banner"
          locale={locale}
          error={toErrorBannerModel(loadError, locale, [
            {
              label: t('job.actionRetry', undefined, locale),
              variant: 'primary',
              onClick: () => void loadMedia(),
            },
          ])}
          onOpenDiagnostics={onOpenDiagnostics}
        />
      )}

      {/* Media Missing State */}
      {!loading && media?.media_missing && (
        <div
          data-testid="editor-media-missing-card"
          role="alert"
          className="bg-amber-950/50 border border-amber-700 rounded-xl p-5 space-y-3"
        >
          <h3 className="text-sm font-semibold text-amber-200">
            {t('editor.errors.mediaMissingTitle', undefined, locale)}
          </h3>
          <p className="text-xs text-amber-100/90">
            {t('editor.errors.mediaMissingBody', undefined, locale)}
          </p>
          <button
            type="button"
            data-testid="btn-redownload"
            onClick={() => onChangeRange(project)}
            className="px-4 py-2 rounded-lg bg-amber-600 hover:bg-amber-500 text-slate-950 text-xs font-semibold"
          >
            {t('editor.errors.redownloadAction', undefined, locale)}
          </button>
        </div>
      )}

      {/* Proxy Missing State */}
      {!loading && media && !media.media_missing && media.proxy_missing && (
        <div
          data-testid="editor-proxy-missing-card"
          role="alert"
          className="bg-amber-950/50 border border-amber-700 rounded-xl p-5 space-y-3"
        >
          <h3 className="text-sm font-semibold text-amber-200">
            {t('editor.errors.proxyMissingTitle', undefined, locale)}
          </h3>
          <p className="text-xs text-amber-100/90">
            {t('editor.errors.proxyMissingBody', undefined, locale)}
          </p>
          <button
            type="button"
            data-testid="btn-reproxy"
            disabled={reproxyLoading}
            onClick={() => void handleReproxy()}
            className="px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-xs font-semibold disabled:opacity-50"
          >
            {t('editor.errors.reproxyAction', undefined, locale)}
          </button>
        </div>
      )}

      {/* Main Editor Workspace */}
      {!loading && media && !media.media_missing && !media.proxy_missing && editorState && (
        <>
          {decodeError && (
            <ErrorBanner
              testId="editor-decode-error-banner"
              locale={locale}
              error={{
                code: 'E_VERIFY_FAILED',
                title: t('editor.errors.decodeErrorTitle', undefined, locale),
                message: t('editor.errors.decodeErrorBody', undefined, locale),
                actions: [
                  {
                    label: t('editor.errors.redownloadAction', undefined, locale),
                    variant: 'primary',
                    onClick: () => onChangeRange(project),
                  },
                ],
              }}
              onOpenDiagnostics={onOpenDiagnostics}
            />
          )}

          <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 items-start">
            {/* Left: 9:16 Interactive Portrait Preview */}
            <div className="lg:col-span-5 bg-slate-900/80 border border-slate-700/80 rounded-xl p-4 space-y-3 flex flex-col items-center">
              <div className="w-full flex items-center justify-between text-xs">
                <span className="font-semibold text-slate-200">
                  {t('editor.preview.title', undefined, locale)}
                </span>
                <span className="font-mono text-[11px] text-slate-400">{cropZoom.toFixed(2)}×</span>
              </div>

              <div
                ref={previewContainerRef}
                data-testid="editor-preview-viewport"
                onMouseDown={handlePreviewMouseDown}
                onWheel={handlePreviewWheel}
                style={{ containerType: 'size' }}
                className="relative w-64 max-w-full aspect-[9/16] bg-black rounded-lg border border-slate-700 overflow-hidden cursor-grab active:cursor-grabbing select-none"
              >
                <video
                  ref={videoRef}
                  data-testid="editor-video"
                  src={playableAssetUrl ?? undefined}
                  playsInline
                  preload="metadata"
                  onError={handleVideoDecodeError}
                  style={{
                    width: `${cropCss.widthPct}%`,
                    height: `${cropCss.heightPct}%`,
                    maxWidth: 'none',
                    maxHeight: 'none',
                    transform: cropCss.cssTransform,
                  }}
                  className="block object-fill pointer-events-none"
                />
                {editorState.composition.captions.enabled && activeCaptionCue && (
                  <div
                    data-testid="editor-caption-overlay"
                    className="pointer-events-none absolute inset-x-0 px-[7.5%] flex flex-col items-center text-center leading-tight"
                    style={(() => {
                      const st = editorState.composition.captions.style;
                      const safePct = clampSafeOffsetYPct(st.positionAnchor, st.offsetYPct);
                      const posStyle: Record<string, string | number> = {
                        fontFamily: `'${st.fontFamily}', sans-serif`,
                        fontSize: `${st.fontSizePct}cqh`,
                        fontWeight: st.weight,
                        color: st.color,
                      };
                      if (st.positionAnchor === 'top') {
                        posStyle.top = `${safePct}%`;
                      } else if (st.positionAnchor === 'center') {
                        posStyle.top = '50%';
                        posStyle.transform = 'translateY(-50%)';
                      } else {
                        posStyle.bottom = `${safePct}%`;
                      }
                      const isBox = !st.shadow && st.outlinePx >= 7;
                      if (!isBox) {
                        const px = Math.max(0.5, st.outlinePx * 0.28);
                        posStyle.textShadow = st.shadow
                          ? `0 0 ${px}px ${st.outlineColor}, 0 2px 3px rgba(0,0,0,0.85)`
                          : `0 0 ${px}px ${st.outlineColor}`;
                      }
                      return posStyle;
                    })()}
                  >
                    {(() => {
                      const st = editorState.composition.captions.style;
                      const isBox = !st.shadow && st.outlinePx >= 7;
                      const effAnim = effectiveCaptionAnimation(
                        st.animation,
                        editorState.composition.captions.words
                      );
                      return (
                        <div
                          className="space-y-0.5 rounded px-1.5 py-0.5"
                          style={isBox ? { backgroundColor: st.outlineColor } : undefined}
                        >
                          {activeCaptionCue.lines.map((line, lineIdx) => (
                            <div key={`ov-line-${lineIdx}`} className="whitespace-pre-wrap">
                              {line.words.map((w, wIdx) => {
                                const highlighted =
                                  effAnim === 'word_highlight' && playheadOutputMs >= w.t0;
                                return (
                                  <span
                                    key={w.id}
                                    style={{
                                      color: highlighted ? st.highlightColor : st.color,
                                    }}
                                  >
                                    {wIdx > 0 ? ' ' : ''}
                                    {w.text}
                                  </span>
                                );
                              })}
                            </div>
                          ))}
                        </div>
                      );
                    })()}
                  </div>
                )}
              </div>

              <p className="text-[11px] text-slate-400 text-center">
                {t('editor.preview.panHint', undefined, locale)}
              </p>

              {/* Crop zoom, align & source-quality indicator */}
              {(() => {
                const quality = evaluateCropSourceQuality(currentCrop, media.width, media.height);
                const tierKey =
                  quality.tier === 'baik'
                    ? 'editor.preview.qualityTierBaik'
                    : quality.tier === 'sedang'
                      ? 'editor.preview.qualityTierSedang'
                      : 'editor.preview.qualityTierBuram';
                const tierBadgeClass =
                  quality.tier === 'baik'
                    ? 'bg-emerald-950/70 border-emerald-700/80 text-emerald-200'
                    : quality.tier === 'sedang'
                      ? 'bg-amber-950/70 border-amber-700/80 text-amber-200'
                      : 'bg-rose-950/70 border-rose-700/80 text-rose-200';
                const formattedFactor =
                  locale === 'id'
                    ? quality.effectiveUpscaleFactor.toFixed(1).replace('.', ',')
                    : quality.effectiveUpscaleFactor.toFixed(1);
                return (
                  <div className="w-full space-y-1.5">
                    <div className="w-full flex flex-wrap items-center gap-2 text-xs">
                      <label className="flex items-center gap-2 flex-1 min-w-[160px] text-slate-300">
                        <span>{t('editor.preview.zoom', undefined, locale)}</span>
                        <input
                          type="range"
                          data-testid="crop-zoom-slider"
                          aria-label={t('editor.preview.zoom', undefined, locale)}
                          disabled={isExportActive}
                          min={MIN_CROP_ZOOM}
                          max={MAX_CROP_ZOOM}
                          step={0.05}
                          value={cropZoom}
                          onChange={(ev) =>
                            dispatchCommand({
                              type: 'zoom',
                              factor: Number(ev.target.value),
                              coalesceKey: 'slider-zoom',
                            })
                          }
                          className="flex-1 accent-emerald-400 disabled:opacity-40"
                        />
                      </label>
                      <button
                        type="button"
                        data-testid="btn-crop-center"
                        disabled={isExportActive}
                        onClick={() => dispatchCommand({ type: 'centerCrop' })}
                        className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200 disabled:opacity-40 disabled:cursor-not-allowed"
                      >
                        {t('editor.preview.center', undefined, locale)}
                      </button>
                      <button
                        type="button"
                        data-testid="btn-crop-reset"
                        disabled={isExportActive}
                        onClick={() => dispatchCommand({ type: 'resetCrop' })}
                        className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-600 text-slate-200 disabled:opacity-40 disabled:cursor-not-allowed"
                      >
                        {t('editor.preview.reset', undefined, locale)}
                      </button>
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
                      <span
                        data-testid="crop-quality-badge"
                        className={`px-2 py-0.5 rounded border font-medium ${tierBadgeClass}`}
                      >
                        {t(
                          'editor.preview.qualityLabel',
                          {
                            tier: t(tierKey, undefined, locale),
                            factor: formattedFactor,
                          },
                          locale
                        )}
                      </span>
                      <span className="text-slate-400">
                        {t('editor.preview.zoomSharpnessHint', undefined, locale)}
                      </span>
                    </div>
                  </div>
                );
              })()}
            </div>

            {/* Right: Inspector Tabs (Frame & Crop Overview | Captions) + Transport */}
            <div className="lg:col-span-7 space-y-4">
              <div
                role="tablist"
                aria-label={t('editor.tabs.frame', undefined, locale)}
                className="inline-flex rounded-lg bg-slate-900 border border-slate-700/80 p-1 gap-1 text-xs"
              >
                <button
                  type="button"
                  role="tab"
                  data-testid="tab-frame"
                  aria-selected={activeTab === 'frame'}
                  onClick={() => setActiveTab('frame')}
                  className={`px-3 py-1.5 rounded-md font-medium transition ${
                    activeTab === 'frame'
                      ? 'bg-indigo-600 text-white'
                      : 'text-slate-300 hover:text-white'
                  }`}
                >
                  {t('editor.tabs.frame', undefined, locale)}
                </button>
                <button
                  type="button"
                  role="tab"
                  data-testid="tab-captions"
                  aria-selected={activeTab === 'captions'}
                  onClick={() => setActiveTab('captions')}
                  className={`px-3 py-1.5 rounded-md font-medium transition flex items-center gap-1.5 ${
                    activeTab === 'captions'
                      ? 'bg-indigo-600 text-white'
                      : 'text-slate-300 hover:text-white'
                  }`}
                >
                  <span>{t('editor.tabs.captions', undefined, locale)}</span>
                  {editorState.composition.captions.status === 'stale' && (
                    <span className="h-2 w-2 rounded-full bg-amber-400" />
                  )}
                </button>
              </div>

              {activeTab === 'frame' ? (
                <div className="bg-slate-900/80 border border-slate-700/80 rounded-xl p-4 space-y-3">
                  <div className="flex items-center justify-between text-xs">
                    <span className="font-semibold text-slate-200">
                      {t('editor.preview.overviewTitle', undefined, locale)}
                    </span>
                    <span className="font-mono text-[11px] text-slate-400">
                      {media.width}×{media.height} · {media.fps.toFixed(2)} fps
                    </span>
                  </div>

                  <div
                    ref={overviewContainerRef}
                    data-testid="editor-overview-container"
                    className="relative w-full aspect-video bg-slate-950 rounded-lg border border-slate-700 overflow-hidden"
                  >
                    <canvas
                      ref={overviewCanvasRef}
                      data-testid="editor-overview-canvas"
                      width={480}
                      height={270}
                      className="w-full h-full block"
                    />
                    {/* Draggable crop rect overlay */}
                    <div
                      data-testid="editor-overview-crop-box"
                      onMouseDown={handleOverviewMouseDown}
                      style={{
                        left: `${currentCrop.x * 100}%`,
                        top: `${currentCrop.y * 100}%`,
                        width: `${currentCrop.w * 100}%`,
                        height: `${currentCrop.h * 100}%`,
                      }}
                      className="absolute border-2 border-emerald-400 bg-emerald-400/10 cursor-move"
                    />
                  </div>
                  <p className="text-[11px] text-slate-400">
                    {t('editor.preview.overviewHint', undefined, locale)}
                  </p>
                </div>
              ) : (
                <EditorCaptionPanel
                  locale={locale}
                  composition={editorState.composition}
                  playheadOutputMs={playheadOutputMs}
                  etaPreview={captionsEtaPreview}
                  captionJob={captionJob}
                  captionLiveEvent={captionLiveEvent}
                  captionBusyError={captionBusyError}
                  accuratePreviewLoading={accuratePreviewLoading}
                  accuratePreviewOutcome={accuratePreviewOutcome}
                  accuratePreviewUrl={accuratePreviewUrl}
                  accuratePreviewError={accuratePreviewError}
                  editingDisabled={isExportActive}
                  onDispatch={dispatchCommand}
                  onGenerateCaptions={handleStartCaptions}
                  onCancelCaptions={handleCancelCaptions}
                  onSeekToOutputMs={(outMs) => seekToMs(currentTrim.inMs + outMs)}
                  onRunAccuratePreview={handleRunAccuratePreview}
                  onCloseAccuratePreview={() => setAccuratePreviewOutcome(null)}
                  onOpenDiagnostics={onOpenDiagnostics}
                />
              )}

              {/* Transport Bar */}
              <div className="bg-slate-900/80 border border-slate-700/80 rounded-xl p-4 space-y-3">
                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <button
                    type="button"
                    data-testid="btn-play-pause"
                    onClick={() => void togglePlayPause()}
                    className="px-3.5 py-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white font-semibold"
                  >
                    {isPlaying
                      ? t('editor.transport.pause', undefined, locale)
                      : t('editor.transport.play', undefined, locale)}
                  </button>

                  <button
                    type="button"
                    data-testid="btn-loop-toggle"
                    aria-pressed={loopSelection}
                    onClick={() => setLoopSelection((v) => !v)}
                    className={`px-3 py-1.5 rounded-lg border font-medium ${
                      loopSelection
                        ? 'bg-emerald-950/70 border-emerald-600 text-emerald-200'
                        : 'bg-slate-800 border-slate-700 text-slate-300'
                    }`}
                  >
                    {t('editor.transport.loopSelection', undefined, locale)}
                  </button>

                  <button
                    type="button"
                    data-testid="btn-mute-toggle"
                    aria-pressed={muted}
                    onClick={() => setMuted((v) => !v)}
                    className="px-3 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200"
                  >
                    {muted
                      ? t('editor.transport.unmute', undefined, locale)
                      : t('editor.transport.mute', undefined, locale)}
                  </button>

                  <div className="flex items-center gap-1 ml-auto">
                    <span className="text-slate-400 mr-1">
                      {t('editor.transport.rate', undefined, locale)}:
                    </span>
                    {([0.5, 1, 2] as const).map((r) => (
                      <button
                        key={r}
                        type="button"
                        data-testid={`btn-rate-${r}`}
                        onClick={() => setPlaybackRate(r)}
                        className={`px-2 py-1 rounded border font-mono ${
                          playbackRate === r
                            ? 'bg-indigo-600 border-indigo-500 text-white'
                            : 'bg-slate-800 border-slate-700 text-slate-300'
                        }`}
                      >
                        {r}×
                      </button>
                    ))}
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <button
                    type="button"
                    data-testid="btn-jump-in"
                    onClick={() => seekToMs(currentTrim.inMs)}
                    className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200"
                  >
                    ⏮ {t('editor.transport.jumpIn', undefined, locale)}
                  </button>
                  <button
                    type="button"
                    data-testid="btn-playhead-prev-sec"
                    onClick={() =>
                      seekToMs(
                        snapMsToFrame(
                          playheadMs - 1000,
                          editorState.bounds.fps,
                          editorState.bounds.sourceDurationMs
                        )
                      )
                    }
                    className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-mono"
                  >
                    {t('editor.transport.prevSecond', undefined, locale)}
                  </button>
                  <button
                    type="button"
                    data-testid="btn-playhead-prev-frame"
                    onClick={() => stepFrames(-1)}
                    className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-mono"
                  >
                    {t('editor.transport.prevFrame', undefined, locale)}
                  </button>
                  <button
                    type="button"
                    data-testid="btn-playhead-next-frame"
                    onClick={() => stepFrames(1)}
                    className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-mono"
                  >
                    {t('editor.transport.nextFrame', undefined, locale)}
                  </button>
                  <button
                    type="button"
                    data-testid="btn-playhead-next-sec"
                    onClick={() =>
                      seekToMs(
                        snapMsToFrame(
                          playheadMs + 1000,
                          editorState.bounds.fps,
                          editorState.bounds.sourceDurationMs
                        )
                      )
                    }
                    className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200 font-mono"
                  >
                    {t('editor.transport.nextSecond', undefined, locale)}
                  </button>
                  <button
                    type="button"
                    data-testid="btn-jump-out"
                    onClick={() => seekToMs(currentTrim.outMs)}
                    className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 border border-slate-700 text-slate-200"
                  >
                    {t('editor.transport.jumpOut', undefined, locale)} ⏭
                  </button>
                </div>

                <p className="text-[11px] text-slate-400">
                  {t('editor.transport.shortcutsHint', undefined, locale)}
                </p>
              </div>
            </div>
          </div>

          {/* Bottom: Timeline, Handles, Filmstrip, Trim Controls */}
          <EditorTimeline
            locale={locale}
            sourceDurationMs={media.duration_ms}
            handleBeforeMs={media.handle_before_ms}
            handleAfterMs={media.handle_after_ms}
            inMs={currentTrim.inMs}
            outMs={currentTrim.outMs}
            playheadMs={playheadMs}
            maxClipSeconds={media.max_clip_seconds}
            filmstripFrames={filmstripFrames}
            filmstripStatus={filmstripStatus}
            filmstripProgress={filmstripProgress}
            onSeek={seekToMs}
            onDragTrim={(nextIn, nextOut, coalesceKey) =>
              dispatchCommand({
                type: 'setTrim',
                inMs: nextIn,
                outMs: nextOut,
                coalesceKey,
              })
            }
            onSetInAtPlayhead={() =>
              dispatchCommand({
                type: 'setTrim',
                inMs: playheadMs,
                outMs: Math.max(playheadMs + 1, currentTrim.outMs),
              })
            }
            onSetOutAtPlayhead={() =>
              dispatchCommand({
                type: 'setTrim',
                inMs: Math.min(currentTrim.inMs, playheadMs - 1),
                outMs: playheadMs,
              })
            }
            onNudgeFrame={(edge, deltaFrames) =>
              dispatchCommand({
                type: edge === 'in' ? 'nudgeIn' : 'nudgeOut',
                deltaFrames,
                coalesceKey: `btn-${edge}-frame`,
              })
            }
            onNudgeSecond={(edge, deltaSeconds) =>
              dispatchCommand({
                type: edge === 'in' ? 'nudgeIn' : 'nudgeOut',
                deltaMs: deltaSeconds * 1000,
                coalesceKey: `btn-${edge}-sec`,
              })
            }
            onCancelFilmstrip={() => {
              setFilmstripStatus('cancelled');
              void Promise.resolve(commands.cancelProjectThumbnails(project.id)).catch(
                () => undefined
              );
            }}
            onRetryFilmstrip={() => void startFilmstrip()}
            editingDisabled={isExportActive}
          />
        </>
      )}
    </section>
  );
}
