#!/usr/bin/env node
/* global process, console */
/**
 * tools/src/generate-sync-fixtures.mjs
 *
 * Deterministic media & transcript fixture generator for Milestone M1.8 A/V & caption sync tests.
 * Generated outputs live ONLY in a temporary directory (never committed to git).
 *
 * Documented pinned LGPL filter expressions (all verified in docs/benchmarks/ffmpeg-filters.txt):
 * - Fixture A ("avsync"):
 *     Video: testsrc2=s=1920x1080:r=60:d=<sec>
 *       + drawbox=x=0:y=0:w=iw:h=ih:color=white@1:t=fill:enable='lt(mod(n,60),2)*gte(mod(n,300),2)'
 *       + drawbox=x=0:y=0:w=iw:h=ih:color=yellow@1:t=fill:enable='lt(mod(n,300),2)'
 *     Audio: aevalsrc=exprs='0.8*lt(mod(t,1),0.05)*if(lt(mod(t,5),0.05),sin(2*PI*2000*t),sin(2*PI*1000*t))':s=48000:c=stereo:d=<sec>
 *     (2-frame white/yellow flash at exact integer seconds aligned to 50 ms 1 kHz / 2 kHz sine beep)
 * - Fixture A pre-roll ("avsync_preroll"):
 *     ffmpeg -ss 1.250 -i avsync.mp4 -t 12.000 -c copy (produces negative PTS KD_ pre-roll packets; file t=0 = 1.250 s)
 * - Fixture B ("words"):
 *     color=c=black:s=1920x1080:r=30:d=10 + anullsrc=r=48000:cl=stereo
 *     paired with deterministic SourceTranscript JSON (DTW words + interpolated fallback words)
 * - Fixture C ("novideo", "noaudio", "mono"):
 *     Audio-only MP4, video-only MP4, and video + mono 1 kHz audio for upmix/gain/silent-track checks
 * - Fixture D ("720p30", "portrait"):
 *     1280x720@30 landscape and 1080x1920@30 portrait H.264 + AAC sources
 */

import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as path from 'node:path';

export function detectWorkingH264Encoder(ffmpegExe) {
  const candidates = ['h264_nvenc', 'h264_qsv', 'h264_amf', 'h264_mf'];
  for (const enc of candidates) {
    try {
      execFileSync(
        ffmpegExe,
        [
          '-hide_banner',
          '-loglevel',
          'error',
          '-f',
          'lavfi',
          '-i',
          'color=c=black:s=320x240:r=30:d=0.1',
          '-frames:v',
          '2',
          '-c:v',
          enc,
          '-f',
          'null',
          '-',
        ],
        { stdio: 'pipe' }
      );
      return enc;
    } catch {
      // try next encoder in priority order
    }
  }
  throw new Error('No working H.264 encoder found in FFmpeg binary');
}

function encoderArgs(encoder, preset = 'fast') {
  if (encoder === 'h264_mf') {
    // CRITICAL (S4): never pass -profile:v to h264_mf
    return ['-c:v', 'h264_mf', '-b:v', '4500k', '-g', '30', '-pix_fmt', 'yuv420p'];
  }
  if (encoder === 'h264_amf') {
    return [
      '-c:v',
      'h264_amf',
      '-usage',
      'transcoding',
      '-quality',
      preset === 'fast' ? 'speed' : 'quality',
      '-b:v',
      '4500k',
      '-g',
      '30',
      '-pix_fmt',
      'yuv420p',
    ];
  }
  return [
    '-c:v',
    encoder,
    '-b:v',
    '4500k',
    '-profile:v',
    'high',
    '-g',
    '30',
    '-pix_fmt',
    'yuv420p',
  ];
}

export function buildFixtureBTranscript(projectId = 'fixture-words', sourceId = 'src-1') {
  return {
    schemaVersion: 1,
    projectId,
    sourceId,
    model: 'small-q5_1',
    language: 'id',
    dtwPreset: 'small',
    cacheKey: 'synthetic-fixture-b-v1',
    coverage: [[0, 10000]],
    words: [
      { id: 'w-dtw-1', t0: 1000, t1: 1500, text: 'Halo', timingSource: 'dtw' },
      { id: 'w-dtw-2', t0: 1500, t1: 2100, text: 'teman', timingSource: 'dtw' },
      { id: 'w-dtw-3', t0: 2100, t1: 2800, text: 'semua', timingSource: 'dtw' },
      { id: 'w-int-1', t0: 5000, t1: 5600, text: 'Fallback', timingSource: 'interpolated' },
      { id: 'w-int-2', t0: 5600, t1: 6200, text: 'frasa', timingSource: 'interpolated' },
    ],
    diagnostics: {
      totalTextTokens: 5,
      dtwValidTokens: 3,
      dtwRatio: 0.6,
      dtwSelfCheckPassed: false,
      blocklistRemoved: 0,
      loopsCollapsed: 0,
      measuredRtf: 0.5,
      downgradeSuggested: false,
    },
    createdAt: 1700000000000,
  };
}

