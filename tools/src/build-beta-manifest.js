#!/usr/bin/env node
/**
 * tools/src/build-beta-manifest.js
 *
 * Builds the Beta 0 `manifest.json` (channel: "beta", sequence N+1), mirrors the trimmed
 * BtbN LGPLv3 FFmpeg runtime package + LGPL compliance files, keeps upstream URLs for
 * yt-dlp / qjs / whisper-cli / Whisper & Silero models, prompts for the offline production
 * private key path (outside repo), signs exact manifest bytes -> `manifest.json.sig`,
 * and writes an upload set + instructions for `<owner>/clipper-helper-releases`.
 */

import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as readline from 'node:readline/promises';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

import { buildCleanZip, PINNED_COMPONENTS, readZipEntries } from './fetch-pinned-components.js';
import { assertPathOutsideRepo } from './keygen.js';
import { buildManifest, computeSha256, signManifestBytes } from './manifest-signer.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '../..');

export const FFMPEG_RELEASE_TAG = 'ffmpeg-n9.0.2-20261119';
export const FFMPEG_SOURCE_URL = 'https://ffmpeg.org/releases/ffmpeg-9.0.tar.xz';

const FFMPEG_RUNTIME_KEEP = new Set([
  'ffmpeg.exe',
  'ffprobe.exe',
  'avcodec-63.dll',
  'avdevice-63.dll',
  'avfilter-12.dll',
  'avformat-63.dll',
  'avutil-61.dll',
  'swresample-7.dll',
  'swscale-10.dll',
]);

async function ensureCachedArtifact(item, cacheDir) {
  fs.mkdirSync(cacheDir, { recursive: true });
  const cachePath = path.join(cacheDir, item.cacheName);
  const existingLocations = [
    cachePath,
    path.join(REPO_ROOT, 'tools', 'dev-fixtures', 'real', 'pinned-cache', item.cacheName),
    item.localSpikePath ? path.join(REPO_ROOT, item.localSpikePath) : null,
  ].filter(Boolean);

  for (const cand of existingLocations) {
    if (fs.existsSync(cand)) {
      const sha = computeSha256(cand);
      if (sha === item.sha256) {
        return cand;
      }
    }
  }

  console.log(`[build-beta-manifest] Downloading pinned upstream ${item.cacheName}...`);
  const resp = await fetch(item.url, {
    headers: { 'User-Agent': 'ClipperHelper-BetaManifest/1.0' },
  });
  if (!resp.ok || !resp.body) {
    throw new Error(`Failed to fetch ${item.url}: HTTP ${resp.status}`);
  }
  const tmpPath = `${cachePath}.tmp`;
  await pipeline(Readable.fromWeb(resp.body), fs.createWriteStream(tmpPath));
  const actualSha = computeSha256(tmpPath);
  if (actualSha !== item.sha256) {
    fs.unlinkSync(tmpPath);
    throw new Error(
      `SHA-256 mismatch for ${item.cacheName}: expected ${item.sha256}, got ${actualSha}`
    );
  }
  fs.renameSync(tmpPath, cachePath);
  return cachePath;
}

function resolveFileStatsMap(cacheDir) {
  return async (item) => {
    const filePath = await ensureCachedArtifact(item, cacheDir);
    return {
      filePath,
      size_bytes: fs.statSync(filePath).size,
      sha256: item.sha256,
    };
  };
}

/**
 * Packages the trimmed FFmpeg LGPL archive + LGPLv3 compliance bundle, writes
 * channel `beta` `manifest.json` + detached `.sig`, and returns upload instructions.
 */
