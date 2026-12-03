#!/usr/bin/env node
/**
 * tools/src/verify-manifest-urls.js
 *
 * Verifies that every URL and mirror in a component manifest (or the pinned upstream
 * component inventory) is reachable over HTTP(S) and matches declared byte sizes and
 * SHA-256 digests (`ARCHITECTURE §13`, Beta 0 hosting check).
 */

import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';

import { PINNED_COMPONENTS } from './fetch-pinned-components.js';

/**
 * Verifies a single URL either via HEAD/GET metadata (`headOnly`) or full streaming
 * SHA-256 & byte-length check.
 */
export async function verifySingleComponentUrl({
  label,
  url,
  expectedSha256,
  expectedSizeBytes,
  headOnly = false,
}) {
  const resp = await fetch(url, {
    method: headOnly ? 'HEAD' : 'GET',
    redirect: 'follow',
    headers: { 'User-Agent': 'ClipperHelper-ManifestVerifier/1.0' },
  });

  if (!resp.ok) {
    await resp.body?.cancel();
    return {
      label,
      url,
      ok: false,
      error: `HTTP ${resp.status} ${resp.statusText}`,
    };
  }

  const headerLenRaw = resp.headers.get('content-length');
  const headerLen = headerLenRaw ? Number(headerLenRaw) : null;

  if (headOnly) {
    await resp.body?.cancel();
    if (
      typeof expectedSizeBytes === 'number' &&
      headerLen !== null &&
      Number.isFinite(headerLen) &&
      headerLen !== expectedSizeBytes
    ) {
      return {
        label,
        url,
        ok: false,
        error: `Content-Length mismatch: expected ${expectedSizeBytes}, got ${headerLen}`,
      };
    }
    return {
      label,
      url,
      ok: true,
      finalHost: new URL(resp.url).hostname,
      bytesVerified: headerLen ?? expectedSizeBytes ?? 0,
    };
  }

  if (!resp.body) {
    return { label, url, ok: false, error: 'Missing HTTP response body' };
  }

  const hash = crypto.createHash('sha256');
  let actualBytes = 0;
  for await (const chunk of resp.body) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    hash.update(buf);
    actualBytes += buf.length;
  }

  const actualSha = hash.digest('hex').toLowerCase();
  if (typeof expectedSizeBytes === 'number' && actualBytes !== expectedSizeBytes) {
    return {
      label,
      url,
      ok: false,
      error: `Size mismatch: expected ${expectedSizeBytes} bytes, got ${actualBytes}`,
    };
  }
  if (expectedSha256 && actualSha !== expectedSha256.toLowerCase()) {
    return {
      label,
      url,
      ok: false,
      error: `SHA-256 mismatch: expected ${expectedSha256}, got ${actualSha}`,
    };
  }

  return {
    label,
    url,
    ok: true,
    finalHost: new URL(resp.url).hostname,
    bytesVerified: actualBytes,
    sha256: actualSha,
  };
}

/**
 * Verifies every component entry (`url` + optional `mirrors`) inside a parsed manifest object.
 */
export async function verifyManifestEntries(manifestObj, { headOnly = false } = {}) {
  if (!manifestObj || !Array.isArray(manifestObj.components)) {
    throw new Error('Malformed manifest object: missing components array');
  }

  const results = [];
  for (const entry of manifestObj.components) {
    const urls = [entry.url, ...(Array.isArray(entry.mirrors) ? entry.mirrors : [])].filter(
      Boolean
    );
    const seen = new Set();
    for (let idx = 0; idx < urls.length; idx++) {
      const targetUrl = urls[idx];
      if (seen.has(targetUrl)) continue;
      seen.add(targetUrl);

      const label =
        idx === 0 ? `${entry.component} (primary)` : `${entry.component} (mirror#${idx})`;
      const r = await verifySingleComponentUrl({
        label,
        url: targetUrl,
        expectedSha256: entry.sha256,
        expectedSizeBytes: entry.size_bytes,
        headOnly,
      });
      results.push(r);
    }
  }
  return results;
}

/**
 * Builds a synthetic manifest view from the upstream pinned inventory in
 * `fetch-pinned-components.js` so CI can validate upstream artifact availability & hashes.
 */
export function buildUpstreamPinnedManifestView({ skipModels = false } = {}) {
  const entries = [PINNED_COMPONENTS.ytDlp, PINNED_COMPONENTS.qjs, PINNED_COMPONENTS.whisperCliZip];
  if (!skipModels) {
    entries.push(
      PINNED_COMPONENTS.sileroVad,
      PINNED_COMPONENTS.whisperModelBase,
      PINNED_COMPONENTS.whisperModelSmallQ5_1
    );
  }
  return {
    schema: 1,
    sequence: 1,
    channel: 'upstream-pinned',
    components: entries.map((item) => ({
      component: item.component,
      version: item.version,
      url: item.url,
      mirrors: [],
      sha256: item.sha256,
    })),
  };
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.resolve(new URL(import.meta.url).pathname.replace(/^\/([A-Z]:)/, '$1'))
) {
  (async () => {
    const args = process.argv.slice(2);
    let manifestPath = '';
    let manifestUrl = '';
    let upstreamPinned = false;
    let skipModels = false;
    let headOnly = false;

    for (let i = 0; i < args.length; i++) {
      if (args[i] === '--manifest' && args[i + 1]) {
        manifestPath = path.resolve(args[++i]);
      } else if (args[i] === '--url' && args[i + 1]) {
        manifestUrl = args[++i];
      } else if (args[i] === '--upstream-pinned') {
        upstreamPinned = true;
      } else if (args[i] === '--skip-models') {
        skipModels = true;
      } else if (args[i] === '--head-only') {
        headOnly = true;
      }
    }

    let manifestObj;
    if (manifestPath) {
      manifestObj = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
    } else if (manifestUrl) {
      const resp = await fetch(manifestUrl);
      if (!resp.ok) {
        throw new Error(`HTTP ${resp.status} fetching ${manifestUrl}`);
      }
      manifestObj = await resp.json();
    } else if (upstreamPinned) {
      manifestObj = buildUpstreamPinnedManifestView({ skipModels });
    } else {
      console.error(
        'Usage: node tools/src/verify-manifest-urls.js (--manifest <file> | --url <https://...> | --upstream-pinned) [--skip-models] [--head-only]'
      );
      process.exit(1);
    }

    const results = await verifyManifestEntries(manifestObj, { headOnly });
    let failed = 0;
    for (const r of results) {
      if (r.ok) {
        console.log(`[PASS] ${r.label} -> ${r.finalHost} (${r.bytesVerified} bytes)`);
      } else {
        failed++;
        console.error(`[FAIL] ${r.label} (${r.url}): ${r.error}`);
      }
    }

    if (failed > 0) {
      console.error(`[verify-manifest-urls] ${failed} check(s) failed.`);
      process.exit(1);
    }
    console.log(`[verify-manifest-urls] All ${results.length} URL check(s) passed.`);
  })().catch((err) => {
    console.error('[verify-manifest-urls] ERROR:', err.message);
    process.exit(1);
  });
}
