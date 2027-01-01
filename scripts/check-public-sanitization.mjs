import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';

const root = path.resolve(import.meta.dirname, '..');
const skip = new Set(['.git', 'node_modules', 'dist', '.packaging', 'build', 'coverage', 'target']);
const textExtensions = new Set([
  '.md', '.mjs', '.cjs', '.js', '.ts', '.cts', '.mts', '.vue', '.json',
  '.yml', '.yaml', '.ps1', '.cpp', '.h', '.hpp', '.cmake', '.txt',
  '.rs', '.java', '.toml', '.gradle', '.xml', '.css', '.html'
]);
const violations = [];

// Byte-pinned, already-public upstream fixtures that contain published demo keys (not packaged).
const upstreamCryptoFixtures = new Set([
  '18bab373dfa67a4956f25f273fafb3e5b6b9fdf7bafb21acf0f6264b474900f5',
  '67f4f6b460db1ec7ef50585953ce826c5263ca91d72958490ef4702b4e154fe1'
]);

// SHA-256 digests of sensitive tokens/domains that must never appear in public sources (no plaintext PII stored here).
const blockedTokenHashes = new Set([
  'c0cb856f92a6a12cc9d4f9220e3514780d981920e0bb2b7ef8ea75d0b5a4d55c', // private repo slug
  '48914394987cc949d9d7e0d08a496f5bc38d1bc6c33c2999ef7d011035f092c8', // private test host 1
  '7cf6636fb446d5be8f605a9a23db0634e69a1f3641a506fd1dc20f24b7f82f4e'  // private test host 2
]);

function sha256Hex(value) {
  return createHash('sha256').update(value.toLowerCase()).digest('hex');
}

async function inspect(directory) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!skip.has(entry.name)) await inspect(path.join(directory, entry.name));
      continue;
    }
    const file = path.join(directory, entry.name);
    if (!textExtensions.has(path.extname(entry.name)) && !['LICENSE', 'README.md'].includes(entry.name)) continue;
    const rel = path.relative(root, file).replaceAll('\\', '/');
    const value = await readFile(file, 'utf8');

    if (
      /(?:[A-Za-z]:[\\/](?:Users[\\/](?!Public[\\/])[^\\/\s"'<>]+|workbuddy)[\\/]|\/Users\/(?!Shared\/)[^/\s"'<>]+\/)/i.test(value) &&
      rel !== 'scripts/check-public-sanitization.mjs'
    ) {
      violations.push(`${rel} contains a local personal path`);
    }

    if (/\bfree-new-desk-V\d+\.\d+\.\d+-(?:dev|[0-9a-f]{7,})\b/i.test(value) && rel !== 'scripts/check-public-sanitization.mjs') {
      violations.push(`${rel} contains a private dev workspace identifier`);
    }

    if (/\bcwe88108\/free-new-desk(?![-a-z0-9])/i.test(value) && rel !== 'scripts/check-public-sanitization.mjs') {
      violations.push(`${rel} contains a private repository reference`);
    }

    for (const match of value.matchAll(
      /(?:github_pat_[A-Za-z0-9_]{20,}|gh[pousr]_[A-Za-z0-9]{30,}|-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----)/g
    )) {
      const publicCryptoExample =
        match[0].startsWith('-----') &&
        rel.startsWith('tests/fixtures/drpy2/qist-3.9.52beta3/') &&
        upstreamCryptoFixtures.has(createHash('sha256').update(value).digest('hex'));
      if (!publicCryptoExample && !/SYNTHETIC|CANARY|EXAMPLE|TEST/.test(match[0])) {
        violations.push(`${rel} contains a possible credential`);
      }
    }

    for (const tokenMatch of value.matchAll(/[A-Za-z0-9._-]+(?:\.[A-Za-z]{2,}|\/[A-Za-z0-9._-]+)/g)) {
      if (blockedTokenHashes.has(sha256Hex(tokenMatch[0]))) {
        violations.push(`${rel} contains a blocked private reference`);
        break;
      }
    }
  }
}

const manifest = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8'));
if (manifest.private === true) violations.push('package.json still marks this package private');
const tauriConf = JSON.parse(await readFile(path.join(root, 'apps', 'desktop-tauri', 'tauri.conf.json'), 'utf8'));
if (tauriConf.identifier !== 'org.free-new-desk.desktop') {
  violations.push('apps/desktop-tauri/tauri.conf.json does not use the public application identifier');
}

await inspect(root);
if (violations.length) throw new Error(`Public sanitization failed:\n${violations.join('\n')}`);
console.log('Public sanitization passed.');
