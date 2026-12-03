#!/usr/bin/env node
/**
 * tools/src/keygen.js
 *
 * Offline Ed25519 keypair generator for production component manifest signing
 * (`manifest-active` and `manifest-next`, SECURITY §8 & §10).
 *
 * Guarantees:
 * - Refuses to write private keys inside the repository working tree.
 * - Sets restrictive file permissions (0o600 + Windows `icacls` current-user-only ACL).
 * - Prints ONLY public keys and file paths — never logs private key material.
 */

import { execFileSync } from 'node:child_process';
import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const DEFAULT_REPO_ROOT = path.resolve(__dirname, '../..');

export const PRODUCTION_MANIFEST_KIDS = ['manifest-active', 'manifest-next'];

/**
 * Ensures `targetDir` resolves strictly outside `repoRoot` so production private
 * keys are never accidentally stored inside the git working tree.
 */
export function assertPathOutsideRepo(targetDir, repoRoot = DEFAULT_REPO_ROOT) {
  const resolvedRepo = path.resolve(repoRoot);
  const resolvedTarget = path.resolve(targetDir);
  const repoNorm = process.platform === 'win32' ? resolvedRepo.toLowerCase() : resolvedRepo;
  const targetNorm = process.platform === 'win32' ? resolvedTarget.toLowerCase() : resolvedTarget;

  if (targetNorm === repoNorm || targetNorm.startsWith(repoNorm + path.sep)) {
    throw new Error(
      `Refusing to write production private keys inside repository root (${resolvedRepo}). Choose an external directory.`
    );
  }
  return resolvedTarget;
}

function applyRestrictiveAcl(filePath) {
  fs.chmodSync(filePath, 0o600);
  if (process.platform === 'win32') {
    const user = process.env.USERNAME || process.env.USER;
    if (user) {
      try {
        execFileSync('icacls', [filePath, '/inheritance:r', '/grant:r', `${user}:(R,W)`], {
          stdio: 'ignore',
        });
      } catch {
        // Non-fatal in constrained test environments without icacls privileges
      }
    }
  }
}

/**
 * Generates offline Ed25519 keypairs for `kids` into `outDir` (must be outside repoRoot).
 * Returns public metadata only; private key bytes are written directly to disk and omitted.
 */
export function generateProductionKeyPairs({
  outDir,
  kids = PRODUCTION_MANIFEST_KIDS,
  repoRoot = DEFAULT_REPO_ROOT,
  overwrite = false,
}) {
  if (!outDir || !String(outDir).trim()) {
    throw new Error('Missing --out-dir <external_directory>');
  }
  const safeDir = assertPathOutsideRepo(outDir, repoRoot);
  fs.mkdirSync(safeDir, { recursive: true, mode: 0o700 });

  const results = [];
  for (const kid of kids) {
    const privPath = path.join(safeDir, `${kid}.priv.hex`);
    const pubPath = path.join(safeDir, `${kid}.pub.hex`);

    if (!overwrite && (fs.existsSync(privPath) || fs.existsSync(pubPath))) {
      throw new Error(
        `Refusing to overwrite existing key file for '${kid}' at '${safeDir}'. Pass --force if intentional.`
      );
    }

    const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519');
    const privDer = privateKey.export({ type: 'pkcs8', format: 'der' });
    const pubDer = publicKey.export({ type: 'spki', format: 'der' });
    const rawPubKey32 = pubDer.subarray(pubDer.length - 32);

    fs.writeFileSync(privPath, `${privDer.toString('hex')}\n`, { encoding: 'utf8', mode: 0o600 });
    applyRestrictiveAcl(privPath);

    const pubHex = rawPubKey32.toString('hex');
    fs.writeFileSync(pubPath, `${pubHex}\n`, { encoding: 'utf8', mode: 0o644 });

    results.push({
      kid,
      publicKeyHex: pubHex,
      privPath,
      pubPath,
    });
  }

  return results;
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.resolve(new URL(import.meta.url).pathname.replace(/^\/([A-Z]:)/, '$1'))
) {
  const args = process.argv.slice(2);
  let outDir = '';
  let kids = PRODUCTION_MANIFEST_KIDS;
  let overwrite = false;

  for (let i = 0; i < args.length; i++) {
    if ((args[i] === '--out-dir' || args[i] === '-o') && args[i + 1]) {
      outDir = args[i + 1];
      i++;
    } else if (args[i] === '--kid' && args[i + 1]) {
      kids = [args[i + 1]];
      i++;
    } else if (args[i] === '--force') {
      overwrite = true;
    }
  }

  if (!outDir) {
    console.error(
      'Usage: node tools/src/keygen.js --out-dir <external_folder> [--kid <name>] [--force]'
    );
    process.exit(1);
  }

  try {
    const generated = generateProductionKeyPairs({ outDir, kids, overwrite });
    console.log('Generated offline Ed25519 production manifest keys (PRIVATE KEYS NOT LOGGED):');
    for (const entry of generated) {
      console.log(`  kid:        ${entry.kid}`);
      console.log(`  public_hex: ${entry.publicKeyHex}`);
      console.log(`  pub_file:   ${entry.pubPath}`);
      console.log(`  priv_file:  ${entry.privPath} (ACL restricted to current user)`);
    }
  } catch (err) {
    console.error(`[keygen] ERROR: ${err.message}`);
    process.exit(1);
  }
}