export function generateAllSyncFixtures({
  ffmpegExe,
  outDir,
  avsyncDurationSec = 60,
  encoder = null,
}) {
  fs.mkdirSync(outDir, { recursive: true });
  const chosenEncoder = encoder || detectWorkingH264Encoder(ffmpegExe);
  const encFlags = encoderArgs(chosenEncoder, 'fast');

  const runFfmpeg = (args) => {
    execFileSync(ffmpegExe, ['-y', '-hide_banner', '-loglevel', 'error', ...args], {
      stdio: 'pipe',
    });
  };

  // Fixture A: 1080p60 testsrc2 + 2-frame white/yellow flash + 50 ms 1 kHz / 2 kHz beep at exact integer seconds
  const avsyncPath = path.join(outDir, 'fixture_a_avsync.mp4');
  const avsyncVf =
    "drawbox=x=0:y=0:w=iw:h=ih:color=white@1:t=fill:enable='lt(mod(n,60),2)*gte(mod(n,300),2)'," +
    "drawbox=x=0:y=0:w=iw:h=ih:color=yellow@1:t=fill:enable='lt(mod(n,300),2)'";
  const avsyncAf = `aevalsrc=exprs='0.8*lt(mod(t,1),0.05)*if(lt(mod(t,5),0.05),sin(2*PI*2000*t),sin(2*PI*1000*t))':s=48000:c=stereo:d=${avsyncDurationSec}`;
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    `testsrc2=s=1920x1080:r=60:d=${avsyncDurationSec}`,
    '-f',
    'lavfi',
    '-i',
    avsyncAf,
    '-vf',
    avsyncVf,
    ...encFlags,
    '-c:a',
    'aac',
    '-b:a',
    '160k',
    '-movflags',
    '+faststart',
    avsyncPath,
  ]);

  // Fixture A copy-mode pre-roll handle slice: cut between keyframes (1.250 s) -> emits negative PTS KD_ packets
  const prerollPath = path.join(outDir, 'fixture_a_preroll.mp4');
  runFfmpeg(['-ss', '1.250', '-i', avsyncPath, '-t', '10.000', '-c', 'copy', prerollPath]);

  // Fixture B: Black 1080p30 + silent stereo + synthetic transcript JSON
  const wordsVideoPath = path.join(outDir, 'fixture_b_words.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'color=c=black:s=1920x1080:r=30:d=10',
    '-f',
    'lavfi',
    '-i',
    'anullsrc=r=48000:cl=stereo:d=10',
    ...encFlags,
    '-c:a',
    'aac',
    '-b:a',
    '128k',
    '-shortest',
    '-movflags',
    '+faststart',
    wordsVideoPath,
  ]);
  const wordsTranscriptPath = path.join(outDir, 'fixture_b_transcript.json');
  fs.writeFileSync(wordsTranscriptPath, JSON.stringify(buildFixtureBTranscript(), null, 2));

  // Fixture C: audio-only, no-audio video, and mono source
  const noVideoPath = path.join(outDir, 'fixture_c_novideo.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'sine=frequency=1000:sample_rate=48000:duration=4',
    '-c:a',
    'aac',
    '-b:a',
    '128k',
    noVideoPath,
  ]);

  const noAudioPath = path.join(outDir, 'fixture_c_noaudio.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'testsrc2=s=1920x1080:r=30:d=4',
    ...encFlags,
    '-an',
    '-movflags',
    '+faststart',
    noAudioPath,
  ]);

  const monoPath = path.join(outDir, 'fixture_c_mono.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'testsrc2=s=1920x1080:r=30:d=4',
    '-f',
    'lavfi',
    '-i',
    'sine=frequency=440:sample_rate=48000:duration=4',
    ...encFlags,
    '-ac',
    '1',
    '-c:a',
    'aac',
    '-b:a',
    '96k',
    '-movflags',
    '+faststart',
    monoPath,
  ]);

  // Fixture D: 1280x720@30 and 1080x1920@30 portrait
  const hd720Path = path.join(outDir, 'fixture_d_720p30.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'testsrc2=s=1280x720:r=30:d=4',
    '-f',
    'lavfi',
    '-i',
    'anullsrc=r=48000:cl=stereo:d=4',
    ...encFlags,
    '-c:a',
    'aac',
    '-b:a',
    '128k',
    '-shortest',
    '-movflags',
    '+faststart',
    hd720Path,
  ]);

  const portraitPath = path.join(outDir, 'fixture_d_portrait1080x1920.mp4');
  runFfmpeg([
    '-f',
    'lavfi',
    '-i',
    'testsrc2=s=1080x1920:r=30:d=4',
    '-f',
    'lavfi',
    '-i',
    'anullsrc=r=48000:cl=stereo:d=4',
    ...encFlags,
    '-c:a',
    'aac',
    '-b:a',
    '128k',
    '-shortest',
    '-movflags',
    '+faststart',
    portraitPath,
  ]);

  return {
    encoder: chosenEncoder,
    avsyncPath,
    prerollPath,
    wordsVideoPath,
    wordsTranscriptPath,
    noVideoPath,
    noAudioPath,
    monoPath,
    hd720Path,
    portraitPath,
  };
}

if (process.argv[1] && path.resolve(process.argv[1]).endsWith('generate-sync-fixtures.mjs')) {
  const args = process.argv.slice(2);
  let ffmpegExe = 'ffmpeg.exe';
  let outDir = path.resolve(process.cwd(), 'tmp-sync-fixtures');
  let duration = 60;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--ffmpeg' && args[i + 1]) ffmpegExe = args[++i];
    else if (args[i] === '--out-dir' && args[i + 1]) outDir = path.resolve(args[++i]);
    else if (args[i] === '--duration' && args[i + 1]) duration = Number(args[++i]);
  }
  const result = generateAllSyncFixtures({ ffmpegExe, outDir, avsyncDurationSec: duration });
  console.log(JSON.stringify(result, null, 2));
}
