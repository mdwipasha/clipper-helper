import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { startDevServer } from '../src/dev-server.js';
import { assertPathOutsideRepo, generateProductionKeyPairs } from '../src/keygen.js';
import { buildBetaManifestBundle } from '../src/build-beta-manifest.js';
import {
  buildUpstreamPinnedManifestView,
  verifyManifestEntries,
} from '../src/verify-manifest-urls.js';
import {
  buildManifest,
  computeSha256,
  generateDevKeyPair,
  signManifestBytes,
} from '../src/manifest-signer.js';
import { checkManifestSequence } from '../src/check-manifest-sequence.js';
import { buildCleanZip, readZipEntries } from '../src/fetch-pinned-components.js';

describe('Manifest Signer & Dev Server Tools', () => {
  const tmpDir = path.resolve(__dirname, '../../target/test-tools-tmp');
  let devServer: Awaited<ReturnType<typeof startDevServer>>;

  beforeAll(async () => {
    fs.mkdirSync(tmpDir, { recursive: true });
    // Write sample artifact
    fs.writeFileSync(
      path.join(tmpDir, 'test-component.bin'),
      Buffer.from('hello-world-payload-bytes')
    );
    devServer = await startDevServer({ port: 0, rootDir: tmpDir });
  });

  afterAll(async () => {
    await devServer.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  it('generates dev Ed25519 keypair and exports raw 32-byte public key', () => {
    const keysDir = path.join(tmpDir, 'keys');
    const { kid, pubKeyHex, privPath, pubPath } = generateDevKeyPair('test-kid-1', keysDir);

    expect(kid).toBe('test-kid-1');
    expect(pubKeyHex).toMatch(/^[a-f0-9]{64}$/);
    expect(fs.existsSync(privPath)).toBe(true);
    expect(fs.existsSync(pubPath)).toBe(true);
  });

  it('builds, hashes, and signs manifest bytes with Ed25519 signature', () => {
    const keysDir = path.join(tmpDir, 'keys');
    const { kid, privPath } = generateDevKeyPair('test-kid-2', keysDir);

    const artifactPath = path.join(tmpDir, 'test-component.bin');
    const sha = computeSha256(artifactPath);
    const size = fs.statSync(artifactPath).size;

    const manifestObj = buildManifest({
      sequence: 1,
      channel: 'dev',
      components: [
        {
          component: 'test-comp',
          version: '1.0.0',
          platform: 'windows-x86_64',
          url: `${devServer.url}/test-component.bin`,
          size_bytes: size,
          sha256: sha,
          archive: 'none',
          files: [],
          min_app_version: '0.1.0',
          rollout_percent: 100,
        },
      ],
    });

    const manifestBytes = Buffer.from(JSON.stringify(manifestObj, null, 2), 'utf8');
    const privHex = fs.readFileSync(privPath, 'utf8');
    const sig = signManifestBytes(manifestBytes, privHex, kid);

    expect(sig.kid).toBe('test-kid-2');
    expect(sig.signature).toMatch(/^[a-f0-9]{128}$/);
  });

  it('serves static files with ETag and Accept-Ranges', async () => {
    const res = await fetch(`${devServer.url}/test-component.bin`);
    expect(res.status).toBe(200);
    expect(res.headers.get('accept-ranges')).toBe('bytes');
    expect(res.headers.get('etag')).toBeTruthy();
    const text = await res.text();
    expect(text).toBe('hello-world-payload-bytes');
  });

  it('serves Range requests with 206 Partial Content', async () => {
    const res = await fetch(`${devServer.url}/test-component.bin`, {
      headers: { Range: 'bytes=0-4' },
    });
    expect(res.status).toBe(206);
    expect(res.headers.get('content-range')).toMatch(/^bytes 0-4\//);
    const text = await res.text();
    expect(text).toBe('hello');
  });

  it('handles wrong_content test mode by tampering bytes', async () => {
    const res = await fetch(`${devServer.url}/test-component.bin?test_mode=wrong_content`);
    const text = await res.text();
    expect(text).not.toBe('hello-world-payload-bytes');
  });

  it('handles redirect test mode', async () => {
    const res = await fetch(
      `${devServer.url}/test-component.bin?test_mode=redirect&target=https://cdn.example.com/test`,
      { redirect: 'manual' }
    );
    expect(res.status).toBe(302);
    expect(res.headers.get('location')).toBe('https://cdn.example.com/test');
  });

  it('checkManifestSequence validates build-time floor against latest signed manifest', () => {
    const mPath = path.join(tmpDir, 'seq-manifest.json');
    const sPath = `${mPath}.sig`;
    fs.writeFileSync(
      mPath,
      JSON.stringify({
        schema: 1,
        sequence: 5,
        generated_at: new Date().toISOString(),
        channel: 'dev',
        components: [],
      })
    );
    fs.writeFileSync(sPath, JSON.stringify({ kid: 'k1', signature: 'abcd' }));

    // Unset or 0 fails
    expect(checkManifestSequence({ minSequenceEnv: undefined, manifestPath: mPath }).ok).toBe(
      false
    );
    expect(checkManifestSequence({ minSequenceEnv: '0', manifestPath: mPath }).ok).toBe(false);

    // Lower than manifest sequence (4 < 5) fails
    const lower = checkManifestSequence({ minSequenceEnv: '4', manifestPath: mPath });
    expect(lower.ok).toBe(false);
    expect(lower.error).toContain('lower than');

    // Equal or higher succeeds
    expect(checkManifestSequence({ minSequenceEnv: '5', manifestPath: mPath }).ok).toBe(true);
    expect(checkManifestSequence({ minSequenceEnv: '6', manifestPath: mPath }).ok).toBe(true);
  });

  it('buildCleanZip and readZipEntries roundtrip flat component packages cleanly', () => {
    const entries = [
      { name: 'ffmpeg.exe', data: Buffer.from('MZ_fake_ffmpeg_binary_content_123456') },
      { name: 'ffprobe.exe', data: Buffer.from('MZ_fake_ffprobe_binary_content_987654') },
    ];
    const zipBuf = buildCleanZip(entries);
    const decoded = readZipEntries(zipBuf);
    expect(decoded.map((e) => e.name)).toEqual(['ffmpeg.exe', 'ffprobe.exe']);
    expect(decoded[0]!.data.toString('utf8')).toBe('MZ_fake_ffmpeg_binary_content_123456');
    expect(decoded[1]!.data.toString('utf8')).toBe('MZ_fake_ffprobe_binary_content_987654');
  });

  it('keygen rejects paths inside the repo and writes manifest-active + manifest-next externally without logging secrets', () => {
    const insideRepoPath = path.resolve(__dirname, '../target/illegal-key-dir');
    expect(() => assertPathOutsideRepo(insideRepoPath)).toThrow(/inside repository root/i);

    // Pick a parent directory guaranteed outside the repository root even if TEMP points inside target/
    const repoRoot = path.resolve(__dirname, '../..');
    const candidateBase = os.tmpdir().toLowerCase().startsWith(repoRoot.toLowerCase())
      ? os.homedir()
      : os.tmpdir();
    const externalDir = fs.mkdtempSync(path.join(candidateBase, 'clipper-keygen-test-'));
    try {
      const generated = generateProductionKeyPairs({ outDir: externalDir });
      expect(generated.map((g) => g.kid)).toEqual(['manifest-active', 'manifest-next']);
      for (const item of generated) {
        expect(item.publicKeyHex).toMatch(/^[a-f0-9]{64}$/);
        expect(fs.existsSync(item.privPath)).toBe(true);
        expect(fs.existsSync(item.pubPath)).toBe(true);
      }

      // Run CLI mode on a fresh external dir and verify stdout prints ONLY public keys, never private hex
      const cliOutDir = fs.mkdtempSync(path.join(candidateBase, 'clipper-keygen-cli-'));
      try {
        const keygenScript = path.resolve(__dirname, '../src/keygen.js');
        const stdout = execFileSync(process.execPath, [keygenScript, '--out-dir', cliOutDir], {
          encoding: 'utf8',
        });
        expect(stdout).toContain('manifest-active');
        expect(stdout).toContain('manifest-next');
        const activePriv = fs
          .readFileSync(path.join(cliOutDir, 'manifest-active.priv.hex'), 'utf8')
          .trim();
        const nextPriv = fs
          .readFileSync(path.join(cliOutDir, 'manifest-next.priv.hex'), 'utf8')
          .trim();
        expect(stdout).not.toContain(activePriv);
        expect(stdout).not.toContain(nextPriv);
      } finally {
        fs.rmSync(cliOutDir, { recursive: true, force: true });
      }
    } finally {
      fs.rmSync(externalDir, { recursive: true, force: true });
    }
  });

  it('builds channel beta sequence N+1 manifest with mirrors, signed with external key, and verifies URLs/hashes', async () => {
    const repoRoot = path.resolve(__dirname, '../..');
    const candidateBase = os.tmpdir().toLowerCase().startsWith(repoRoot.toLowerCase())
      ? os.homedir()
      : os.tmpdir();
    const externalDir = fs.mkdtempSync(path.join(candidateBase, 'clipper-beta-manifest-test-'));

    try {
      const [activeKey] = generateProductionKeyPairs({
        outDir: externalDir,
        kids: ['manifest-active'],
      });
      expect(activeKey).toBeDefined();

      const artifactPath = path.join(tmpDir, 'test-component.bin');
      const artifactSha = computeSha256(artifactPath);
      const artifactSize = fs.statSync(artifactPath).size;

      const prevManifest = path.join(tmpDir, 'prev-manifest.json');
      fs.writeFileSync(prevManifest, JSON.stringify({ schema: 1, sequence: 7 }));

      const outBundleDir = path.join(tmpDir, 'beta-bundle');
      const res = await buildBetaManifestBundle({
        owner: 'testowner',
        prevManifestPath: prevManifest,
        keyPath: activeKey!.privPath,
        kid: 'manifest-active',
        outDir: outBundleDir,
        componentOverrides: [
          {
            component: 'yt-dlp',
            version: '2026.10.26',
            platform: 'windows-x86_64',
            url: `${devServer.url}/test-component.bin`,
            mirrors: [`${devServer.url}/test-component.bin`],
            size_bytes: artifactSize,
            sha256: artifactSha,
            archive: 'none',
            files: [],
            min_app_version: '0.1.0-beta.1',
            rollout_percent: 100,
          },
        ],
      });

      expect(res.sequence).toBe(8);
      const builtManifest = JSON.parse(fs.readFileSync(res.manifestPath, 'utf8'));
      expect(builtManifest.channel).toBe('beta');
      expect(builtManifest.sequence).toBe(8);
      expect(builtManifest.components[0].mirrors).toEqual([`${devServer.url}/test-component.bin`]);

      const sigJson = JSON.parse(fs.readFileSync(res.sigPath, 'utf8'));
      expect(sigJson.kid).toBe('manifest-active');
      expect(fs.existsSync(res.instructionsPath)).toBe(true);

      const urlResults = await verifyManifestEntries(builtManifest, { headOnly: false });
      expect(urlResults.length).toBe(1);
      expect(urlResults[0]!.ok).toBe(true);
      expect(urlResults[0]!.sha256).toBe(artifactSha);

      // Tampered URL / wrong_content mode fails verification
      const badManifest = {
        ...builtManifest,
        components: [
          {
            ...builtManifest.components[0],
            url: `${devServer.url}/test-component.bin?test_mode=wrong_content`,
          },
        ],
      };
      const badResults = await verifyManifestEntries(badManifest, { headOnly: false });
      expect(badResults[0]!.ok).toBe(false);

      const pinnedView = buildUpstreamPinnedManifestView();
      expect(pinnedView.components.some((c) => c.component === 'yt-dlp')).toBe(true);
      expect(pinnedView.components.some((c) => c.component === 'ggml-small-q5_1.bin')).toBe(true);
    } finally {
      fs.rmSync(externalDir, { recursive: true, force: true });
    }
  });

  it('configures per-user NSIS installer hooks and verifies verify-installer.ps1 against SHA256SUMS', () => {
    const tauriConfPath = path.resolve(__dirname, '../../apps/desktop/src-tauri/tauri.conf.json');
    const conf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf8'));
    expect(conf.bundle.targets).toContain('nsis');
    expect(conf.bundle.windows.nsis.installMode).toBe('currentUser');
    expect(conf.bundle.windows.nsis.installerHooks).toBe('installer/nsis-hooks.nsh');
    expect(conf.bundle.windows.webviewInstallMode.type).toBe('downloadBootstrapper');

    const hookPath = path.resolve(
      __dirname,
      '../../apps/desktop/src-tauri/installer/nsis-hooks.nsh'
    );
    const hookSrc = fs.readFileSync(hookPath, 'utf8');
    expect(hookSrc).toContain('!macro NSIS_HOOK_POSTUNINSTALL');
    expect(hookSrc).toContain('bootstrap.json');
    expect(hookSrc).toContain('MB_DEFBUTTON2');

    if (process.platform !== 'win32') {
      return;
    }

    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'clipper-verify-ps1-'));
    try {
      const verifyScriptSrc = path.resolve(__dirname, '../verify-installer.ps1');
      const verifyScriptDst = path.join(tmpDir, 'verify-installer.ps1');
      fs.copyFileSync(verifyScriptSrc, verifyScriptDst);

      const dummyExe = path.join(tmpDir, 'ClipperHelper_0.1.0-beta.1_x64-setup.exe');
      const payload = Buffer.from('beta0-dummy-nsis-payload');
      fs.writeFileSync(dummyExe, payload);
      const validSha = computeSha256(payload);

      const checksumFile = path.join(tmpDir, 'SHA256SUMS.txt');
      fs.writeFileSync(
        checksumFile,
        `${validSha}  ClipperHelper_0.1.0-beta.1_x64-setup.exe\r\n`,
        'utf8'
      );

      const okOutput = execFileSync(
        'powershell.exe',
        ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', verifyScriptDst],
        { cwd: tmpDir, encoding: 'utf8' }
      );
      expect(okOutput).toContain('[OK]');

      // Tamper with payload -> must fail with non-zero exit
      fs.writeFileSync(dummyExe, Buffer.from('tampered-payload'));
      expect(() =>
        execFileSync(
          'powershell.exe',
          ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', verifyScriptDst],
          { cwd: tmpDir, encoding: 'utf8', stdio: 'pipe' }
        )
      ).toThrow();
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it('keeps bundled THIRD_PARTY_NOTICES.md in sync with root notices file', () => {
    const rootNotices = fs.readFileSync(
      path.resolve(__dirname, '../../THIRD_PARTY_NOTICES.md'),
      'utf8'
    );
    const bundledNotices = fs.readFileSync(
      path.resolve(
        __dirname,
        '../../apps/desktop/src-tauri/resources/notices/THIRD_PARTY_NOTICES.md'
      ),
      'utf8'
    );
    expect(bundledNotices).toBe(rootNotices);
  });
});
