import { execSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { describe, expect, it } from 'vitest';

describe('Security Baseline Guard', () => {
  const tauriConfPath = path.resolve(__dirname, '../apps/desktop/src-tauri/tauri.conf.json');
  const capabilityPath = path.resolve(
    __dirname,
    '../apps/desktop/src-tauri/capabilities/default.json'
  );

  it('enforces strict CSP in tauri.conf.json', () => {
    expect(fs.existsSync(tauriConfPath)).toBe(true);
    const content = fs.readFileSync(tauriConfPath, 'utf8');
    const conf = JSON.parse(content);

    const csp = conf.app?.security?.csp;
    expect(csp, 'CSP must be defined in app.security.csp').toBeDefined();
    expect(typeof csp).toBe('string');

    // default-src must be 'self'
    expect(csp).toMatch(/default-src\s+['"]self['"]/);

    // No unsafe-eval or unsafe-inline in script-src / default-src
    expect(csp).not.toContain("'unsafe-eval'");
    const scriptSrcMatch = csp.match(/script-src\s+([^;]+)/);
    if (scriptSrcMatch) {
      expect(scriptSrcMatch[1]).not.toContain("'unsafe-inline'");
      expect(scriptSrcMatch[1]).not.toContain("'unsafe-eval'");
    }

    // connect-src: only 'self' and the two documented placeholders (*.supabase.co and *.r2.cloudflarestorage.com)
    const connectSrcMatch = csp.match(/connect-src\s+([^;]+)/);
    expect(connectSrcMatch, 'connect-src directive must be present').toBeTruthy();
    const connectSources = connectSrcMatch![1]!.trim().split(/\s+/);
    for (const source of connectSources) {
      if (source.includes('*')) {
        expect(['https://*.supabase.co', 'https://*.r2.cloudflarestorage.com']).toContain(source);
      }
    }

    // frame-src must strictly be limited to https://clipper-bridge.vercel.app
    const frameSrcMatch = csp.match(/frame-src\s+([^;]+)/);
    expect(frameSrcMatch, 'frame-src directive must be present').toBeTruthy();
    const frameSrcSources = frameSrcMatch![1]!.trim().split(/\s+/);
    expect(frameSrcSources).toEqual(['https://clipper-bridge.vercel.app']);
    expect(csp).not.toMatch(/frame-src[^;]*\*/);

    // media-src must allow self + asset protocol strictly without wildcards
    const mediaSrcMatch = csp.match(/media-src\s+([^;]+)/);
    expect(mediaSrcMatch, 'media-src directive must be present').toBeTruthy();
    const mediaSrcSources = mediaSrcMatch![1]!.trim().split(/\s+/);
    expect(mediaSrcSources).toContain("'self'");
    expect(mediaSrcSources).toContain('asset:');
    expect(csp).not.toMatch(/media-src[^;]*\*/);
  });

  it('asserts devtools are disabled in release configuration', () => {
    const content = fs.readFileSync(tauriConfPath, 'utf8');
    const conf = JSON.parse(content);

    for (const win of conf.app?.windows ?? []) {
      expect(win.devtools, 'devtools must not be explicitly enabled on windows').not.toBe(true);
    }
    expect(conf.build?.devtools, 'build.devtools must not be enabled').not.toBe(true);
  });

  it('asserts asset protocol scope is restricted strictly to cache and projects dirs', () => {
    const content = fs.readFileSync(tauriConfPath, 'utf8');
    const conf = JSON.parse(content);

    const assetProtocol = conf.app?.security?.assetProtocol;
    expect(assetProtocol, 'assetProtocol configuration must exist').toBeDefined();
    expect(assetProtocol.enable).toBe(true);
    expect(Array.isArray(assetProtocol.scope)).toBe(true);
    expect(assetProtocol.scope).toEqual([
      '$LOCALAPPDATA/Klypwise/cache/**',
      '$LOCALAPPDATA/Klypwise/projects/**',
      '$LOCALAPPDATA/Klypwise-Dev/cache/**',
      '$LOCALAPPDATA/Klypwise-Dev/projects/**',
    ]);

    for (const entry of assetProtocol.scope) {
      expect(entry).toMatch(
        /^(\$LOCALAPPDATA|%LOCALAPPDATA%)[/\\]Klypwise(-Dev)?[/\\](cache|projects)[/\\]\*\*$/
      );
      expect(entry).not.toContain('..');
    }
  });

  it('enforces exact narrow capability set for dialog (dir open, .txt save) and opener ($LOCALDATA logs only)', () => {
    expect(fs.existsSync(capabilityPath)).toBe(true);
    const content = fs.readFileSync(capabilityPath, 'utf8');
    const cap = JSON.parse(content);

    expect(cap.permissions, 'Permissions array must exist').toBeDefined();
    expect(Array.isArray(cap.permissions)).toBe(true);

    // Enforce the EXACT permission set — fail on any extra, broad, or unexpected capability.
    expect(cap.permissions).toEqual([
      'core:default',
      'core:event:default',
      {
        identifier: 'opener:allow-open-path',
        allow: [{ path: '$LOCALDATA/Klypwise/logs' }, { path: '$LOCALDATA/Klypwise-Dev/logs' }],
      },
      'dialog:allow-open',
      'dialog:allow-save',
    ]);

    for (const perm of cap.permissions) {
      const permName = typeof perm === 'string' ? perm : perm.identifier;
      expect(permName).not.toMatch(/^(fs|shell):/);
      expect(permName).not.toMatch(/fs:all|shell:all|allow-all/);
      expect(permName).not.toBe('dialog:default');
      expect(permName).not.toBe('opener:default');
      expect(permName).not.toMatch(/opener:allow-(default-urls|open-url|reveal-item-in-dir)/);
      expect(permName).not.toMatch(/dev_/);
    }

    // Defense-in-depth: verify frontend dialog plugin calls are strictly directory-open and .txt-save only.
    const srcRoot = path.resolve(__dirname, '../apps/desktop/src');
    const uiFiles: string[] = [];
    const walk = (dir: string) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) {
          if (entry.name !== 'test' && entry.name !== 'ipc') walk(full);
        } else if (/\.(ts|tsx)$/.test(entry.name)) {
          uiFiles.push(full);
        }
      }
    };
    walk(srcRoot);

    const dialogUsers = uiFiles.filter((f) =>
      fs.readFileSync(f, 'utf8').includes('@tauri-apps/plugin-dialog')
    );
    expect(dialogUsers.map((f) => path.basename(f)).sort()).toEqual([
      'ComponentsView.tsx',
      'DiagnosticsView.tsx',
      'SettingsView.tsx',
    ]);

    for (const fileName of ['components/ComponentsView.tsx', 'components/SettingsView.tsx']) {
      const src = fs.readFileSync(path.join(srcRoot, fileName), 'utf8');
      expect(src).toMatch(/open\(\{\s*directory:\s*true,\s*multiple:\s*false/);
      expect(src).not.toMatch(/\bsave\s*\(/);
    }

    const diagnosticsSrc = fs.readFileSync(
      path.join(srcRoot, 'components/DiagnosticsView.tsx'),
      'utf8'
    );
    expect(diagnosticsSrc).toMatch(/save\(\{[\s\S]*extensions:\s*\['txt'\]/);
    expect(diagnosticsSrc).not.toMatch(/\bopen\s*\(/);

    // Defense-in-depth: frontend must NEVER import @tauri-apps/plugin-opener (external URLs open strictly via Rust open_video_in_browser)
    const openerUsers = uiFiles.filter((f) =>
      fs.readFileSync(f, 'utf8').includes('@tauri-apps/plugin-opener')
    );
    expect(openerUsers).toEqual([]);
    const rangePickerSrc = fs.readFileSync(
      path.join(srcRoot, 'components/RangePickerView.tsx'),
      'utf8'
    );
    expect(rangePickerSrc).toContain('commands.openVideoInBrowser(');
  });

  it('asserts dev commands and dev panel are strictly gated to debug assertions and DEV environment', () => {
    // Check lib.rs has dev_commands gated with #[cfg(debug_assertions)]
    const libRsPath = path.resolve(__dirname, '../apps/desktop/src-tauri/src/lib.rs');
    expect(fs.existsSync(libRsPath)).toBe(true);
    const libContent = fs.readFileSync(libRsPath, 'utf8');

    // dev_commands module must be cfg(debug_assertions)
    expect(libContent).toMatch(/#\[cfg\(debug_assertions\)\]\s+pub mod dev_commands;/);

    // Production commands must appear in release builder without any dev_ commands
    expect(libContent).toMatch(
      /#\[cfg\(not\(debug_assertions\)\)\]\s+pub fn create_specta_builder\(\)[\s\S]*?commands::get_app_info[\s\S]*?commands::get_workspace_status[\s\S]*?commands::install_all_required_components[\s\S]*?commands::generate_diagnostics_report[\s\S]*?commands::open_logs_folder[\s\S]*?commands::open_video_in_browser[\s\S]*?\]\)/
    );
    expect(libContent).not.toMatch(/#\[cfg\(not\(debug_assertions\)\)\][\s\S]*?dev_/);

    // Check App.tsx gates DevPanel with import.meta.env.DEV
    const appTsxPath = path.resolve(__dirname, '../apps/desktop/src/App.tsx');
    expect(fs.existsSync(appTsxPath)).toBe(true);
    const appContent = fs.readFileSync(appTsxPath, 'utf8');
    expect(appContent).toContain('import.meta.env.DEV');
    expect(appContent).toMatch(/import\.meta\.env\.DEV\s*&&\s*<DevPanel\s*\/>/);

    // Check ComponentsView gates Debug Manifest URL behind import.meta.env.DEV
    const componentsTsxPath = path.resolve(
      __dirname,
      '../apps/desktop/src/components/ComponentsView.tsx'
    );
    const componentsContent = fs.readFileSync(componentsTsxPath, 'utf8');
    expect(componentsContent).toMatch(
      /import\.meta\.env\.DEV\s*&&\s*overview\?\.manifest_url_config\.can_override_in_ui/
    );

    // Inspect exact Rust release command list for zero debug-only commands
    const releaseBlockMatch = libContent.match(
      /#\[cfg\(not\(debug_assertions\)\)\]\s+pub fn create_specta_builder\(\)[\s\S]*?\.commands\(tauri_specta::collect_commands!\[([\s\S]*?)\]\)/
    );
    expect(releaseBlockMatch, 'Release collect_commands block must exist').toBeTruthy();
    const releaseCmds = releaseBlockMatch![1]!
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    expect(releaseCmds.length).toBeGreaterThan(10);
    for (const cmd of releaseCmds) {
      expect(cmd.startsWith('commands::')).toBe(true);
      expect(cmd).not.toMatch(/dev_|debug_/i);
    }

    // Check built production frontend bundle (apps/desktop/dist/assets) excludes debug controls
    const distAssetsDir = path.resolve(__dirname, '../apps/desktop/dist/assets');
    if (fs.existsSync(distAssetsDir)) {
      const jsFiles = fs.readdirSync(distAssetsDir).filter((f) => f.endsWith('.js'));
      expect(jsFiles.length).toBeGreaterThan(0);
      for (const jsFile of jsFiles) {
        const bundle = fs.readFileSync(path.join(distAssetsDir, jsFile), 'utf8');
        expect(bundle).not.toContain('Debug Manifest URL');
        expect(bundle).not.toContain('debug-manifest-url');
        expect(bundle).not.toContain('Force timecode-only');
        expect(bundle).not.toContain('dev_run_fake_sidecar');
        expect(bundle).not.toContain('[DEV] Debug Panel');
      }
    }
  });

  it('asserts dev commands are absent from release binary if built', () => {
    const releaseExePath = path.resolve(
      __dirname,
      '../apps/desktop/src-tauri/target/release/klypwise-desktop.exe'
    );
    if (fs.existsSync(releaseExePath)) {
      const buffer = fs.readFileSync(releaseExePath);
      const str = buffer.toString('latin1');
      expect(str.includes('dev_run_fake_sidecar')).toBe(false);
      expect(str.includes('dev_get_system_info')).toBe(false);
      expect(str.includes('dev_reset_workspace')).toBe(false);
      expect(str.includes('dev_start_fixture_server')).toBe(false);
      expect(str.includes('dev_fetch_manifest')).toBe(false);
      expect(str.includes('dev_download_component')).toBe(false);
      expect(str.includes('dev_install_component')).toBe(false);
      expect(str.includes('dev_get_component_diagnostics')).toBe(false);
      expect(str.includes('dev_rollback_component')).toBe(false);
      expect(str.includes('dev_gc_component')).toBe(false);
      expect(str.includes('dev_verify_component')).toBe(false);
      expect(str.includes('dev_retry_quarantined_component')).toBe(false);
      expect(str.includes('dev_repair_component')).toBe(false);
      expect(str.includes('dev_reset_manifest_sequence_floor')).toBe(false);
      expect(str.includes('dev_set_custom_ffmpeg')).toBe(false);
      expect(str.includes('dev_clear_custom_ffmpeg')).toBe(false);
      expect(str.includes('dev_import_fixture_project')).toBe(false);
      expect(str.includes('find_node_executable')).toBe(false);
      expect(str.includes('KLYPWISE_DEV_NODE_PATH')).toBe(false);
      expect(str.includes('fnm_multishells')).toBe(false);
      expect(str.includes('NVM_HOME')).toBe(false);
      expect(str.includes('where.exe')).toBe(false);
    }
  });

  it('asserts Node discovery (nvm/fnm/where.exe) exists strictly under cfg(debug_assertions)', () => {
    const srcDir = path.resolve(__dirname, '../apps/desktop/src-tauri/src');
    const rustFiles = fs.readdirSync(srcDir).filter((f) => f.endsWith('.rs'));

    const devCmdsContent = fs.readFileSync(path.join(srcDir, 'dev_commands.rs'), 'utf8');
    expect(devCmdsContent).toContain('#![cfg(debug_assertions)]');

    for (const file of rustFiles) {
      if (file === 'dev_commands.rs' || file === 'lib.rs') continue;
      const content = fs.readFileSync(path.join(srcDir, file), 'utf8');
      expect(content).not.toMatch(
        /find_node_executable|where\.exe|fnm_multishells|NVM_HOME|NVM_SYMLINK/
      );
    }
  });

  it('asserts no private keys or dev key files are tracked or present in build outputs', () => {
    const repoRoot = path.resolve(__dirname, '..');
    const trackedFiles = execSync('git ls-files', { encoding: 'utf8', cwd: repoRoot })
      .split('\n')
      .map((f: string) => f.trim())
      .filter(Boolean);

    const ED25519_PKCS8_HEX_PREFIX = '302e0201' + '00300506032b657004220420';
    const ED25519_PKCS8_B64_PREFIX = 'MC4CAQAw' + 'BQYDK2VwBCIE';
    const PEM_PRIV_RX = new RegExp(`-----BEGIN (OPENSSH |EC |RSA )?PRIVATE` + ` KEY-----`);

    for (const file of trackedFiles) {
      expect(file).not.toMatch(/\.dev-keys\//);
      expect(file).not.toMatch(/\.(priv|priv\.hex|pem|key|p12|pfx)$/i);
      expect(file).not.toMatch(/id_ed25519/i);

      if (
        /\.(ts|tsx|js|mjs|rs|json|md|yml|yaml|txt)$/i.test(file) &&
        file !== 'tools/security-guard.test.ts'
      ) {
        const content = fs.readFileSync(path.join(repoRoot, file), 'utf8');
        expect(content, `${file} contains private key PEM marker`).not.toMatch(PEM_PRIV_RX);
        expect(content, `${file} contains Ed25519 PKCS#8 DER private key prefix`).not.toContain(
          ED25519_PKCS8_HEX_PREFIX
        );
        expect(content, `${file} contains Ed25519 PKCS#8 base64 private key prefix`).not.toContain(
          ED25519_PKCS8_B64_PREFIX
        );
      }
    }

    // Also scan release frontend bundle & release binary if present
    const distAssetsDir = path.resolve(repoRoot, 'apps/desktop/dist/assets');
    if (fs.existsSync(distAssetsDir)) {
      for (const jsFile of fs.readdirSync(distAssetsDir).filter((f) => f.endsWith('.js'))) {
        const bundle = fs.readFileSync(path.join(distAssetsDir, jsFile), 'utf8');
        expect(bundle).not.toContain(ED25519_PKCS8_HEX_PREFIX);
        expect(bundle).not.toContain(ED25519_PKCS8_B64_PREFIX);
        expect(bundle).not.toMatch(PEM_PRIV_RX);
      }
    }
    const releaseExePath = path.resolve(
      repoRoot,
      'apps/desktop/src-tauri/target/release/klypwise-desktop.exe'
    );
    if (fs.existsSync(releaseExePath)) {
      const str = fs.readFileSync(releaseExePath).toString('latin1');
      expect(str).not.toContain('klypwise-manifest-dev');
      expect(str).not.toContain(ED25519_PKCS8_HEX_PREFIX);
      expect(str).not.toContain(ED25519_PKCS8_B64_PREFIX);
    }
  });

  it('enforces exact pinned versions across workspace package.json and Cargo.toml plus Tauri JS/Rust parity', () => {
    const repoRoot = path.resolve(__dirname, '..');
    const packageJsonPaths = [
      'package.json',
      'apps/bridge/package.json',
      'apps/desktop/package.json',
      'packages/i18n/package.json',
      'packages/rules-engine/package.json',
      'packages/shared/package.json',
      'tools/package.json',
    ];
    const exactSemver = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

    for (const rel of packageJsonPaths) {
      const full = path.join(repoRoot, rel);
      const pkg = JSON.parse(fs.readFileSync(full, 'utf8')) as {
        dependencies?: Record<string, string>;
        devDependencies?: Record<string, string>;
      };
      for (const section of [pkg.dependencies, pkg.devDependencies]) {
        if (!section) continue;
        for (const [name, ver] of Object.entries(section)) {
          const valid = ver === 'workspace:*' || exactSemver.test(ver);
          expect(valid, `${rel}: dependency "${name}" has unpinned version "${ver}"`).toBe(true);
        }
      }
    }

    const cargoTomlPaths = [
      'apps/desktop/src-tauri/Cargo.toml',
      'apps/desktop/src-tauri/crates/fake-sidecar/Cargo.toml',
      'apps/desktop/src-tauri/crates/harness-supervisor/Cargo.toml',
    ];
    const exactCargoPin = /^=\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;
    const cargoVersions = new Map<string, string>();

    for (const rel of cargoTomlPaths) {
      const content = fs.readFileSync(path.join(repoRoot, rel), 'utf8');
      const lines = content.split(/\r?\n/);
      let inDepsSection = false;
      for (const rawLine of lines) {
        const line = rawLine.trim();
        if (!line || line.startsWith('#')) continue;
        if (line.startsWith('[')) {
          inDepsSection = /dependencies\]$/.test(line);
          continue;
        }
        if (!inDepsSection) continue;

        // Inline version string: foo = "=1.2.3"
        const simpleMatch = line.match(/^([A-Za-z0-9_-]+)\s*=\s*"([^"]+)"/);
        if (simpleMatch) {
          const [, crateName, ver] = simpleMatch;
          expect(
            exactCargoPin.test(ver!),
            `${rel}: crate "${crateName}" must use exact '=' pin, got "${ver}"`
          ).toBe(true);
          if (rel === 'apps/desktop/src-tauri/Cargo.toml') {
            cargoVersions.set(crateName!, ver!.slice(1));
          }
          continue;
        }

        // Table version property (single-line or opening of multi-line): foo = { version = "=1.2.3", ...
        const tableMatch = line.match(/^([A-Za-z0-9_-]+)\s*=\s*\{[^}]*version\s*=\s*"([^"]+)"/);
        if (tableMatch) {
          const [, crateName, ver] = tableMatch;
          expect(
            exactCargoPin.test(ver!),
            `${rel}: crate "${crateName}" must use exact '=' pin, got "${ver}"`
          ).toBe(true);
          if (rel === 'apps/desktop/src-tauri/Cargo.toml') {
            cargoVersions.set(crateName!, ver!.slice(1));
          }
        }
      }
    }

    // Verify JS <-> Rust Tauri major.minor parity directly from pinned manifests
    const desktopPkg = JSON.parse(
      fs.readFileSync(path.join(repoRoot, 'apps/desktop/package.json'), 'utf8')
    ) as {
      dependencies: Record<string, string>;
      devDependencies: Record<string, string>;
    };
    const majorMinor = (v: string | undefined) => {
      expect(v, 'expected version string').toBeDefined();
      const parts = v!.split('.');
      return `${parts[0]}.${parts[1]}`;
    };

    const tauriRustMm = majorMinor(cargoVersions.get('tauri'));
    expect(majorMinor(desktopPkg.dependencies['@tauri-apps/api'])).toBe(tauriRustMm);
    expect(majorMinor(desktopPkg.devDependencies['@tauri-apps/cli'])).toBe(tauriRustMm);
    expect(majorMinor(desktopPkg.dependencies['@tauri-apps/plugin-opener'])).toBe(
      majorMinor(cargoVersions.get('tauri-plugin-opener'))
    );
    expect(majorMinor(desktopPkg.dependencies['@tauri-apps/plugin-dialog'])).toBe(
      majorMinor(cargoVersions.get('tauri-plugin-dialog'))
    );
  });

  it('prevents tests from binding hardcoded literal ports instead of ephemeral port 0', () => {
    const repoRoot = path.resolve(__dirname, '..');
    const trackedFiles = execSync('git ls-files', { encoding: 'utf8', cwd: repoRoot })
      .split('\n')
      .map((f: string) => f.trim())
      .filter(Boolean);

    const rustTestFiles = trackedFiles.filter(
      (f) => f.startsWith('apps/desktop/src-tauri/tests/') && f.endsWith('.rs')
    );
    const rustSrcFiles = trackedFiles.filter(
      (f) => f.startsWith('apps/desktop/src-tauri/src/') && f.endsWith('.rs')
    );
    const tsTestFiles = trackedFiles.filter(
      (f) =>
        (f.endsWith('.test.ts') || f.endsWith('.test.tsx')) && f !== 'tools/security-guard.test.ts'
    );

    const forbiddenBindingPatterns: Array<{ name: string; re: RegExp }> = [
      {
        name: 'TcpListener::bind with non-zero literal port',
        re: /TcpListener::bind\s*\(\s*"(?:127\.0\.0\.1|localhost|0\.0\.0\.0):[1-9]\d*"/,
      },
      {
        name: 'start_fixture_server_on_port with non-zero literal port',
        re: /start_fixture_server_on_port\s*\(\s*[1-9]\d*\s*\)/,
      },
      {
        name: 'dev_start_fixture_server() in tests (hardcodes 8080)',
        re: /\bdev_start_fixture_server\s*\(\s*\)/,
      },
      {
        name: 'Node .listen() / startDevServer with non-zero literal port',
        re: /(?:\.listen\s*\(\s*[1-9]\d*|startDevServer\s*\([^)]*port:\s*[1-9]\d*)/,
      },
    ];

    for (const rel of rustTestFiles) {
      const content = fs.readFileSync(path.join(repoRoot, rel), 'utf8');
      for (const { name, re } of forbiddenBindingPatterns) {
        expect(content, `${rel} matched forbidden literal port binding (${name})`).not.toMatch(re);
      }
    }

    for (const rel of rustSrcFiles) {
      const content = fs.readFileSync(path.join(repoRoot, rel), 'utf8');
      const testSectionIdx = content.indexOf('#[cfg(test)]');
      if (testSectionIdx === -1) continue;
      const testContent = content.slice(testSectionIdx);
      for (const { name, re } of forbiddenBindingPatterns) {
        expect(
          testContent,
          `${rel} #[cfg(test)] matched forbidden literal port binding (${name})`
        ).not.toMatch(re);
      }
    }

    for (const rel of tsTestFiles) {
      const content = fs.readFileSync(path.join(repoRoot, rel), 'utf8');
      for (const { name, re } of forbiddenBindingPatterns) {
        expect(content, `${rel} matched forbidden literal port binding (${name})`).not.toMatch(re);
      }
    }
  });

  it('verifies bundled OFL font SHA-256 checksums, per-family licenses, and THIRD_PARTY_NOTICES entries', () => {
    const repoRoot = path.resolve(__dirname, '..');
    const fontsDir = path.join(repoRoot, 'apps/desktop/src-tauri/resources/fonts');
    const sumsPath = path.join(fontsDir, 'SHA256SUMS.txt');
    const noticesPath = path.join(repoRoot, 'THIRD_PARTY_NOTICES.md');

    expect(fs.existsSync(sumsPath), 'SHA256SUMS.txt must exist').toBe(true);
    expect(fs.existsSync(noticesPath), 'THIRD_PARTY_NOTICES.md must exist').toBe(true);

    const notices = fs.readFileSync(noticesPath, 'utf8');
    const sumLines = fs
      .readFileSync(sumsPath, 'utf8')
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean);
    const sumMap = new Map<string, string>();
    for (const line of sumLines) {
      const m = line.match(/^([0-9a-f]{64})\s+(.+)$/);
      expect(m, `Invalid SHA256SUMS line: ${line}`).toBeTruthy();
      sumMap.set(m![2]!, m![1]!);
    }

    const families = [
      {
        family: 'Montserrat',
        fontFile: 'Montserrat-Bold.ttf',
        licenseFile: 'Montserrat-OFL.txt',
        copyrightSnippet: 'Copyright 2011 The Montserrat Project Authors',
        sourceUrl: 'https://github.com/JulietaUla/Montserrat',
        version: 'Version 9.000',
      },
      {
        family: 'Poppins',
        fontFile: 'Poppins-Bold.ttf',
        licenseFile: 'Poppins-OFL.txt',
        copyrightSnippet: 'Copyright 2020 The Poppins Project Authors',
        sourceUrl: 'https://github.com/itfoundry/Poppins',
        version: '4.004',
      },
      {
        family: 'Inter',
        fontFile: 'Inter-Bold.ttf',
        licenseFile: 'Inter-OFL.txt',
        copyrightSnippet: 'Copyright 2016 The Inter Project Authors',
        sourceUrl: 'https://github.com/rsms/inter',
        version: 'Version 4.001;git-66647c0bb',
      },
      {
        family: 'Anton',
        fontFile: 'Anton-Regular.ttf',
        licenseFile: 'Anton-OFL.txt',
        copyrightSnippet: 'Copyright 2020 The Anton Project Authors',
        sourceUrl: 'https://github.com/googlefonts/AntonFont',
        version: 'Version 2.116; ttfautohint (v1.8.3)',
      },
    ];

    const sha256Hex = (p: string) => createHash('sha256').update(fs.readFileSync(p)).digest('hex');

    expect(sumMap.size).toBe(families.length * 2);

    for (const f of families) {
      const fontPath = path.join(fontsDir, f.fontFile);
      const licPath = path.join(fontsDir, f.licenseFile);
      expect(fs.existsSync(fontPath), `Missing font file ${f.fontFile}`).toBe(true);
      expect(fs.existsSync(licPath), `Missing per-family license ${f.licenseFile}`).toBe(true);

      const fontHash = sha256Hex(fontPath);
      const licHash = sha256Hex(licPath);
      expect(sumMap.get(f.fontFile), `Checksum mismatch for ${f.fontFile}`).toBe(fontHash);
      expect(sumMap.get(f.licenseFile), `Checksum mismatch for ${f.licenseFile}`).toBe(licHash);

      const licText = fs.readFileSync(licPath, 'utf8');
      expect(licText).toContain(f.copyrightSnippet);
      expect(licText).toContain(f.sourceUrl);
      expect(licText).toContain(f.version);
      expect(licText).toContain(fontHash);
      expect(licText).toContain('SIL OPEN FONT LICENSE Version 1.1');

      expect(notices).toContain(f.family);
      expect(notices).toContain(f.fontFile);
      expect(notices).toContain(f.licenseFile);
      expect(notices).toContain(fontHash);
      expect(notices).toContain(f.sourceUrl);
    }
  });

  it('enforces the R0 rebrand guard (fails if old brand names appear outside historical/rename allowlist)', () => {
    const repoRoot = path.resolve(__dirname, '..');
    const trackedFiles = execSync('git ls-files', { encoding: 'utf8', cwd: repoRoot })
      .split('\n')
      .map((f: string) => f.trim())
      .filter(Boolean);

    const BANNED_PATTERNS: Array<{ label: string; re: RegExp }> = [
      { label: 'PascalCase product name', re: new RegExp('Clipper' + 'Helper') },
      { label: 'Spaced product name', re: new RegExp('Clipper' + ' Helper') },
      { label: 'Kebab slug', re: new RegExp('clipper' + '-helper') },
      { label: 'Snake slug', re: new RegExp('clipper' + '_helper') },
      { label: 'Env var prefix', re: new RegExp('\\bCLIPPER' + '_') },
      { label: 'Lowercase joined name', re: new RegExp('clipper' + 'helper', 'i') },
      { label: 'Old report ID prefix', re: /(?<![A-Za-z0-9_-])CH-(?=[A-Z0-9<]{2,})/ },
    ];

    const isAllowedFile = (rel: string): boolean => {
      if (rel === 'tools/security-guard.test.ts') return true;
      if (rel.startsWith('docs/benchmarks/')) return true;
      if (rel.startsWith('spikes/')) return true;
      return false;
    };

    const isAllowedRenameNoteLine = (rel: string, line: string): boolean => {
      if (line.includes('Written before the rename from')) return true;
      if (rel === 'docs/DESIGN.md' && /rename note|before the rename/i.test(line)) return true;
      if (
        rel === 'docs/runbooks/release.md' &&
        /Side-by-side|uninstall.*old|legacy|before upgrading/i.test(line)
      ) {
        return true;
      }
      if (
        rel === 'apps/desktop/src-tauri/installer/nsis-hooks.nsh' &&
        line.trimStart().startsWith(';')
      ) {
        return true;
      }
      return false;
    };

    const scanExtensions =
      /\.(ts|tsx|js|mjs|cjs|rs|toml|json|md|yml|yaml|txt|nsh|wsb|ps1|html|svg|sql)$/i;

    for (const rel of trackedFiles) {
      if (isAllowedFile(rel) || !scanExtensions.test(rel)) continue;
      const abs = path.join(repoRoot, rel);
      if (!fs.existsSync(abs)) continue;
      const raw = fs.readFileSync(abs, 'utf8');
      if (!BANNED_PATTERNS.some(({ re }) => re.test(raw))) continue;
      const lines = raw.split(/\r?\n/);
      lines.forEach((line, idx) => {
        if (isAllowedRenameNoteLine(rel, line)) return;
        for (const { label, re } of BANNED_PATTERNS) {
          expect(
            re.test(line),
            `Old brand name (${label}) found in ${rel}:${idx + 1}: ${line.trim()}`
          ).toBe(false);
        }
      });
    }

    // Also ensure docs/benchmarks markdown files carry the top historical rename note
    const benchDir = path.join(repoRoot, 'docs', 'benchmarks');
    for (const entry of fs.readdirSync(benchDir)) {
      if (!entry.endsWith('.md')) continue;
      const text = fs.readFileSync(path.join(benchDir, entry), 'utf8');
      expect(
        text.split(/\r?\n/).slice(0, 5).join('\n'),
        `docs/benchmarks/${entry} must carry the historical rename note near the top`
      ).toContain('Written before the rename');
    }

    // Also scan release frontend bundle & release binary if present
    const distAssetsDir = path.resolve(repoRoot, 'apps/desktop/dist/assets');
    if (fs.existsSync(distAssetsDir)) {
      for (const jsFile of fs.readdirSync(distAssetsDir).filter((f) => f.endsWith('.js'))) {
        const bundle = fs.readFileSync(path.join(distAssetsDir, jsFile), 'utf8');
        expect(bundle).not.toMatch(new RegExp('Clipper' + 'Helper'));
        expect(bundle).not.toContain('CH-1111');
      }
    }
    const releaseExePath = path.resolve(
      repoRoot,
      'apps/desktop/src-tauri/target/release/klypwise-desktop.exe'
    );
    if (fs.existsSync(releaseExePath)) {
      const str = fs.readFileSync(releaseExePath).toString('latin1');
      expect(str).not.toMatch(new RegExp('Clipper' + 'Helper(-Dev)?'));
      expect(str).not.toContain('clipper' + '-manifest-dev');
    }
  }, 30_000);
});