export async function buildBetaManifestBundle({
  owner = 'mdwipasha',
  sequence,
  prevManifestPath,
  keyPath,
  kid = 'manifest-active',
  outDir,
  cacheDir = path.join(REPO_ROOT, 'tools', 'dev-fixtures', 'real', 'pinned-cache'),
  repoRoot = REPO_ROOT,
  componentOverrides,
}) {
  if (!owner || !String(owner).trim()) {
    throw new Error('Missing GitHub --owner for clipper-helper-releases URLs.');
  }
  if (!keyPath || !fs.existsSync(keyPath)) {
    throw new Error(`Production signing private key not found: ${keyPath}`);
  }
  assertPathOutsideRepo(path.dirname(path.resolve(keyPath)), repoRoot);

  let nextSequence = sequence;
  if (!nextSequence && prevManifestPath) {
    const prev = JSON.parse(fs.readFileSync(prevManifestPath, 'utf8'));
    if (!Number.isInteger(prev.sequence) || prev.sequence < 1) {
      throw new Error(`Invalid previous sequence in ${prevManifestPath}`);
    }
    nextSequence = prev.sequence + 1;
  }
  if (!Number.isInteger(nextSequence) || nextSequence < 1) {
    throw new Error(`Sequence must be a positive integer (got ${nextSequence}).`);
  }

  fs.mkdirSync(outDir, { recursive: true });
  const ffmpegReleaseDir = path.join(outDir, 'ffmpeg-release');
  const manifestReleaseDir = path.join(outDir, 'manifest-beta');
  fs.mkdirSync(ffmpegReleaseDir, { recursive: true });
  fs.mkdirSync(manifestReleaseDir, { recursive: true });

  let components;
  if (componentOverrides) {
    components = componentOverrides;
  } else {
    const statUpstream = resolveFileStatsMap(cacheDir);
    const ffmpegStat = await statUpstream(PINNED_COMPONENTS.ffmpegLgplZip);
    const ytDlpStat = await statUpstream(PINNED_COMPONENTS.ytDlp);
    const qjsStat = await statUpstream(PINNED_COMPONENTS.qjs);
    const whisperStat = await statUpstream(PINNED_COMPONENTS.whisperCliZip);
    const sileroStat = await statUpstream(PINNED_COMPONENTS.sileroVad);
    const baseStat = await statUpstream(PINNED_COMPONENTS.whisperModelBase);
    const smallStat = await statUpstream(PINNED_COMPONENTS.whisperModelSmallQ5_1);

    // 1. Repackage clean FFmpeg LGPL runtime zip for mirroring in clipper-helper-releases
    const ffmpegRawEntries = readZipEntries(fs.readFileSync(ffmpegStat.filePath));
    const ffmpegSelected = [];
    for (const entry of ffmpegRawEntries) {
      const idx = entry.name.lastIndexOf('/bin/');
      if (idx === -1) continue;
      const base = entry.name.slice(idx + 5);
      if (FFMPEG_RUNTIME_KEEP.has(base)) {
        ffmpegSelected.push({ name: base, data: entry.data });
      }
    }
    if (ffmpegSelected.length !== FFMPEG_RUNTIME_KEEP.size) {
      throw new Error(
        `Expected ${FFMPEG_RUNTIME_KEEP.size} FFmpeg LGPL runtime files, found ${ffmpegSelected.length}`
      );
    }
    const ffmpegZipBuf = buildCleanZip(ffmpegSelected);
    const ffmpegZipOut = path.join(ffmpegReleaseDir, 'ffmpeg.zip');
    fs.writeFileSync(ffmpegZipOut, ffmpegZipBuf);
    const ffmpegZipSha = crypto.createHash('sha256').update(ffmpegZipBuf).digest('hex');

    // Emit LGPL compliance companions for ffmpeg release tag
    const ffmpegDocPath = path.join(REPO_ROOT, 'docs', 'compliance', 'FFMPEG.md');
    const noticesPath = path.join(REPO_ROOT, 'THIRD_PARTY_NOTICES.md');
    if (fs.existsSync(ffmpegDocPath)) {
      fs.copyFileSync(ffmpegDocPath, path.join(ffmpegReleaseDir, 'BUILDCONF.txt'));
    }
    if (fs.existsSync(noticesPath)) {
      fs.copyFileSync(noticesPath, path.join(ffmpegReleaseDir, 'THIRD_PARTY_NOTICES.md'));
    }
    fs.writeFileSync(
      path.join(ffmpegReleaseDir, 'SOURCE_OFFER.txt'),
      [
        'ClipperHelper FFmpeg LGPLv3 Written Offer & Source Reference',
        `Binary Release Tag: ${FFMPEG_RELEASE_TAG}`,
        `Version: ${PINNED_COMPONENTS.ffmpegLgplZip.version}`,
        `Upstream Source Tarball: ${FFMPEG_SOURCE_URL}`,
        `Mirrored Releases Repo: https://github.com/${owner}/clipper-helper-releases/releases/tag/${FFMPEG_RELEASE_TAG}`,
        'Please upload ffmpeg-n9.0.2-58-g8c7ef49002-source.tar.xz alongside ffmpeg.zip.',
        '',
      ].join('\n'),
      'utf8'
    );

    const ffmpegMirrorPrimary = `https://github.com/${owner}/clipper-helper-releases/releases/download/${FFMPEG_RELEASE_TAG}/ffmpeg.zip`;
    const whisperEntries = readZipEntries(fs.readFileSync(whisperStat.filePath)).map((entry) => ({
      path: entry.name,
      sha256: computeSha256(entry.data),
      size_bytes: entry.data.length,
    }));

    components = [
      {
        component: 'ffmpeg',
        version: PINNED_COMPONENTS.ffmpegLgplZip.version,
        platform: 'windows-x86_64',
        url: ffmpegMirrorPrimary,
        mirrors: [
          `https://github.com/${owner}/clipper-helper-releases/releases/download/${FFMPEG_RELEASE_TAG}/ffmpeg.zip`,
        ],
        size_bytes: ffmpegZipBuf.length,
        sha256: ffmpegZipSha,
        archive: 'zip',
        files: ffmpegSelected.map((f) => ({
          path: f.name,
          sha256: computeSha256(f.data),
          size_bytes: f.data.length,
        })),
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'yt-dlp',
        version: PINNED_COMPONENTS.ytDlp.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.ytDlp.url,
        mirrors: [PINNED_COMPONENTS.ytDlp.url],
        size_bytes: ytDlpStat.size_bytes,
        sha256: ytDlpStat.sha256,
        archive: 'none',
        files: [],
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'qjs',
        version: PINNED_COMPONENTS.qjs.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.qjs.url,
        mirrors: [PINNED_COMPONENTS.qjs.url],
        size_bytes: qjsStat.size_bytes,
        sha256: qjsStat.sha256,
        archive: 'none',
        files: [],
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'whisper-cli',
        version: PINNED_COMPONENTS.whisperCliZip.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.whisperCliZip.url,
        mirrors: [PINNED_COMPONENTS.whisperCliZip.url],
        size_bytes: whisperStat.size_bytes,
        sha256: whisperStat.sha256,
        archive: 'zip',
        files: whisperEntries,
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'ggml-silero-v6.2.0.bin',
        version: PINNED_COMPONENTS.sileroVad.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.sileroVad.url,
        mirrors: [PINNED_COMPONENTS.sileroVad.url],
        size_bytes: sileroStat.size_bytes,
        sha256: sileroStat.sha256,
        archive: 'none',
        files: [],
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'ggml-base.bin',
        version: PINNED_COMPONENTS.whisperModelBase.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.whisperModelBase.url,
        mirrors: [PINNED_COMPONENTS.whisperModelBase.url],
        size_bytes: baseStat.size_bytes,
        sha256: baseStat.sha256,
        archive: 'none',
        files: [],
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
      {
        component: 'ggml-small-q5_1.bin',
        version: PINNED_COMPONENTS.whisperModelSmallQ5_1.version,
        platform: 'windows-x86_64',
        url: PINNED_COMPONENTS.whisperModelSmallQ5_1.url,
        mirrors: [PINNED_COMPONENTS.whisperModelSmallQ5_1.url],
        size_bytes: smallStat.size_bytes,
        sha256: smallStat.sha256,
        archive: 'none',
        files: [],
        min_app_version: '0.1.0-beta.1',
        rollout_percent: 100,
      },
    ];
  }

  const manifestObj = buildManifest({
    sequence: nextSequence,
    channel: 'beta',
    components,
  });

  const manifestPath = path.join(manifestReleaseDir, 'manifest.json');
  const sigPath = `${manifestPath}.sig`;
  const manifestBytes = Buffer.from(JSON.stringify(manifestObj, null, 2), 'utf8');
  fs.writeFileSync(manifestPath, manifestBytes);

  const privHex = fs.readFileSync(keyPath, 'utf8');
  const sigObj = signManifestBytes(manifestBytes, privHex, kid);
  fs.writeFileSync(sigPath, JSON.stringify(sigObj, null, 2));

  const shaLines = [
    `${computeSha256(manifestPath)}  manifest.json`,
    `${computeSha256(sigPath)}  manifest.json.sig`,
  ];
  fs.writeFileSync(path.join(manifestReleaseDir, 'SHA256SUMS.txt'), `${shaLines.join('\n')}\n`);

  const instructionsPath = path.join(outDir, 'UPLOAD_INSTRUCTIONS.txt');
  fs.writeFileSync(
    instructionsPath,
    [
      `ClipperHelper Beta Component Manifest Upload Set`,
      `================================================`,
      `Channel:  beta`,
      `Sequence: ${nextSequence}`,
      `Key ID:   ${kid}`,
      `Owner:    ${owner}`,
      ``,
      `Step 1: Upload FFmpeg LGPL Mirror + Compliance Assets to tag '${FFMPEG_RELEASE_TAG}':`,
      `  Folder: ${ffmpegReleaseDir}`,
      `  Source archive to attach alongside: ${FFMPEG_SOURCE_URL}`,
      ``,
      `Step 2: Upload Signed Beta Manifest to tag 'manifest-beta':`,
      `  Folder: ${manifestReleaseDir}`,
      `  Files:  manifest.json, manifest.json.sig, SHA256SUMS.txt`,
      ``,
      `Step 3: Raise CLIPPER_MIN_MANIFEST_SEQUENCE=${nextSequence} in release builds if revoking older manifests.`,
      ``,
    ].join('\n'),
    'utf8'
  );

  return {
    sequence: nextSequence,
    manifestPath,
    sigPath,
    ffmpegReleaseDir,
    manifestReleaseDir,
    instructionsPath,
  };
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.resolve(new URL(import.meta.url).pathname.replace(/^\/([A-Z]:)/, '$1'))
) {
  (async () => {
    const args = process.argv.slice(2);
    let owner = 'mdwipasha';
    let sequence;
    let prevManifestPath;
    let keyPath = '';
    let kid = 'manifest-active';
    let outDir = path.resolve(REPO_ROOT, 'tools', 'target', 'beta-manifest-upload');

    for (let i = 0; i < args.length; i++) {
      if (args[i] === '--owner' && args[i + 1]) {
        owner = args[++i];
      } else if (args[i] === '--sequence' && args[i + 1]) {
        sequence = Number(args[++i]);
      } else if (args[i] === '--prev-manifest' && args[i + 1]) {
        prevManifestPath = path.resolve(args[++i]);
      } else if (args[i] === '--key' && args[i + 1]) {
        keyPath = path.resolve(args[++i]);
      } else if (args[i] === '--kid' && args[i + 1]) {
        kid = args[++i];
      } else if (args[i] === '--out-dir' && args[i + 1]) {
        outDir = path.resolve(args[++i]);
      }
    }

    if (!keyPath) {
      const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
      try {
        const answer = await rl.question(
          'Enter path to production private key outside repo (e.g. C:\\Users\\You\\ClipperHelper-Keys\\manifest-active.priv.hex): '
        );
        keyPath = path.resolve(answer.trim());
      } finally {
        rl.close();
      }
    }

    if (!sequence && !prevManifestPath) {
      sequence = 1;
    }

    const res = await buildBetaManifestBundle({
      owner,
      sequence,
      prevManifestPath,
      keyPath,
      kid,
      outDir,
    });
    console.log('[build-beta-manifest] Success:');
    console.log(`  manifest:     ${res.manifestPath} (sequence=${res.sequence})`);
    console.log(`  signature:    ${res.sigPath}`);
    console.log(`  ffmpeg dir:   ${res.ffmpegReleaseDir}`);
    console.log(`  instructions: ${res.instructionsPath}`);
  })().catch((err) => {
    console.error('[build-beta-manifest] ERROR:', err.message);
    process.exit(1);
  });
}
