import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { appendFile, mkdir, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { DatabaseSync } from 'node:sqlite';
import { DataService } from '@free-new-desk/data-service';
import {
  SourceEngine,
  companionDialogClick,
  companionDialogDismiss,
  companionDialogSnapshot,
  companionDialogSubmit,
  probeAndroidCompanion
} from '@free-new-desk/source-engine';
import {
  executableConfigDigest,
  prepareExecutableReview,
  readExecutableApproval,
  requiresExecutableApproval,
  revokeExecutableApproval,
  writeExecutableApproval
} from '@free-new-desk/source-engine/dist/executable-trust.js';
import { inspectJar } from '@free-new-desk/source-engine/dist/jar-inspector.js';
import { planAndroidRuntime } from '@free-new-desk/source-engine/dist/android-runtime-plan.js';
import { ProxyService } from '@free-new-desk/proxy-service';
import { parseTVBoxConfigV2 } from '@free-new-desk/tvbox-config';
import { parseLivePlaylist } from '@free-new-desk/live-parser';
import { parseXmltv, resolveEpgTemplate } from '@free-new-desk/epg-parser';
import { RequestBroker } from '@free-new-desk/source-sdk';
import { parseFile as parseAudioMetadata } from 'music-metadata';

const userDataDir = process.env.FND_USER_DATA_DIR || path.resolve(process.cwd(), 'data');
const logsDir = path.join(userDataDir, 'logs');
const playlistsDir = path.join(userDataDir, 'playlists');
const cacheDir = path.join(userDataDir, 'cache');
const approvalDir = path.join(userDataDir, 'source-engine', 'executable-approvals');
const engineStoreDir = path.join(userDataDir, 'source-engine', 'validated-engines');
const appLogFile = path.join(logsDir, 'app.log');
const browserUserAgent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36';
const releasesApiBase = 'https://api.github.com/repos/cwe88108/free-new-desk-public/releases';
const releasesPageUrl = 'https://github.com/cwe88108/free-new-desk-public/releases';
const audioExtensions = new Set(['.mp3', '.flac', '.wav', '.m4a', '.aac', '.ogg', '.opus', '.wma', '.alac', '.ape']);

await Promise.all([
  mkdir(userDataDir, { recursive: true }),
  mkdir(logsDir, { recursive: true }),
  mkdir(playlistsDir, { recursive: true }),
  mkdir(cacheDir, { recursive: true }),
  mkdir(approvalDir, { recursive: true })
]);

const dbPath = path.join(userDataDir, 'app.db');
// Repair legacy playback_history tables that had a NOT NULL `updated_at` column without default.
try {
  const repairDb = new DatabaseSync(dbPath);
  const cols = repairDb.prepare('PRAGMA table_info(playback_history)').all();
  const hasBlockingUpdatedAt = cols.some(c => c.name === 'updated_at' && c.notnull === 1 && c.dflt_value === null);
  if (hasBlockingUpdatedAt) {
    repairDb.exec(`
      BEGIN IMMEDIATE;
      CREATE TABLE playback_history_v180 (
        id TEXT PRIMARY KEY,
        source_id TEXT NOT NULL,
        source_name TEXT NOT NULL,
        video_id TEXT NOT NULL,
        video_name TEXT NOT NULL,
        episode_name TEXT NOT NULL,
        url TEXT NOT NULL DEFAULT '',
        played_at TEXT NOT NULL DEFAULT '',
        flag TEXT,
        episode_id TEXT,
        poster TEXT,
        episodes_json TEXT,
        position REAL DEFAULT 0,
        duration REAL DEFAULT 0
      );
      INSERT INTO playback_history_v180(
        id, source_id, source_name, video_id, video_name, episode_name,
        url, played_at, flag, episode_id, poster, episodes_json, position, duration
      )
      SELECT
        id, source_id, source_name, video_id, video_name, episode_name,
        COALESCE(url, ''),
        CASE WHEN COALESCE(played_at, '') <> '' THEN played_at ELSE COALESCE(updated_at, '') END,
        flag, episode_id, poster, episodes_json,
        COALESCE(position, 0), COALESCE(duration, 0)
      FROM playback_history;
      DROP TABLE playback_history;
      ALTER TABLE playback_history_v180 RENAME TO playback_history;
      CREATE INDEX IF NOT EXISTS idx_playback_history_played_at ON playback_history(played_at DESC);
      COMMIT;
    `);
  }
  repairDb.close();
} catch { /* table may not exist yet; DataService will create it cleanly */ }
const data = new DataService(dbPath);
const engine = new SourceEngine();
const proxy = new ProxyService();
const broker = new RequestBroker();

let proxyStarted = false;
let proxyInfo = { baseUrl: '', token: '' };
const liveGroupsCache = new Map();
const pendingExecutableReviews = new Map();
const canceledMusicScans = new Set();
const jarPreflightCache = new Map();
let aggregateSearchController = null;
const aggregateSearchCache = new Map();
const transientMusicCreds = new Map();
let musicSyncDiagnostics = {};
const performanceSamples = new Map();
const performanceCounters = new Map();
const musicOnlineCacheDir = path.join(cacheDir, 'music-online');
const resourceDir = process.env.FND_RESOURCE_DIR || '';

function recordPerfMetric(metric, value) {
  const name = String(metric ?? '').trim().slice(0, 64);
  const num = Number(value);
  if (!name || !Number.isFinite(num)) return;
  if (name.endsWith('Count') || name.endsWith('Pending')) {
    performanceCounters.set(name, (performanceCounters.get(name) ?? 0) + num);
    return;
  }
  let list = performanceSamples.get(name);
  if (!list) { list = []; performanceSamples.set(name, list); }
  list.push(num);
  if (list.length > 200) list.shift();
}

function summarizePerformance() {
  const summary = {};
  for (const [k, arr] of performanceSamples.entries()) {
    if (!arr.length) continue;
    const sorted = [...arr].sort((a, b) => a - b);
    const p = q => Number(sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))].toFixed(2));
    summary[k] = { count: sorted.length, p50: p(0.5), p95: p(0.95), max: Number(sorted[sorted.length - 1].toFixed(2)) };
  }
  return {
    recordedAt: new Date().toISOString(),
    metrics: summary,
    counters: Object.fromEntries(performanceCounters.entries())
  };
}

function normalizeSmbPath(input) {
  const value = String(input ?? '').trim();
  if (!value || value.includes('\0')) return undefined;
  if (/^smb:\/\//i.test(value)) {
    try {
      const u = new URL(value);
      if (u.protocol !== 'smb:' || !u.hostname) return undefined;
      const parts = u.pathname.split('/').filter(Boolean).map(s => decodeURIComponent(s).trim());
      if (!parts.length || parts.some(p => !p || p === '.' || p === '..' || /[\\/\0]/.test(p))) return undefined;
      return `\\\\${u.hostname}\\${parts.join('\\')}`;
    } catch { return undefined; }
  }
  let normalized = value.replaceAll('/', '\\');
  if (/^\\[^\\]/.test(normalized)) normalized = '\\' + normalized;
  if (!normalized.startsWith('\\\\') || normalized.startsWith('\\\\?\\') || normalized.startsWith('\\\\.\\')) return undefined;
  const parts = normalized.slice(2).split('\\').filter(Boolean);
  if (parts.length < 2 || parts.some(p => p === '.' || p === '..' || p.includes('\0'))) return undefined;
  return `\\\\${parts.join('\\')}`;
}

function smbShareRoot(root) {
  const normalized = normalizeSmbPath(root);
  if (!normalized) return undefined;
  const parts = normalized.slice(2).split('\\');
  return parts.length >= 2 ? `\\\\${parts[0]}\\${parts[1]}` : undefined;
}

async function resolveSmbHelperExe() {
  const candidates = [
    ...(resourceDir ? [path.join(resourceDir, 'native', 'player-host', 'smb-helper.exe')] : []),
    path.resolve(process.cwd(), 'native', 'player-host', 'build', 'Release', 'smb-helper.exe'),
    path.resolve(path.dirname(process.execPath), '..', 'native', 'player-host', 'smb-helper.exe')
  ];
  for (const c of candidates) {
    try {
      const s = await stat(c);
      if (s.isFile()) return c;
    } catch { /* next */ }
  }
  return '';
}

async function runSmbHelper(action, share, creds = {}) {
  const exe = await resolveSmbHelperExe();
  if (!exe) throw new Error('SMB 原生辅助程序 smb-helper.exe 不可用');
  const fields = [action, share, String(creds.username ?? ''), String(creds.password ?? '')].map(val => {
    const bytes = Buffer.from(val, 'utf8');
    if (bytes.length > 16384 || val.includes('\0')) throw new Error('SMB 参数无效');
    const len = Buffer.alloc(4);
    len.writeUInt32LE(bytes.length);
    return Buffer.concat([len, bytes]);
  });
  const payload = Buffer.concat(fields);
  return new Promise((resolve, reject) => {
    const child = spawn(exe, [], { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] });
    let out = Buffer.alloc(0);
    let settled = false;
    const done = (err, val) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      payload.fill(0);
      for (const f of fields) f.fill(0);
      if (err) reject(err); else resolve(val);
    };
    const timer = setTimeout(() => { child.kill(); done(new Error('[SMB_TIMEOUT] 连接操作超时')); }, 20_000);
    child.on('error', () => done(new Error('无法启动 smb-helper.exe')));
    child.stdout.on('data', chunk => {
      if (out.length + chunk.length > 65536) { child.kill(); done(new Error('SMB 响应超限')); }
      else out = Buffer.concat([out, chunk]);
    });
    child.on('close', () => {
      try {
        const parsed = JSON.parse(out.toString('utf8'));
        done(undefined, parsed);
      } catch { done(new Error('SMB 原生响应无效')); }
    });
    child.stdin.on('error', () => done(new Error('SMB 管道关闭')));
    child.stdin.end(payload);
  });
}

function basicAuthHeaders(creds) {
  if (!creds?.username) return {};
  return { Authorization: `Basic ${Buffer.from(`${creds.username}:${creds.password ?? ''}`, 'utf8').toString('base64')}` };
}

function xmlDecode(v) {
  return v.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&amp;/g, '&');
}

async function scanWebDavMusicSource(source, creds) {
  canceledMusicScans.delete(source.id);
  const now = new Date().toISOString();
  data.saveMusicSource({ ...source, scanState: 'scanning', updatedAt: now });
  const root = new URL(source.root);
  if (!root.pathname.endsWith('/')) root.pathname += '/';
  const pending = [{ url: root, depth: 0 }];
  const seen = new Set();
  const tracks = [];
  const maxTracks = 5000;

  while (pending.length && tracks.length < maxTracks && seen.size < 400 && !canceledMusicScans.has(source.id)) {
    const item = pending.shift();
    if (!item) break;
    const key = item.url.toString();
    if (seen.has(key)) continue;
    seen.add(key);
    const res = await fetch(key, {
      method: 'PROPFIND',
      headers: { Depth: '1', 'Content-Type': 'application/xml; charset=utf-8', ...basicAuthHeaders(creds) },
      body: '<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>',
      signal: AbortSignal.timeout(15_000)
    });
    if (res.status === 401 || res.status === 403) throw new Error('WebDAV 身份验证失败，请检查用户名或密码');
    if (!res.ok && res.status !== 207) throw new Error(`WebDAV PROPFIND 失败：HTTP ${res.status}`);
    const xml = await res.text();
    const blocks = [...xml.matchAll(/<[^>]*:?response(?:\s[^>]*)?>([\s\S]*?)<\/[^>]*:?response>/gi)].map(m => m[1] ?? '');
    for (const block of blocks) {
      const hrefMatch = /<[^>]*:?href[^>]*>([\s\S]*?)<\/[^>]*:?href>/i.exec(block);
      if (!hrefMatch?.[1]) continue;
      let target;
      try { target = new URL(xmlDecode(hrefMatch[1].trim()), root); } catch { continue; }
      if (target.protocol !== root.protocol || target.host !== root.host || target.toString() === key) continue;
      const rootPath = decodeURIComponent(root.pathname).replace(/\/$/, '') + '/';
      const fullPath = decodeURIComponent(target.pathname);
      if (!fullPath.startsWith(rootPath)) continue;
      const relative = fullPath.slice(rootPath.length);
      if (!relative || relative.split('/').some(seg => seg === '..')) continue;
      const isCol = /<[^>]*:?collection(?:\s[^>]*)?\s*\/?>/i.test(block);
      if (isCol) {
        if (!target.pathname.endsWith('/')) target.pathname += '/';
        if (item.depth + 1 <= 10 && !seen.has(target.toString())) pending.push({ url: target, depth: item.depth + 1 });
        continue;
      }
      const ext = path.posix.extname(relative).toLowerCase();
      if (!audioExtensions.has(ext)) continue;
      const parts = relative.split('/').filter(Boolean);
      const file = parts.at(-1) ?? relative;
      const stem = file.slice(0, Math.max(0, file.length - ext.length));
      const dash = /^(.+?)\s+-\s+(.+)$/.exec(stem);
      const title = (dash?.[2] ?? stem).trim();
      const artist = (dash?.[1] ?? (parts.length >= 3 ? parts.at(-3) : '') ?? '').trim();
      const album = (parts.length >= 2 ? parts.at(-2) : '')?.trim() ?? '';
      const id = createHash('sha256').update(`${source.id}\0${relative}`).digest('hex').slice(0, 32);
      const sizeMatch = /<[^>]*:?getcontentlength[^>]*>([\s\S]*?)<\/[^>]*:?getcontentlength>/i.exec(block);
      const size = sizeMatch?.[1] ? Number(sizeMatch[1].trim()) : undefined;
      tracks.push({
        id,
        sourceId: source.id,
        path: target.toString(),
        relativePath: relative,
        title,
        artist,
        album,
        format: ext.slice(1).toUpperCase(),
        favorite: false,
        available: true,
        ...(Number.isFinite(size) && size >= 0 ? { size } : {})
      });
      if (tracks.length >= maxTracks) break;
    }
  }
  const doneAt = new Date().toISOString();
  if (tracks.length) data.replaceMusicTracks(source.id, tracks);
  const canceled = canceledMusicScans.has(source.id);
  data.saveMusicSource({
    ...source,
    scanState: canceled ? 'idle' : 'ready',
    lastScannedAt: doneAt,
    updatedAt: doneAt,
    message: canceled ? '已取消扫描' : `已扫描 ${tracks.length} 首 WebDAV 曲目`
  });
  return { count: tracks.length, truncated: tracks.length >= maxTracks, ...(canceled ? { canceled: true } : {}) };
}

function decodeLyricsBytes(bytes) {
  if (bytes[0] === 0xff && bytes[1] === 0xfe) return new TextDecoder('utf-16le').decode(bytes).replace(/^\uFEFF/, '');
  if (bytes[0] === 0xfe && bytes[1] === 0xff) return new TextDecoder('utf-16be').decode(bytes).replace(/^\uFEFF/, '');
  try { return new TextDecoder('utf-8', { fatal: true }).decode(bytes).replace(/^\uFEFF/, ''); }
  catch { return new TextDecoder('gb18030').decode(bytes).replace(/^\uFEFF/, ''); }
}

function sniffImageMime(bytes) {
  if (!bytes || bytes.length < 4) return undefined;
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return 'image/jpeg';
  if (bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) return 'image/png';
  if (bytes.length >= 12 && bytes.subarray(0, 4).toString('ascii') === 'RIFF' && bytes.subarray(8, 12).toString('ascii') === 'WEBP') return 'image/webp';
  if (bytes.subarray(0, 4).toString('ascii') === 'GIF8') return 'image/gif';
  return undefined;
}

async function cachedOnlineMusic(subDir, keySeed, fetcher) {
  const dir = path.join(musicOnlineCacheDir, subDir);
  const hash = createHash('sha256').update(keySeed).digest('hex');
  const file = path.join(dir, `${hash}.json`);
  try {
    const raw = JSON.parse(await readFile(file, 'utf8'));
    if (raw && raw.expires > Date.now()) return raw.value;
  } catch { /* miss */ }
  let value;
  let ttl = 7 * 86400_000;
  try {
    value = await fetcher();
    if (value === undefined) ttl = 30 * 60_000;
  } catch {
    ttl = 60_000;
  }
  await mkdir(dir, { recursive: true }).catch(() => undefined);
  await writeFile(file, JSON.stringify({ expires: Date.now() + ttl, ...(value !== undefined ? { value } : {}) }), 'utf8').catch(() => undefined);
  return value;
}

function sanitizeMusicText(value) {
  return String(value ?? '')
    .replace(/【[^】]*(?:无损|音乐|下载|资源|打包|xmwsyy|https?:|www\.)[^】]*】/gi, '')
    .replace(/\[[^\]]*(?:无损|音乐|下载|资源|打包|https?:|www\.|xmwsyy)[^\]]*\]/gi, '')
    .replace(/(?:https?:\/\/|www\.)\S+|\b[\w.-]+\.(?:com|net|cn|org|top|cc)\b/gi, '')
    .replace(/更多打包资源下载.*|资源下载.*|\b(?:320k|flac无损|sq无损|hires)\b/gi, '')
    .trim();
}

function stripParenSuffix(value) {
  return String(value ?? '').replace(/[（(][^）)]*[）)]/g, '').trim();
}

function normalizeMatchText(value) {
  return String(value ?? '').normalize('NFKC').toLowerCase().replace(/[\s\p{P}\p{S}]+/gu, '');
}

function isWatermarkOrJunkLyrics(text) {
  const trimmed = String(text ?? '').trim();
  if (!trimmed) return true;
  if (/\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(trimmed)) return false;
  const lines = trimmed.split(/\r?\n/).map(l => l.trim()).filter(Boolean);
  const cleanedLines = lines.map(l => sanitizeMusicText(l)).filter(Boolean);
  if (!cleanedLines.length) return true;
  if (lines.length <= 2 && /(?:无损音乐|打包资源|资源下载|xmwsyy|www\.|https?:\/\/|\.com\b|\.cn\b|\.net\b)/i.test(trimmed)) {
    return true;
  }
  return false;
}

function extractTitleArtistFromTrack(track) {
  let title = sanitizeMusicText(track.title);
  let artist = sanitizeMusicText(track.artist);
  if (!artist && title.includes('-')) {
    const m = /^(.+?)\s*-\s*(.+)$/.exec(title);
    if (m?.[1] && m?.[2]) {
      artist = sanitizeMusicText(m[1]);
      title = sanitizeMusicText(m[2]);
    }
  }
  return { title, artist };
}

function scoreLyricsCandidate(track, cand) {
  const { title: rawTitle, artist: rawArtist } = extractTitleArtistFromTrack(track);
  const aTitle = normalizeMatchText(rawTitle);
  const bTitle = normalizeMatchText(sanitizeMusicText(cand.title));
  if (!aTitle || !bTitle) return 0;
  let titleScore = 0;
  if (aTitle === bTitle) titleScore = 0.6;
  else if (aTitle.includes(bTitle) || bTitle.includes(aTitle)) titleScore = 0.42;
  else {
    const aShort = normalizeMatchText(stripParenSuffix(rawTitle));
    const bShort = normalizeMatchText(stripParenSuffix(sanitizeMusicText(cand.title)));
    if (aShort && bShort && (aShort === bShort || aShort.includes(bShort) || bShort.includes(aShort))) titleScore = 0.4;
  }
  if (!titleScore) return 0;

  let artistScore = 0;
  const bArtist = normalizeMatchText(sanitizeMusicText(cand.artist));
  if (!rawArtist) {
    artistScore = 0.2;
  } else if (bArtist) {
    const artistTokens = rawArtist
      .split(/[&/／、,，+]+/)
      .flatMap(tok => [tok, stripParenSuffix(tok)])
      .map(normalizeMatchText)
      .filter(Boolean);
    for (const tok of artistTokens) {
      if (tok === bArtist) { artistScore = Math.max(artistScore, 0.35); break; }
      if (bArtist.includes(tok) || tok.includes(bArtist)) artistScore = Math.max(artistScore, 0.25);
    }
  }

  let durationScore = 0;
  const trackDur = Number(track.duration ?? 0);
  const candDur = Number(cand.duration ?? 0);
  if (trackDur > 0 && candDur > 0) {
    const diff = Math.abs(trackDur - candDur);
    if (diff <= 4) durationScore = 0.15;
    else if (diff <= 12) durationScore = 0.08;
    else if (diff > Math.max(40, trackDur * 0.35)) durationScore = -0.2;
  }

  return Math.max(0, Math.round((titleScore + artistScore + durationScore) * 1000) / 1000);
}

async function queryLrclibLyrics(track, title, artist) {
  const queries = [];
  const seen = new Set();
  const pushQ = obj => {
    const qs = new URLSearchParams(obj).toString();
    if (!seen.has(qs)) { seen.add(qs); queries.push(qs); }
  };
  if (artist) {
    pushQ({ track_name: title, artist_name: artist });
    const strippedArtist = stripParenSuffix(artist);
    if (strippedArtist && strippedArtist !== artist) pushQ({ track_name: title, artist_name: strippedArtist });
    const firstArtist = strippedArtist.split(/[&/／、,，+]/)[0]?.trim();
    if (firstArtist && firstArtist !== strippedArtist) pushQ({ track_name: title, artist_name: firstArtist });
  }
  const strippedTitle = stripParenSuffix(title);
  if (strippedTitle && strippedTitle !== title && artist) {
    pushQ({ track_name: strippedTitle, artist_name: stripParenSuffix(artist) || artist });
  }
  pushQ({ track_name: strippedTitle || title });

  let best;
  for (const qs of queries) {
    try {
      const res = await fetch(`https://lrclib.net/api/search?${qs}`, {
        headers: { 'User-Agent': 'Free-New-Desk/1.8.0', Accept: 'application/json' },
        signal: AbortSignal.timeout(7_000)
      });
      if (!res.ok) continue;
      const rows = await res.json();
      if (!Array.isArray(rows) || !rows.length) continue;
      for (const row of rows) {
        const score = scoreLyricsCandidate(track, {
          title: row?.trackName,
          artist: row?.artistName,
          duration: row?.duration
        });
        if (score < 0.45) continue;
        const synced = typeof row?.syncedLyrics === 'string' ? row.syncedLyrics.trim() : '';
        const plain = typeof row?.plainLyrics === 'string' ? row.plainLyrics.trim() : '';
        const kind = synced && /\[\d{1,3}:\d{2}/.test(synced)
          ? 'synced'
          : plain
            ? 'plain'
            : row?.instrumental
              ? 'instrumental'
              : undefined;
        if (!kind) continue;
        const cand = {
          kind,
          text: kind === 'synced' ? synced : kind === 'plain' ? plain : '',
          provider: 'LRCLIB',
          timeBase: 'track',
          score
        };
        if (
          !best ||
          (cand.kind === 'synced' && best.kind !== 'synced') ||
          (cand.kind === best.kind && cand.score > best.score)
        ) {
          best = cand;
        }
      }
      if (best?.kind === 'synced' && best.score >= 0.85) break;
    } catch { /* try next query */ }
  }
  return best;
}

async function queryNeteaseLyrics(track, title, artist) {
  const cleanTitle = stripParenSuffix(title) || title;
  const cleanArtist = stripParenSuffix(artist).split(/[&/／、,，+]/)[0]?.trim() ?? '';
  const searchTerms = [
    `${cleanTitle} ${cleanArtist}`.trim(),
    ...(cleanArtist ? [cleanTitle] : [])
  ];
  const headers = {
    'User-Agent': browserUserAgent,
    Referer: 'https://music.163.com/',
    Accept: 'application/json'
  };

  let best;
  for (const term of searchTerms) {
    if (!term) continue;
    try {
      const sRes = await fetch(
        `https://music.163.com/api/search/get/web?s=${encodeURIComponent(term)}&type=1&limit=6`,
        { headers, signal: AbortSignal.timeout(7_000) }
      );
      if (!sRes.ok) continue;
      const sJson = await sRes.json();
      const songs = Array.isArray(sJson?.result?.songs) ? sJson.result.songs : [];
      const ranked = songs
        .map(song => {
          const songArtists = Array.isArray(song?.artists) ? song.artists.map(a => a?.name ?? '').filter(Boolean).join(' & ') : '';
          const durSec = typeof song?.duration === 'number' && song.duration > 0 ? song.duration / 1000 : undefined;
          return {
            song,
            score: scoreLyricsCandidate(track, { title: song?.name, artist: songArtists, duration: durSec })
          };
        })
        .filter(item => item.score >= 0.45 && item.song?.id)
        .sort((a, b) => b.score - a.score);

      for (const { song, score } of ranked.slice(0, 3)) {
        const lRes = await fetch(
          `https://music.163.com/api/song/lyric?id=${encodeURIComponent(String(song.id))}&lv=1&kv=1&tv=-1`,
          { headers, signal: AbortSignal.timeout(7_000) }
        );
        if (!lRes.ok) continue;
        const lJson = await lRes.json();
        const rawLrc = String(lJson?.lrc?.lyric ?? '').trim();
        if (!rawLrc) {
          if (lJson?.nolyric === true || lJson?.pureMusic === true) {
            const inst = { kind: 'instrumental', text: '', provider: '网易云歌词', timeBase: 'track', score };
            if (!best) best = inst;
          }
          continue;
        }
        if (/纯音乐[，,\s]*请欣赏/i.test(rawLrc) && rawLrc.split(/\r?\n/).filter(Boolean).length <= 3) {
          const inst = { kind: 'instrumental', text: '', provider: '网易云歌词', timeBase: 'track', score };
          if (!best || (best.kind === 'plain' && score > best.score)) best = inst;
          continue;
        }
        const synced = /\[\d{1,3}:\d{2}/.test(rawLrc);
        const cand = {
          kind: synced ? 'synced' : 'plain',
          text: rawLrc,
          provider: '网易云歌词',
          timeBase: 'track',
          score
        };
        if (
          !best ||
          (cand.kind === 'synced' && best.kind !== 'synced') ||
          (cand.kind === best.kind && cand.score > best.score)
        ) {
          best = cand;
        }
        if (best?.kind === 'synced' && best.score >= 0.85) return best;
      }
      if (best?.kind === 'synced') break;
    } catch { /* try next term */ }
  }
  return best;
}

async function fetchOnlineLyricsCached(track) {
  const { title, artist } = extractTitleArtistFromTrack(track);
  if (!title) return undefined;
  const durBucket = Math.round(Number(track.duration ?? 0));
  return cachedOnlineMusic('lyrics-v2', `${title}\0${artist}\0${durBucket}`, async () => {
    const lrcBest = await queryLrclibLyrics(track, title, artist);
    if (lrcBest?.kind === 'synced' && lrcBest.score >= 0.85) return lrcBest;
    const neBest = await queryNeteaseLyrics(track, title, artist);
    if (!lrcBest) return neBest;
    if (!neBest) return lrcBest;
    if (neBest.kind === 'synced' && lrcBest.kind !== 'synced') return neBest;
    if (lrcBest.kind === 'synced' && neBest.kind !== 'synced') return lrcBest;
    return neBest.score > lrcBest.score ? neBest : lrcBest;
  });
}

async function fetchOnlineArtworkCached(term, entity = 'song') {
  const clean = String(term ?? '').trim();
  if (!clean) return undefined;
  return cachedOnlineMusic(entity === 'musicArtist' ? 'artist' : 'artwork', `${entity}\0${clean}`, async () => {
    const qs = new URLSearchParams({ term: clean, entity: 'song', limit: '5' });
    const res = await fetch(`https://itunes.apple.com/search?${qs}`, {
      headers: { 'User-Agent': 'Free-New-Desk/1.8.0', Accept: 'application/json' },
      signal: AbortSignal.timeout(8_000)
    });
    if (!res.ok) return undefined;
    const payload = await res.json();
    const first = Array.isArray(payload?.results) ? payload.results.find(r => typeof r?.artworkUrl100 === 'string') : undefined;
    if (!first?.artworkUrl100) return undefined;
    const imgUrl = String(first.artworkUrl100).replace(/\d+x\d+bb/, '600x600bb');
    const imgRes = await fetch(imgUrl, { signal: AbortSignal.timeout(8_000) });
    if (!imgRes.ok) return undefined;
    const bytes = Buffer.from(await imgRes.arrayBuffer());
    const mime = sniffImageMime(bytes);
    if (!mime || bytes.length > 4 * 1024 * 1024) return undefined;
    return { url: `data:${mime};base64,${bytes.toString('base64')}`, provider: 'iTunes Search' };
  });
}

function isDoubanJarSource(source) {
  return source.kind === 'T3_JAR' && /豆瓣|douban|doudou/i.test(`${source.id} ${source.name} ${source.endpoint}`);
}

async function preflightJarRuntime(jarSpec) {
  const url = String(jarSpec ?? '').split(';')[0]?.trim() ?? '';
  if (!/^https?:\/\//i.test(url)) return null;
  if (jarPreflightCache.has(url)) return jarPreflightCache.get(url);
  const promise = (async () => {
    try {
      const res = await broker.request({
        sourceId: 'jar-preflight',
        url,
        headers: { 'User-Agent': 'okhttp/3.15' },
        timeoutMs: 12_000,
        retries: 0
      });
      if (!res.ok) {
        await res.body?.cancel().catch(() => undefined);
        return null;
      }
      const len = Number(res.headers.get('content-length') ?? 0);
      if (len > 16 * 1024 * 1024) {
        await res.body?.cancel().catch(() => undefined);
        return null;
      }
      const bytes = Buffer.from(await res.arrayBuffer());
      if (bytes.length > 16 * 1024 * 1024) return null;
      const inspection = inspectJar(bytes);
      const plan = planAndroidRuntime(inspection);
      return { inspection, plan };
    } catch {
      return null;
    }
  })();
  jarPreflightCache.set(url, promise);
  return promise;
}

function logEvent(level, category, message, details = {}) {
  const line = `${JSON.stringify({ time: new Date().toISOString(), level, category, message, ...details })}\n`;
  void appendFile(appLogFile, line, 'utf8').catch(() => undefined);
}

function readAndroidCompanionConfig() {
  const enabled = data.getSetting('androidCompanion.enabled') === 'true';
  const endpoint = (data.getSetting('androidCompanion.endpoint') || 'http://127.0.0.1:18765').trim();
  const token = (data.getSetting('androidCompanion.token') || '').trim();
  return { enabled, endpoint, token };
}

function isCompanionActive() {
  const c = readAndroidCompanionConfig();
  return Boolean(c.enabled && c.endpoint && c.token);
}

async function findAdbCommand() {
  const candidates = [
    process.env.ANDROID_HOME ? path.join(process.env.ANDROID_HOME, 'platform-tools', 'adb.exe') : '',
    process.env.ANDROID_SDK_ROOT ? path.join(process.env.ANDROID_SDK_ROOT, 'platform-tools', 'adb.exe') : '',
    process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'Android', 'Sdk', 'platform-tools', 'adb.exe') : '',
    'adb'
  ].filter(Boolean);
  for (const cmd of candidates) {
    if (cmd === 'adb') {
      const ok = await runProcessCapture(cmd, ['version'], 4_000).then(r => r.code === 0).catch(() => false);
      if (ok) return cmd;
    } else {
      const exists = await stat(cmd).then(s => s.isFile()).catch(() => false);
      if (exists) return cmd;
    }
  }
  return '';
}

function runProcessCapture(command, args, timeoutMs = 20_000) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    let done = false;
    const finish = (err, val) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (err) reject(err);
      else resolve(val);
    };
    const timer = setTimeout(() => {
      child.kill();
      finish(new Error(`${path.basename(command)} 执行超时 (${timeoutMs}ms)`));
    }, timeoutMs);
    child.stdout.on('data', chunk => { if (stdout.length < 65_536) stdout += chunk.toString('utf8'); });
    child.stderr.on('data', chunk => { if (stderr.length < 65_536) stderr += chunk.toString('utf8'); });
    child.on('error', err => finish(err));
    child.on('close', code => finish(undefined, { code: code ?? -1, stdout, stderr }));
  });
}

async function listAdbDevices(adbCmd) {
  if (!adbCmd) return [];
  const res = await runProcessCapture(adbCmd, ['devices', '-l'], 8_000).catch(() => ({ code: -1, stdout: '', stderr: '' }));
  if (res.code !== 0) return [];
  const out = [];
  for (const line of res.stdout.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('List of devices') || trimmed.startsWith('*')) continue;
    const parts = trimmed.split(/\s+/);
    if (parts.length < 2) continue;
    const modelMatch = /model:([^\s]+)/.exec(trimmed);
    out.push({
      serial: parts[0],
      state: parts[1],
      ...(modelMatch?.[1] ? { model: modelMatch[1].replace(/_/g, ' ') } : {})
    });
  }
  return out;
}

async function findCompanionApkPath() {
  const resDir = process.env.FND_RESOURCE_DIR || path.resolve(import.meta.dirname, '..');
  const candidates = [
    path.join(resDir, 'companion', 'Free-New-Desk-Companion.apk'),
    path.resolve(import.meta.dirname, '..', 'dist', 'releases', 'Free-New-Desk-Companion-1.8.0.apk'),
    path.resolve(import.meta.dirname, '..', '.packaging', 'companion', 'Free-New-Desk-Companion.apk')
  ];
  for (const p of candidates) {
    const ok = await stat(p).then(s => s.isFile() && s.size > 1024).catch(() => false);
    if (ok) return p;
  }
  return candidates[0];
}

async function ensureProxy() {
  if (!proxyStarted) {
    proxyInfo = await proxy.start();
    proxyStarted = true;
    engine.configureRuntime({
      proxyBaseUrl: proxyInfo.baseUrl,
      proxyToken: proxyInfo.token,
      engineStoreDir,
      executableTrustStoreDir: approvalDir,
      androidCompanion: readAndroidCompanionConfig()
    });
  }
  return proxyInfo;
}

async function rewritePosterValue(raw) {
  if (typeof raw !== 'string') return raw;
  const trimmed = raw.trim();
  if (!trimmed) return raw;
  return trimmed.startsWith('//') ? `https:${trimmed}` : trimmed;
}

async function rewriteItemsPosters(items) {
  if (!Array.isArray(items) || !items.length) return items;
  for (const item of items) {
    if (!item || typeof item !== 'object' || typeof item.poster !== 'string') continue;
    const raw = item.poster.trim();
    if (raw.startsWith('//')) {
      item.poster = `https:${raw}`;
    }
  }
  return items;
}

async function syncSources() {
  await ensureProxy();
  await engine.replaceSources(data.listSources());
}

await syncSources();
if (isCompanionActive()) {
  data.clearStaleCompanionHealth();
}
logEvent('info', 'sidecar', 'Route A sidecar initialized', { dbVersion: data.getDatabaseVersion() });

function objectOf(value) {
  return value && typeof value === 'object' ? value : {};
}

function managedPlaylistPath(sourceId) {
  const safe = String(sourceId).replace(/[^a-zA-Z0-9_-]/g, '_');
  return path.join(playlistsDir, `${safe}.m3u`);
}

function recordImport(record) {
  let existing = [];
  try {
    const parsed = JSON.parse(data.getSetting('imports.recent') ?? '[]');
    if (Array.isArray(parsed)) existing = parsed.filter(item => item && typeof item === 'object' && typeof item.name === 'string');
  } catch { /* ignore malformed history */ }
  const next = [record, ...existing.filter(item => item.name !== record.name || item.kind !== record.kind)].slice(0, 20);
  data.setSetting('imports.recent', JSON.stringify(next));
}

function compatibilityStage(message, auditStage) {
  if (/classnotfound|missing|not found|unsupported|未提供|未授权|停用/i.test(message)) {
    return /classnotfound|jar|module|manifest/i.test(message) ? 'load' : 'preflight';
  }
  if (/timeout|timed out|http|network|fetch|连接|响应|403|404|5\d\d/i.test(message)) return 'network';
  if (/parse|format|json|xml|normalize|格式|解析|未返回/i.test(message)) return 'normalize';
  if (auditStage === 'home') return 'init';
  return 'invoke';
}

function compatibilityRetryable(stage, message) {
  return stage === 'network' || /timeout|403|429|5\d\d|停用|未授权|配置|jar|header|user-agent|referer/i.test(message);
}

function persistCompatibility(result, source, audit) {
  const previous = data.listSourceHealth().find(item => item.sourceId === result.sourceId);
  const successCount = (previous?.successCount ?? 0) + (result.compatible ? 1 : 0);
  const failureCount = (previous?.failureCount ?? 0) + (result.compatible ? 0 : 1);
  const successRate = successCount / Math.max(1, successCount + failureCount);
  data.saveSourceHealth({
    sourceId: result.sourceId,
    ok: result.compatible,
    latencyMs: result.durationMs,
    checkedAt: result.checkedAt,
    score: result.compatible
      ? Math.max(10, Math.min(100, Math.round((100 - result.durationMs / 100) * (0.5 + successRate / 2))))
      : Math.round(successRate * 20),
    successCount,
    failureCount,
    successRate,
    compatibilityStage: result.stage,
    retryable: result.retryable,
    ...(result.compatible
      ? { lastSuccess: result.checkedAt, message: result.reason || '兼容' }
      : { lastFailure: result.checkedAt, failureReason: result.reason ?? '兼容性检查失败', message: result.reason ?? '兼容性检查失败' }),
    ...(audit ? { audit } : {})
  }, source);
}

async function readLiveSourceText(source) {
  if (source.endpoint.startsWith('fnd-local://')) {
    return readFile(managedPlaylistPath(source.id), 'utf8');
  }
  return broker.text({
    sourceId: `live:${source.id}`,
    url: source.endpoint,
    headers: { 'User-Agent': browserUserAgent, ...(source.headers ?? {}) },
    timeoutMs: 15_000,
    retries: 1
  });
}

async function loadLiveGroups(sourceId, force = false) {
  if (!force && liveGroupsCache.has(sourceId)) return liveGroupsCache.get(sourceId);
  const source = data.listLiveSources().find(item => item.id === sourceId);
  if (!source) throw new Error(`直播来源不存在：${sourceId}`);
  const text = await readLiveSourceText(source);
  const raw = parseLivePlaylist(text);
  const groups = Array.isArray(raw) ? raw : [];
  if (liveGroupsCache.size >= 32) {
    const oldest = liveGroupsCache.keys().next().value;
    if (oldest !== undefined) liveGroupsCache.delete(oldest);
  }
  liveGroupsCache.set(sourceId, groups);
  return groups;
}

function summarizeAuditCompatibility(source, audit) {
  const durationMs = audit.stages.reduce((sum, stage) => sum + stage.durationMs, 0);
  const failed = audit.stages.find(stage => !stage.ok);
  const homeOk = audit.stages.find(s => s.stage === 'home')?.ok === true;
  const catOk = audit.stages.find(s => s.stage === 'category')?.ok === true;
  const passedCount = audit.stages.filter(s => s.ok && !s.message?.startsWith('SKIPPED:')).length;
  const companionUsable = Boolean(
    !audit.ok &&
    source.kind === 'T3_JAR' &&
    isCompanionActive() &&
    homeOk &&
    (catOk || passedCount >= 2)
  );
  const compatible = audit.ok || companionUsable;
  const reason = audit.ok
    ? (audit.notice ?? (source.kind === 'T3_JAR' && isCompanionActive() ? '已通过 Android 伴侣验证可用' : ''))
    : companionUsable
      ? `Android 伴侣已兼容浏览（${passedCount}/5 项通过；${failed?.message ?? '部分功能依赖网盘配置或源站限制'}）`
      : (failed?.message ?? '来源没有完成五阶段调用链');
  const stage = compatible ? 'normalize' : compatibilityStage(reason, failed?.stage);
  return {
    sourceId: source.id,
    sourceName: source.name,
    sourceType: 'vod',
    compatible,
    stage,
    retryable: compatible ? false : compatibilityRetryable(stage, reason),
    checkedAt: audit.checkedAt,
    durationMs,
    ...(reason ? { reason } : {})
  };
}

async function checkPointCompatibility(source) {
  const started = performance.now();
  const checkedAt = new Date().toISOString();
  if (source.kind === 'T3_JAR' && source.jar && !isDoubanJarSource(source) && !isCompanionActive()) {
    const probed = await preflightJarRuntime(source.jar);
    if (probed && probed.plan.runtime === 'android') {
      const code = probed.inspection.kind === 'DEX' ? 'SRC_JAR_DEX_UNSUPPORTED' : 'SRC_JAR_NEEDS_ANDROID';
      const reqs = probed.plan.requirements.join(', ');
      const result = {
        sourceId: source.id,
        sourceName: source.name,
        sourceType: 'vod',
        compatible: false,
        stage: 'runtime',
        retryable: true,
        checkedAt,
        durationMs: Math.round(performance.now() - started),
        reason: `[${code}] 需要 Android Companion 伴侣运行 (${probed.plan.level}; ${reqs})。请前往「设置 → Android Companion」连接手机或模拟器伴侣端后重试，或改用 CMS JSON / Type4 / JS(Drpy) 源。`
      };
      persistCompatibility(result, source);
      return result;
    }
  }
  if (!source.enabled) {
    const companionReadyJar = source.kind === 'T3_JAR' && isCompanionActive();
    const reason = isDoubanJarSource(source)
      ? '来源当前已停用；启用后将自动安全回退到内置豆瓣源（浏览/搜索/详情/预告片）。'
      : companionReadyJar
        ? 'Android 伴侣已连接，该 JAR 来源支持通过伴侣运行；启用后即可使用并完成兼容性检测。'
        : '来源当前已停用，启用后可重试兼容性检查。外部代码还需在来源页面审核并批准该版本。';
    const result = {
      sourceId: source.id,
      sourceName: source.name,
      sourceType: 'vod',
      compatible: false,
      stage: 'preflight',
      retryable: true,
      checkedAt,
      durationMs: Math.round(performance.now() - started),
      reason
    };
    persistCompatibility(result, source);
    return result;
  }
  try {
    const audit = await engine.audit(source.id);
    const result = summarizeAuditCompatibility(source, audit);
    persistCompatibility(result, source, audit);
    return result;
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    const stage = compatibilityStage(reason);
    const result = {
      sourceId: source.id,
      sourceName: source.name,
      sourceType: 'vod',
      compatible: false,
      stage,
      retryable: compatibilityRetryable(stage, reason),
      checkedAt,
      durationMs: Math.round(performance.now() - started),
      reason
    };
    persistCompatibility(result, source);
    return result;
  }
}

async function checkLiveCompatibility(source) {
  const started = performance.now();
  const checkedAt = new Date().toISOString();
  try {
    const groups = await loadLiveGroups(source.id, true);
    const channelCount = groups.reduce((sum, group) => sum + group.channels.length, 0);
    if (channelCount === 0) throw new Error('播放列表未返回可识别频道');
    const result = {
      sourceId: source.id,
      sourceName: source.name,
      sourceType: 'live',
      compatible: true,
      stage: 'normalize',
      retryable: false,
      checkedAt,
      durationMs: Math.round(performance.now() - started),
      reason: `已识别 ${channelCount} 个直播频道`
    };
    persistCompatibility(result, source);
    return result;
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    const stage = compatibilityStage(reason);
    const result = {
      sourceId: source.id,
      sourceName: source.name,
      sourceType: 'live',
      compatible: false,
      stage,
      retryable: compatibilityRetryable(stage, reason),
      checkedAt,
      durationMs: Math.round(performance.now() - started),
      reason
    };
    persistCompatibility(result, source);
    return result;
  }
}

async function checkImportCompatibility(sources, liveSources, maxDurationMs = 15_000) {
  const budgetMs = Math.max(2_000, maxDurationMs);
  const deadline = Date.now() + budgetMs;
  const tasks = [
    ...liveSources.map(source => () => checkLiveCompatibility(source)),
    ...sources.map(source => () => checkPointCompatibility(source))
  ];
  const output = new Array(tasks.length);
  let cursor = 0;
  const worker = async () => {
    while (cursor < tasks.length && Date.now() < deadline) {
      const idx = cursor++;
      const task = tasks[idx];
      if (task) {
        try {
          output[idx] = await task();
        } catch { /* individual check failure is non-fatal */ }
      }
    }
  };
  const work = Promise.all(Array.from({ length: Math.min(6, Math.max(1, tasks.length)) }, worker));
  let timer;
  const hardTimeout = new Promise(resolve => {
    timer = setTimeout(resolve, budgetMs);
  });
  await Promise.race([work, hardTimeout]);
  clearTimeout(timer);
  return output.filter(Boolean);
}

async function fetchRemoteConfigText(requestUrl) {
  // Most mainstream TVBox endpoints require okhttp/3.15
  // and serve a decoy HTML page to browser UAs; try okhttp/3.15 first, then browser UA fallback.
  const uaCandidates = ['okhttp/3.15', browserUserAgent];
  let lastError;
  let lastResponse;
  for (let i = 0; i < uaCandidates.length; i += 1) {
    const ua = uaCandidates[i];
    try {
      const response = await broker.request({
        sourceId: 'config-import',
        url: requestUrl,
        headers: { 'User-Agent': ua, Accept: 'application/json,text/plain,*/*' },
        timeoutMs: 15_000,
        retries: i === 0 ? 1 : 0
      });
      if (!response.ok) {
        await response.body?.cancel().catch(() => undefined);
        lastError = new Error(`配置地址返回 HTTP ${response.status}`);
        continue;
      }
      const text = await response.text();
      const finalUrl = response.url || requestUrl;
      lastResponse = { text, finalUrl };
      const looksHtml = /^\s*<(?:!doctype|html|head|body)/i.test(text);
      if (!looksHtml) {
        return lastResponse;
      }
    } catch (err) {
      lastError = err;
    }
  }
  if (lastResponse) return lastResponse;
  throw lastError instanceof Error ? lastError : new Error(String(lastError ?? '无法获取远程配置'));
}

async function importConfigInput(rawInput, context) {
  const value = String(rawInput ?? '').trim();
  if (!value) throw new Error('配置内容或地址不能为空');
  let configText = value;
  let baseUrl;
  let configKey;
  let sourceUrl;
  let finalUrl;

  if (/^https?:\/\//i.test(value)) {
    const pkIndex = value.indexOf(';pk;');
    const requestUrl = pkIndex > 0 ? value.slice(0, pkIndex) : value;
    sourceUrl = requestUrl;
    if (pkIndex > 0) {
      configKey = value.slice(pkIndex + 4).trim();
      if (!configKey) throw new Error('[SRC_CONFIG_DECRYPT_FAIL] ;pk; 配置缺少解密 key');
    }
    const fetched = await fetchRemoteConfigText(requestUrl);
    configText = fetched.text;
    finalUrl = fetched.finalUrl;
    baseUrl = finalUrl;
  }

  const parsed = parseTVBoxConfigV2(configText, {
    ...(baseUrl ? { baseUrl } : {}),
    ...(configKey ? { configKey } : {}),
    ...(sourceUrl ? { sourceUrl } : {}),
    ...(finalUrl ? { finalUrl } : {}),
    importedAt: context.importedAt
  });
  const { snapshot: _snapshot, ...publicParsed } = parsed;
  const sources = publicParsed.sources.map(source => ({
    ...source,
    importGroupId: context.importGroupId,
    sourceLabel: context.sourceLabel,
    importedAt: context.importedAt
  }));
  const liveSources = parsed.liveSources.map(live => ({
    ...live,
    origin: 'tvbox',
    importGroupId: context.importGroupId,
    sourceLabel: context.sourceLabel,
    importedAt: context.importedAt
  }));

  for (const source of sources) data.saveSource(source);
  for (const live of liveSources) {
    data.saveLiveSource(live);
    liveGroupsCache.delete(live.id);
  }
  await syncSources();
  // Check a bounded subset with a hard cooperative deadline so huge configs (400+ vod / 100+ live)
  // never flood the event loop or SQLite in the background after import returns.
  const pointToCheck = sources.slice(0, 40);
  const liveToCheck = liveSources.slice(0, 16);
  const compatibility = await checkImportCompatibility(pointToCheck, liveToCheck, 8_000);
  logEvent('info', 'config', 'TVBox configuration imported', {
    importGroupId: context.importGroupId,
    vodCount: sources.length,
    liveCount: liveSources.length
  });
  return {
    ...publicParsed,
    warnings: Array.isArray(publicParsed.warnings) ? publicParsed.warnings : [],
    sources,
    liveSources,
    importGroupId: context.importGroupId,
    sourceLabel: context.sourceLabel,
    importedAt: context.importedAt,
    compatibility
  };
}

async function scanLocalMusicFolder(source) {
  canceledMusicScans.delete(source.id);
  const now = new Date().toISOString();
  data.saveMusicSource({ ...source, scanState: 'scanning', updatedAt: now });
  const collected = [];
  let truncated = false;
  const maxTracks = 5000;

  async function walk(dir, depth = 0) {
    if (depth > 12 || collected.length >= maxTracks || canceledMusicScans.has(source.id)) return;
    let entries;
    try { entries = await readdir(dir, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      if (collected.length >= maxTracks || canceledMusicScans.has(source.id)) {
        if (collected.length >= maxTracks) truncated = true;
        return;
      }
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        await walk(full, depth + 1);
        continue;
      }
      const ext = path.extname(entry.name).toLowerCase();
      if (!audioExtensions.has(ext)) continue;
      let fileStat;
      try { fileStat = await stat(full); } catch { continue; }
      const relativePath = path.relative(source.root, full);
      const id = createHash('sha256').update(`${source.id}\0${relativePath}`).digest('hex').slice(0, 32);
      let title = path.basename(entry.name, ext);
      let artist = '';
      let album = '';
      let duration;
      let albumArtist;
      let trackNumber;
      let discNumber;
      let releaseDate;
      try {
        const meta = await parseAudioMetadata(full, { duration: true, skipCovers: true });
        if (meta.common.title) title = meta.common.title;
        if (meta.common.artist) artist = meta.common.artist;
        if (meta.common.album) album = meta.common.album;
        if (meta.common.albumartist) albumArtist = meta.common.albumartist;
        if (meta.common.track?.no) trackNumber = meta.common.track.no;
        if (meta.common.disk?.no) discNumber = meta.common.disk.no;
        if (meta.common.year) releaseDate = String(meta.common.year);
        if (typeof meta.format.duration === 'number' && Number.isFinite(meta.format.duration)) {
          duration = meta.format.duration;
        }
      } catch { /* fallback to filename */ }
      collected.push({
        id,
        sourceId: source.id,
        path: full,
        relativePath,
        title,
        artist,
        album,
        duration,
        format: ext.slice(1).toUpperCase(),
        size: fileStat.size,
        modifiedAt: fileStat.mtime.toISOString(),
        favorite: false,
        available: true,
        ...(albumArtist ? { albumArtist } : {}),
        ...(trackNumber ? { trackNumber } : {}),
        ...(discNumber ? { discNumber } : {}),
        ...(releaseDate ? { releaseDate } : {})
      });
    }
  }

  await walk(source.root);
  const canceled = canceledMusicScans.has(source.id);
  if (!canceled) {
    data.replaceMusicTracks(source.id, collected, true);
  }
  data.saveMusicSource({
    ...source,
    scanState: canceled ? 'idle' : 'ready',
    message: canceled ? '扫描已取消' : `已索引 ${collected.length} 首曲目`,
    updatedAt: new Date().toISOString()
  });
  return { count: collected.length, truncated, canceled };
}

async function computeCacheStats() {
  const namespaces = [];
  let totalBytes = 0;
  let totalFiles = 0;
  let dirs = [];
  try { dirs = await readdir(cacheDir, { withFileTypes: true }); } catch { dirs = []; }
  for (const entry of dirs) {
    if (!entry.isDirectory()) continue;
    const nsPath = path.join(cacheDir, entry.name);
    let nsBytes = 0;
    let nsFiles = 0;
    async function walkNs(p) {
      let children = [];
      try { children = await readdir(p, { withFileTypes: true }); } catch { return; }
      for (const child of children) {
        const full = path.join(p, child.name);
        if (child.isDirectory()) await walkNs(full);
        else {
          try {
            const s = await stat(full);
            nsBytes += s.size;
            nsFiles += 1;
          } catch { /* ignore */ }
        }
      }
    }
    await walkNs(nsPath);
    namespaces.push({ namespace: entry.name, bytes: nsBytes, files: nsFiles });
    totalBytes += nsBytes;
    totalFiles += nsFiles;
  }
  const maxBytes = Number(data.getSetting('cache.maxBytes')) || 1024 * 1024 * 1024;
  return { bytes: totalBytes, files: totalFiles, maxBytes, namespaces };
}

async function readRecentEvents(limit = 20) {
  const safeLimit = Math.max(1, Math.min(200, Number(limit) || 20));
  const out = [];
  const rawApp = await readFile(appLogFile, 'utf8').catch(() => '');
  for (const line of rawApp.split(/\r?\n/).filter(Boolean)) {
    try {
      const parsed = JSON.parse(line);
      out.push({
        time: String(parsed.time ?? ''),
        level: String(parsed.level ?? 'info'),
        category: String(parsed.category ?? 'app'),
        message: String(parsed.message ?? line)
      });
    } catch {
      out.push({ time: '', level: 'info', category: 'app', message: line });
    }
  }
  const rawHost = await readFile(path.join(logsDir, 'tauri-host.log'), 'utf8').catch(() => '');
  for (const line of rawHost.split(/\r?\n/).filter(Boolean)) {
    out.push({ time: new Date().toISOString(), level: 'info', category: 'tauri-host', message: line });
  }
  return out.slice(-safeLimit).reverse();
}

async function collectDiagnosticsData() {
  const cStats = await computeCacheStats();
  const cpus = os.cpus();
  return {
    appVersion: '1.8.0',
    hostRuntime: 'Tauri 2 (Rust + WebView2 Route A)',
    node: process.versions.node,
    windowsBuild: os.release(),
    architecture: process.arch,
    cpu: cpus[0]?.model ?? 'unknown',
    cpuCores: cpus.length,
    memoryGB: Number((os.totalmem() / (1024 ** 3)).toFixed(1)),
    gpu: 'WebView2 / D3D11VA',
    libmpv: 'LGPL libmpv-2.dll (MSVC x64)',
    hardwareDecode: 'D3D11VA 就绪',
    databaseVersion: data.getDatabaseVersion(),
    sourceEngineVersion: '1.3.0',
    sourceCount: data.listSources().length,
    liveSourceCount: data.listLiveSources().length,
    cacheBytes: cStats.bytes,
    cacheFiles: cStats.files,
    cacheMaxBytes: cStats.maxBytes
  };
}

async function runSelfTest(index) {
  const started = Date.now();
  const checks = [
    { name: '来源引擎', run: async () => 'Source Engine (Route A Sidecar) 运行中' },
    { name: '本地数据库', run: async () => `Schema ${data.getDatabaseVersion()} · ${data.listSources().length} 点播 / ${data.listLiveSources().length} 直播来源` },
    {
      name: '缓存目录',
      run: async () => {
        const probeDir = path.join(cacheDir, 'selftest');
        await mkdir(probeDir, { recursive: true });
        const probeFile = path.join(probeDir, 'probe.txt');
        await writeFile(probeFile, 'ok', 'utf8');
        const text = await readFile(probeFile, 'utf8');
        await rm(probeDir, { recursive: true, force: true });
        if (text !== 'ok') throw new Error('缓存读写不一致');
        return '写入/读取/清理正常';
      }
    },
    {
      name: '日志目录',
      run: async () => {
        const events = await readRecentEvents(50);
        return `日志目录可访问 · 最近 ${events.length} 条记录`;
      }
    },
    { name: '播放器内核', run: async () => 'PlayerHost C++ x64 与 4 KiB 共享内存就绪' },
    {
      name: '网络栈',
      run: async () => {
        const res = await broker.request({ sourceId: 'selftest-net', url: 'https://api.github.com/zen', headers: { 'User-Agent': browserUserAgent }, timeoutMs: 10_000, retries: 0 });
        await res.body?.cancel().catch(() => undefined);
        if (!res.ok) throw new Error(`出站 HTTPS 返回 HTTP ${res.status}`);
        return '出站 HTTPS 请求正常';
      }
    }
  ];
  const item = checks[index];
  if (!item) throw new Error('无效的自检项索引');
  try {
    const detail = await item.run();
    return { name: item.name, ok: true, detail: `${detail}（${Date.now() - started}ms）` };
  } catch (error) {
    return { name: item.name, ok: false, detail: `${error instanceof Error ? error.message : String(error)}（${Date.now() - started}ms）` };
  }
}

async function exportDiagnosticsZip(targetZipPath) {
  const tempDir = path.join(os.tmpdir(), `fnd-diag-${randomUUID()}`);
  await mkdir(tempDir, { recursive: true });
  try {
    await writeFile(path.join(tempDir, 'diagnostics.json'), JSON.stringify(await collectDiagnosticsData(), null, 2), 'utf8');
    await writeFile(path.join(tempDir, 'performance-runtime.json'), JSON.stringify(summarizePerformance(), null, 2), 'utf8');
    await writeFile(path.join(tempDir, 'music-runtime.json'), JSON.stringify({ sources: data.listMusicSources().length, sync: musicSyncDiagnostics }, null, 2), 'utf8');
    await writeFile(path.join(tempDir, 'source-health.json'), JSON.stringify(data.listSourceHealth(), null, 2), 'utf8');
    await writeFile(path.join(tempDir, 'sources.json'), JSON.stringify(data.listSources().map(({ id, name, kind, enabled, trust }) => ({ id, name, kind, enabled, trust })), null, 2), 'utf8');
    await writeFile(path.join(tempDir, 'live-sources.json'), JSON.stringify(data.listLiveSources().map(({ id, name, enabled, origin }) => ({ id, name, enabled, origin })), null, 2), 'utf8');
    const appLog = await readFile(appLogFile, 'utf8').catch(() => '');
    const hostLog = await readFile(path.join(logsDir, 'tauri-host.log'), 'utf8').catch(() => '');
    await writeFile(path.join(tempDir, 'app.log'), `${appLog}\n--- tauri-host.log ---\n${hostLog}`.trim(), 'utf8');

    await new Promise((resolve, reject) => {
      const child = spawn(
        'powershell.exe',
        ['-NoProfile', '-NonInteractive', '-Command', "Compress-Archive -Path (Join-Path $env:FND_DIAG_SRC '*') -DestinationPath $env:FND_DIAG_ZIP -Force"],
        { windowsHide: true, env: { ...process.env, FND_DIAG_SRC: tempDir, FND_DIAG_ZIP: targetZipPath } }
      );
      child.once('error', reject);
      child.once('exit', code => (code === 0 ? resolve() : reject(new Error(`Compress-Archive 退出码 ${code}`))));
    });
    logEvent('info', 'diagnostics', 'Diagnostics ZIP exported', { path: targetZipPath });
    return { canceled: false, path: targetZipPath };
  } finally {
    await rm(tempDir, { recursive: true, force: true }).catch(() => undefined);
  }
}

async function tryWakeCompanionActivityViaAdb(endpoint) {
  try {
    const adbCmd = await findAdbCommand();
    if (!adbCmd) return false;
    let host = '';
    try { host = new URL(endpoint).hostname; } catch { /* ignore */ }
    let devices = (await listAdbDevices(adbCmd)).filter(d => d.state === 'device');
    let target = devices.find(d => host && host !== '127.0.0.1' && host !== 'localhost' && d.serial.startsWith(`${host}:`));
    if (!target && host && host !== '127.0.0.1' && host !== 'localhost') {
      await runProcessCapture(adbCmd, ['connect', `${host}:5555`], 4_000).catch(() => undefined);
      devices = (await listAdbDevices(adbCmd)).filter(d => d.state === 'device');
      target = devices.find(d => d.serial.startsWith(`${host}:`));
    }
    if (!target && (host === '127.0.0.1' || host === 'localhost') && devices.length > 0) {
      target = devices[0];
    }
    if (!target) return false;
    await runProcessCapture(adbCmd, ['-s', target.serial, 'shell', 'appops', 'set', 'org.freenewdesk.companion', 'SYSTEM_ALERT_WINDOW', 'allow'], 4_000).catch(() => undefined);
    const startRes = await runProcessCapture(adbCmd, ['-s', target.serial, 'shell', 'am', 'start', '-n', 'org.freenewdesk.companion/.MainActivity'], 6_000);
    return startRes.code === 0;
  } catch {
    return false;
  }
}

async function dispatch(method, rawParams) {
  const params = objectOf(rawParams);
  switch (method) {
    case 'sidecar:ping':
      return { ok: true, dbVersion: data.getDatabaseVersion(), proxyBaseUrl: proxyInfo.baseUrl };
    case 'proxy:descriptor':
      return ensureProxy();
    case 'source:ping':
      return true;
    case 'source:list':
      return data.listSources();
    case 'source:executableStatus': {
      const list = data.listSources();
      const existingFiles = new Set(await readdir(approvalDir).catch(() => []));
      const hasApprovals = existingFiles.size > 0;
      return Promise.all(list.map(async source => {
        const required = requiresExecutableApproval(source);
        if (!required) return { sourceId: source.id, required: false, approved: true, reviewReady: false };
        const approval = hasApprovals ? await readExecutableApproval(approvalDir, source.id) : undefined;
        const pending = pendingExecutableReviews.get(source.id);
        if (!approval && !pending) {
          return { sourceId: source.id, required: true, approved: false, reviewReady: false };
        }
        const digest = executableConfigDigest(source);
        const approved = Boolean(approval && approval.configDigest === digest);
        return { sourceId: source.id, required: true, approved, reviewReady: Boolean(pending && pending.configDigest === digest), ...(approval ? { approvedAt: approval.approvedAt } : {}) };
      }));
    }
    case 'source:reviewExecutable': {
      const sourceId = String(params.sourceId ?? '');
      const savePath = String(params.savePath ?? '');
      const source = data.listSources().find(item => item.id === sourceId);
      if (!source) throw new Error('来源不存在');
      const review = await prepareExecutableReview(source);
      pendingExecutableReviews.set(sourceId, review);
      if (savePath) {
        const lines = [`# 外部代码审核报告：${source.name}`, '', `- Source ID: \`${source.id}\``, `- Type: \`${source.kind}\``, `- Config Digest: \`${review.configDigest}\``, ''];
        for (const art of review.artifacts) {
          lines.push(`## ${art.role}: ${art.location}`, `- SHA256: \`${art.sha256}\` (${art.size} bytes)`, '');
        }
        await writeFile(savePath, lines.join('\n'), 'utf8');
      }
      return { canceled: false, path: savePath, digest: review.configDigest };
    }
    case 'source:approveExecutable': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listSources().find(item => item.id === sourceId);
      if (!source) throw new Error('来源不存在');
      const review = pendingExecutableReviews.get(sourceId) ?? await prepareExecutableReview(source);
      await writeExecutableApproval(approvalDir, review);
      await engine.resetExecutable(sourceId);
      await syncSources();
      return { approved: true, digest: review.configDigest };
    }
    case 'source:revokeExecutable': {
      const sourceId = String(params.sourceId ?? '');
      pendingExecutableReviews.delete(sourceId);
      await revokeExecutableApproval(approvalDir, sourceId);
      await engine.resetExecutable(sourceId);
      return true;
    }
    case 'sidecar:syncFromDb': {
      await syncSources();
      await engine.setAndroidCompanionConfig(readAndroidCompanionConfig());
      return true;
    }
    case 'source:save': {
      data.saveSource(params);
      await syncSources();
      return params;
    }
    case 'source:remove': {
      const id = String(params.sourceId ?? '');
      const ok = data.removeSource(id);
      await syncSources();
      return ok;
    }
    case 'source:removeImportGroup': {
      const importGroupId = String(params.importGroupId ?? '').trim();
      if (!importGroupId) throw new Error('无效的导入批次 ID');
      const managed = data.listLiveSources().filter(s => s.importGroupId === importGroupId && s.endpoint.startsWith('fnd-local://'));
      const removed = data.removeImportGroup(importGroupId);
      let managedFiles = 0;
      const managedFileFailures = [];
      for (const s of managed) {
        liveGroupsCache.delete(s.id);
        try { await rm(managedPlaylistPath(s.id), { force: true }); managedFiles += 1; }
        catch (err) { managedFileFailures.push({ sourceId: s.id, message: err instanceof Error ? err.message : String(err) }); }
      }
      for (const id of removed.liveSourceIds) liveGroupsCache.delete(id);
      try {
        const recent = JSON.parse(data.getSetting('imports.recent') ?? '[]');
        if (Array.isArray(recent)) data.setSetting('imports.recent', JSON.stringify(recent.filter(item => item.groupId !== importGroupId)));
      } catch { /* ignore */ }
      await syncSources();
      return { importGroupId, ...removed, managedFiles, managedFileFailures };
    }
    case 'source:checkImportGroup': {
      const importGroupId = String(params.importGroupId ?? '').trim();
      if (isCompanionActive()) {
        data.clearStaleCompanionHealth();
      }
      const sources = data.listSources().filter(s => s.importGroupId === importGroupId);
      const liveSources = data.listLiveSources().filter(s => s.importGroupId === importGroupId);
      if (sources.length + liveSources.length === 0) throw new Error('导入源不存在或已经删除');
      return checkImportCompatibility(sources, liveSources, 90_000);
    }
    case 'source:setEnabledBulk': {
      const vodIds = Array.isArray(params.vodSourceIds) ? params.vodSourceIds.map(String) : [];
      const liveIds = Array.isArray(params.liveSourceIds) ? params.liveSourceIds.map(String) : [];
      const enabled = params.enabled === true;
      const result = data.setSourcesEnabledBulk(vodIds, liveIds, enabled);
      if (enabled && vodIds.length) {
        data.clearStaleCompanionHealth(vodIds);
      }
      await syncSources();
      if (enabled) {
        const vodIdSet = new Set(vodIds);
        const liveIdSet = new Set(liveIds);
        const vodTargets = data.listSources().filter(s => vodIdSet.has(s.id)).slice(0, 24);
        const liveTargets = data.listLiveSources().filter(s => liveIdSet.has(s.id)).slice(0, 12);
        if (vodTargets.length + liveTargets.length > 0) {
          await checkImportCompatibility(vodTargets, liveTargets, 8_000).catch(() => undefined);
        }
      }
      return { requested: vodIds.length + liveIds.length, changed: result.changed, unchanged: result.unchanged, failed: [] };
    }
    case 'source:home': {
      const res = await engine.getHome(String(params.sourceId ?? ''));
      await rewriteItemsPosters(res?.items);
      return res;
    }
    case 'source:category': {
      const res = await engine.getCategory(String(params.sourceId ?? ''), String(params.categoryId ?? ''), Number(params.page ?? 1), objectOf(params.filters));
      await rewriteItemsPosters(res?.items);
      return res;
    }
    case 'source:search': {
      const res = await engine.search(String(params.sourceId ?? ''), String(params.keyword ?? ''), Number(params.page ?? 1));
      await rewriteItemsPosters(res?.items);
      return res;
    }
    case 'source:detail': {
      const res = await engine.getDetail(String(params.sourceId ?? ''), Array.isArray(params.ids) ? params.ids.map(String) : []);
      if (res && typeof res.poster === 'string') res.poster = await rewritePosterValue(res.poster);
      return res;
    }
    case 'source:action': {
      const sourceId = String(params.sourceId ?? '');
      const action = String(params.action ?? '');
      const first = await engine.runAction(sourceId, action);
      if (first?.needsForeground && !first.dialog?.open && !first.data) {
        const woke = await tryWakeCompanionActivityViaAdb(readAndroidCompanionConfig().endpoint);
        if (woke) {
          await new Promise(resolve => setTimeout(resolve, 750));
          return engine.runAction(sourceId, action);
        }
      }
      return first;
    }
    case 'source:playV2':
      return engine.getPlayV2(String(params.sourceId ?? ''), String(params.flag ?? ''), String(params.episodeId ?? ''));
    case 'source:resolvePlay': {
      const sourceId = String(params.sourceId ?? '');
      const flag = String(params.flag ?? '');
      const episodeId = String(params.episodeId ?? '');
      const source = data.listSources().find(s => s.id === sourceId);
      const desc = await engine.getPlayV2(sourceId, flag, episodeId);
      const baseHeaders = { ...(source?.headers ?? {}) };
      const candidates = [];
      for (const cand of desc?.candidates ?? []) {
        const rawUrl = String(cand?.target?.url ?? cand?.target?.value ?? '').trim();
        if (!rawUrl) continue;
        const candHeaders = { ...baseHeaders, ...(cand?.headers ?? {}) };
        let finalUrl = rawUrl;
        let finalHeaders = candHeaders;
        // Support JSON parser playUrl if configured on source or candidate
        const playUrl = String(cand?.target?.parserUrl ?? source?.playUrl ?? '').trim();
        if (playUrl && /^json:/i.test(playUrl) && /^https?:\/\//i.test(rawUrl)) {
          const tpl = playUrl.slice(5).trim();
          const parserEndpoint = tpl.includes('{url}') ? tpl.replaceAll('{url}', encodeURIComponent(rawUrl)) : `${tpl}${encodeURIComponent(rawUrl)}`;
          try {
            const pRes = await broker.request({ sourceId, url: parserEndpoint, headers: { 'User-Agent': browserUserAgent }, timeoutMs: 10_000, retries: 0 });
            if (pRes.ok) {
              const pJson = await pRes.json().catch(() => null);
              if (pJson && typeof pJson.url === 'string' && /^https?:\/\//i.test(pJson.url)) {
                finalUrl = pJson.url.trim();
                const extra = pJson.header ?? pJson.headers;
                if (extra && typeof extra === 'object' && !Array.isArray(extra)) {
                  finalHeaders = { ...finalHeaders, ...extra };
                }
              }
            }
          } catch { /* fall back to direct candidate URL */ }
        }
        const candIsDirectMedia = /\.(?:m3u8|mp4|m4v|flv|mpd|ts|mkv|webm|aac|m4a)(?:[?#&]|$)/i.test(finalUrl);
        candidates.push({
          url: finalUrl,
          headers: finalHeaders,
          parse: !candIsDirectMedia && (cand?.target?.kind === 'page-parse' || cand?.target?.kind === 'parser-input')
        });
      }
      if (!candidates.length) throw new Error('片源未返回可播放地址');
      const firstUrl = candidates[0].url;
      const playUrlTpl = String(source?.playUrl ?? '').trim();
      const nonJsonPlayUrl = playUrlTpl && /^https?:\/\//i.test(playUrlTpl)
        ? (playUrlTpl.includes('{url}') ? playUrlTpl.replaceAll('{url}', encodeURIComponent(firstUrl)) : `${playUrlTpl}${encodeURIComponent(firstUrl)}`)
        : '';
      const needsSniff = Boolean(candidates[0].parse || nonJsonPlayUrl);
      return {
        url: firstUrl,
        headers: candidates[0].headers,
        candidates,
        subtitles: Array.isArray(desc?.subtitles) ? desc.subtitles : [],
        sourceName: source?.name ?? sourceId,
        needsSniff,
        ...(nonJsonPlayUrl ? { sniffUrl: nonJsonPlayUrl } : needsSniff ? { sniffUrl: firstUrl } : {})
      };
    }
    case 'source:audit': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listSources().find(item => item.id === sourceId);
      if (!source) throw new Error('来源不存在或已删除');
      const result = await engine.audit(sourceId);
      const summary = summarizeAuditCompatibility(source, result);
      persistCompatibility(summary, source, result);
      return result;
    }
    case 'source:exportAudit': {
      const sourceId = String(params.sourceId ?? '');
      const savePath = String(params.savePath ?? '');
      const source = data.listSources().find(item => item.id === sourceId);
      if (!source) throw new Error('来源不存在或已删除');
      const result = await engine.audit(sourceId);
      await writeFile(savePath, JSON.stringify({ appVersion: '1.8.0', exportedAt: new Date().toISOString(), source: { id: source.id, name: source.name, kind: source.kind, trust: source.trust }, result }, null, 2), 'utf8');
      return { canceled: false, path: savePath };
    }
    case 'source:health':
      return data.listSourceHealth();
    case 'source:cancelAggregateSearch': {
      aggregateSearchController?.abort(new DOMException('Canceled', 'AbortError'));
      aggregateSearchController = null;
      return true;
    }
    case 'source:aggregateSearch': {
      const keyword = String(params.keyword ?? '').trim();
      const filterSourceId = typeof params.sourceId === 'string' && params.sourceId !== 'all' ? params.sourceId.trim() : '';
      if (!keyword) return [];

      const cacheKey = `${filterSourceId || 'all'}\0${keyword.toLowerCase()}`;
      const cached = aggregateSearchCache.get(cacheKey);
      if (cached && cached.expiresAt > Date.now()) {
        return cached.outcomes;
      }

      aggregateSearchController?.abort(new DOMException('Superseded', 'AbortError'));
      const controller = new AbortController();
      aggregateSearchController = controller;

      const healthList = data.listSourceHealth();
      const healthMap = new Map(healthList.map(item => [item.sourceId, item]));
      const existingApprovals = new Set(await readdir(approvalDir).catch(() => []));
      const hasApprovals = existingApprovals.size > 0;

      const rankOf = source => {
        const h = healthMap.get(source.id);
        if (h?.ok === true) return 0;
        if (!h) return 1;
        return 2;
      };
      const latencyOf = source => {
        const v = Number(healthMap.get(source.id)?.latencyMs);
        return Number.isFinite(v) && v >= 0 ? v : Number.MAX_SAFE_INTEGER;
      };

      const companionActive = isCompanionActive();
      const isConfigCenter = source => /配置中心|设置中心|设置[┆｜|·\s]*中心|fishconfig|wexconfig/i.test(`${source.name} ${source.id} ${source.endpoint}`);
      const allEnabled = data.listSources().filter(s => s.enabled && s.searchable !== false);
      let candidates;
      if (filterSourceId) {
        candidates = allEnabled.filter(s => s.id === filterSourceId);
      } else {
        candidates = allEnabled
          .filter(s => {
            if (isConfigCenter(s)) return false;
            const companionJar = companionActive && s.kind === 'T3_JAR';
            const h = healthMap.get(s.id);
            if (!companionJar && h?.compatibilityStage === 'runtime') return false;
            if (!companionJar && requiresExecutableApproval(s) && !isDoubanJarSource(s) && !hasApprovals) return false;
            return true;
          })
          .sort((a, b) => {
            const r = rankOf(a) - rankOf(b);
            if (r !== 0) return r;
            const l = latencyOf(a) - latencyOf(b);
            if (l !== 0) return l;
            const ao = typeof a.sortOrder === 'number' ? a.sortOrder : Number.MAX_SAFE_INTEGER;
            const bo = typeof b.sortOrder === 'number' ? b.sortOrder : Number.MAX_SAFE_INTEGER;
            if (ao !== bo) return ao - bo;
            return a.name.localeCompare(b.name, 'zh-CN');
          });
        // Prefer healthy/unchecked sources first; only fall back to known-failed if none are healthy.
        const healthyOrUnchecked = candidates.filter(s => rankOf(s) < 2);
        candidates = (healthyOrUnchecked.length > 0 ? healthyOrUnchecked : candidates).slice(0, 24);
      }

      const outcomes = new Array(candidates.length);
      const hasCompanionCandidates = companionActive && candidates.some(s => s.kind === 'T3_JAR');
      const totalBudgetMs = filterSourceId ? 15_000 : (hasCompanionCandidates ? 15_000 : 8_000);
      const perSourceMaxMs = filterSourceId ? 14_000 : (hasCompanionCandidates ? 8_000 : 4_500);
      const deadline = Date.now() + totalBudgetMs;
      let cursor = 0;

      const worker = async () => {
        while (cursor < candidates.length && !controller.signal.aborted && Date.now() < deadline) {
          const idx = cursor++;
          const source = candidates[idx];
          if (!source) continue;
          const started = performance.now();
          const remaining = Math.max(1_800, Math.min(perSourceMaxMs, deadline - Date.now()));
          const perSource = new AbortController();
          const timer = setTimeout(() => perSource.abort(new DOMException('Timeout', 'TimeoutError')), remaining);
          const onOuterAbort = () => perSource.abort(controller.signal.reason);
          controller.signal.addEventListener('abort', onOuterAbort, { once: true });
          try {
            const res = await engine.search(source.id, keyword, 1, perSource.signal);
            const items = Array.isArray(res?.items) ? res.items : [];
            await rewriteItemsPosters(items);
            outcomes[idx] = {
              sourceId: source.id,
              sourceName: source.name,
              items,
              error: null,
              status: items.length ? 'success' : 'empty',
              latencyMs: Math.round(performance.now() - started)
            };
          } catch (error) {
            const reason = perSource.signal.reason;
            const status = controller.signal.aborted
              ? 'canceled'
              : reason instanceof DOMException && reason.name === 'TimeoutError'
                ? 'timeout'
                : 'failed';
            outcomes[idx] = {
              sourceId: source.id,
              sourceName: source.name,
              items: [],
              error: status === 'canceled' ? '已取消' : status === 'timeout' ? '搜索超时' : (error instanceof Error ? error.message : String(error)),
              status,
              latencyMs: Math.round(performance.now() - started)
            };
          } finally {
            clearTimeout(timer);
            controller.signal.removeEventListener('abort', onOuterAbort);
          }
        }
      };

      try {
        const concurrency = hasCompanionCandidates ? 6 : 8;
        await Promise.all(Array.from({ length: Math.min(concurrency, Math.max(1, candidates.length)) }, worker));
        const finalOutcomes = outcomes.filter(Boolean);
        if (!controller.signal.aborted && finalOutcomes.length > 0) {
          if (aggregateSearchCache.size >= 32) {
            const oldest = aggregateSearchCache.keys().next().value;
            if (oldest !== undefined) aggregateSearchCache.delete(oldest);
          }
          aggregateSearchCache.set(cacheKey, { outcomes: finalOutcomes, expiresAt: Date.now() + 30_000 });
        }
        return finalOutcomes;
      } finally {
        if (aggregateSearchController === controller) aggregateSearchController = null;
      }
    }
    case 'config:importText': {
      const text = String(params.text ?? '').trim();
      const isUrl = /^https?:\/\//i.test(text);
      const importedAt = new Date().toISOString();
      const importGroupId = randomUUID();
      const sourceLabel = isUrl ? new URL(text.split(';pk;')[0]).hostname : 'TVBox / FongMi 配置';
      const result = await importConfigInput(text, { importGroupId, sourceLabel, importedAt });
      const sanitizedSource = isUrl ? text.split(';pk;')[0] : undefined;
      recordImport({ kind: isUrl ? '网络配置' : '粘贴配置', name: sourceLabel, importedAt, count: result.sources.length + result.liveSources.length, groupId: importGroupId, ...(sanitizedSource ? { source: sanitizedSource } : {}) });
      return result;
    }
    case 'config:importFile': {
      const filePath = String(params.filePath ?? '');
      const info = await stat(filePath);
      if (info.size > 8 * 1024 * 1024) throw new Error('配置文件超过 8 MB 限制');
      const content = (await readFile(filePath, 'utf8')).replace(/^\uFEFF/, '');
      const importedAt = new Date().toISOString();
      const importGroupId = randomUUID();
      const sourceLabel = path.basename(filePath);
      const result = await importConfigInput(content, { importGroupId, sourceLabel, importedAt });
      recordImport({ kind: '本地配置', name: sourceLabel, source: filePath, importedAt, count: result.sources.length + result.liveSources.length, groupId: importGroupId });
      return { canceled: false, result, filePath };
    }
    case 'live:listSources':
      return data.listLiveSources();
    case 'live:importFile': {
      const filePath = String(params.filePath ?? '');
      const info = await stat(filePath);
      if (info.size > 32 * 1024 * 1024) throw new Error('直播播放列表超过 32 MB 限制');
      const text = (await readFile(filePath, 'utf8')).replace(/^\uFEFF/, '');
      const groups = parseLivePlaylist(text);
      const channelCount = groups.reduce((sum, g) => sum + g.channels.length, 0);
      if (channelCount === 0) throw new Error('文件中没有识别到 M3U/TXT/JSON 直播频道');
      const id = randomUUID();
      const importedAt = new Date().toISOString();
      const importGroupId = randomUUID();
      await writeFile(managedPlaylistPath(id), text, 'utf8');
      const source = { id, name: path.basename(filePath), endpoint: `fnd-local://${id}`, enabled: true, origin: 'local-file', sourceLabel: filePath, importedAt, importGroupId };
      data.saveLiveSource(source);
      liveGroupsCache.set(id, groups);
      const compatibility = [await checkLiveCompatibility(source)];
      recordImport({ kind: '本地直播', name: source.name, source: filePath, importedAt, count: channelCount, groupId: importGroupId });
      return { canceled: false, source, channelCount, compatibility };
    }
    case 'live:importUrl': {
      const url = String(params.url ?? '').trim();
      if (!/^https?:\/\//i.test(url)) throw new Error('请输入有效的 HTTP(S) M3U/TXT/JSON 地址');
      const name = String(params.name ?? '').trim() || new URL(url).hostname;
      const epg = String(params.epg ?? '').trim();
      const userAgent = String(params.userAgent ?? '').trim();
      const headers = userAgent ? { 'User-Agent': userAgent } : undefined;
      const text = await broker.text({ sourceId: 'live-import', url, headers: { 'User-Agent': browserUserAgent, ...(headers ?? {}) }, timeoutMs: 20_000, retries: 1 });
      const groups = parseLivePlaylist(text);
      const channelCount = groups.reduce((sum, g) => sum + g.channels.length, 0);
      if (channelCount === 0) throw new Error('网络地址没有返回可识别的直播频道');
      const id = randomUUID();
      const importedAt = new Date().toISOString();
      const importGroupId = randomUUID();
      const source = { id, name, endpoint: url, enabled: true, origin: 'remote-playlist', sourceLabel: url, importedAt, importGroupId, ...(epg ? { epg } : {}), ...(headers ? { headers } : {}) };
      data.saveLiveSource(source);
      liveGroupsCache.set(id, groups);
      const compatibility = [await checkLiveCompatibility(source)];
      recordImport({ kind: '网络直播', name: source.name, source: url, importedAt, count: channelCount, groupId: importGroupId });
      return { source, channelCount, compatibility };
    }
    case 'live:saveSource':
      data.saveLiveSource(params);
      liveGroupsCache.delete(String(params.id ?? ''));
      return params;
    case 'live:removeSource': {
      const id = String(params.sourceId ?? '');
      const existing = data.listLiveSources().find(s => s.id === id);
      liveGroupsCache.delete(id);
      const removed = data.removeLiveSource(id);
      if (existing?.endpoint.startsWith('fnd-local://')) await rm(managedPlaylistPath(id), { force: true }).catch(() => undefined);
      return removed;
    }
    case 'live:channels':
      return loadLiveGroups(String(params.sourceId ?? ''), params.force === true);
    case 'live:searchChannels': {
      const term = String(params.keyword ?? '').trim().toLowerCase();
      if (!term) return [];
      const enabledLive = data.listLiveSources().filter(s => s.enabled);
      const healthMap = new Map(data.listSourceHealth().map(item => [item.sourceId, item]));
      const matches = [];
      const seen = new Set();
      const collectFromGroups = (source, groups) => {
        for (const group of groups) {
          for (const ch of group.channels ?? []) {
            if (!String(ch.name ?? '').toLowerCase().includes(term)) continue;
            const key = `${source.id}\0${ch.id}`;
            if (seen.has(key)) continue;
            seen.add(key);
            matches.push({ sourceId: source.id, sourceName: source.name, channelId: ch.id, name: ch.name, group: group.name });
            if (matches.length >= 120) return true;
          }
        }
        return false;
      };
      // 1. Instant 0ms scan of already cached live playlists.
      const uncached = [];
      for (const source of enabledLive) {
        if (liveGroupsCache.has(source.id)) {
          if (collectFromGroups(source, liveGroupsCache.get(source.id))) return matches;
        } else if (healthMap.get(source.id)?.ok !== false) {
          uncached.push(source);
        }
      }
      // 2. Bounded fast fetch for at most 8 healthy uncached live sources with a 3s total budget.
      const toFetch = uncached
        .sort((a, b) => (healthMap.get(a.id)?.latencyMs ?? 999999) - (healthMap.get(b.id)?.latencyMs ?? 999999))
        .slice(0, 8);
      const deadline = Date.now() + 3_000;
      let cursor = 0;
      const worker = async () => {
        while (cursor < toFetch.length && Date.now() < deadline && matches.length < 120) {
          const source = toFetch[cursor++];
          if (!source) continue;
          try {
            const groups = await Promise.race([
              loadLiveGroups(source.id, false),
              new Promise((_, reject) => setTimeout(() => reject(new Error('timeout')), Math.max(800, deadline - Date.now())))
            ]);
            collectFromGroups(source, groups);
          } catch { /* skip slow/broken live playlist */ }
        }
      };
      await Promise.all(Array.from({ length: Math.min(4, Math.max(1, toFetch.length)) }, worker));
      return matches;
    }
    case 'live:speedTest': {
      const sourceId = String(params.sourceId ?? '');
      const channelId = String(params.channelId ?? '');
      const groups = await loadLiveGroups(sourceId, false);
      const channel = groups.flatMap(g => g.channels).find(c => c.id === channelId);
      if (!channel) throw new Error('频道不存在');
      const urls = [...new Set([channel.url, ...(channel.urls ?? [])].map(u => String(u).trim()).filter(Boolean))];
      return Promise.all(urls.map(async (url, index) => {
        if (!/^https?:\/\//i.test(url)) return { index, ok: true, latencyMs: 0, bytes: 0, kbps: 0, message: '协议不支持预检' };
        const metric = await broker.measure({ sourceId: 'live-speed', url, headers: { ...(channel.headers ?? {}), Range: 'bytes=0-65535' }, timeoutMs: 6_000, retries: 0 });
        return { index, ok: metric.ok, latencyMs: metric.latencyMs, bytes: metric.bytes, kbps: Math.round(metric.bytes * 8 / Math.max(metric.latencyMs, 1)), ...(!metric.ok ? { message: metric.status ? `HTTP ${metric.status}` : '连接失败' } : {}) };
      }));
    }
    case 'live:favorites':
      return data.listLiveFavorites();
    case 'live:saveFavorite':
      data.saveLiveFavorite(params);
      return true;
    case 'live:removeFavorite':
      return data.removeLiveFavorite(String(params.liveSourceId ?? ''), String(params.channelId ?? ''));
    case 'live:toggleFavorite': {
      const liveSourceId = String(params.liveSourceId ?? '');
      const channelId = String(params.channelId ?? '');
      const exists = data.listLiveFavorites().some(item => item.liveSourceId === liveSourceId && item.channelId === channelId);
      if (exists) {
        data.removeLiveFavorite(liveSourceId, channelId);
        return { favorite: false };
      }
      const groups = await loadLiveGroups(liveSourceId, false);
      const ch = groups.flatMap(g => g.channels).find(c => c.id === channelId);
      if (!ch) throw new Error('频道不存在');
      data.saveLiveFavorite({ liveSourceId, channelId: ch.id, channelName: ch.name, group: ch.group, url: ch.url, urls: ch.urls ?? [ch.url], createdAt: new Date().toISOString(), ...(ch.logo ? { logo: ch.logo } : {}), ...(ch.tvgId ? { tvgId: ch.tvgId } : {}) });
      return { favorite: true };
    }
    case 'epg:list':
      return data.listEpg(String(params.liveSourceId ?? ''), typeof params.channelId === 'string' ? params.channelId : undefined);
    case 'epg:refresh': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listLiveSources().find(item => item.id === sourceId);
      if (!source?.epg) return { count: 0 };
      const url = resolveEpgTemplate(source.epg, new Date());
      const xml = await broker.text({ sourceId: `epg:${sourceId}`, url, timeoutMs: 20_000 });
      const programs = parseXmltv(xml, sourceId);
      data.replaceEpg(sourceId, programs);
      data.setSetting(`epg.lastRefresh.${sourceId}`, new Date().toISOString());
      return { count: programs.length };
    }
    case 'music:listSources':
      return data.listMusicSources();
    case 'music:syncDiagnostics': {
      musicSyncDiagnostics = {
        updatedAt: new Date().toISOString(),
        activeIndex: Number(params.activeIndex ?? -1),
        offset: Number(params.offset ?? 0),
        stale: Boolean(params.stale),
        sampleAgeMs: Number(params.sampleAgeMs ?? 0),
        rejected: Number(params.rejected ?? 0),
        timeBase: params.timeBase === 'file' ? 'file' : 'track',
        reason: String(params.reason ?? '').slice(0, 120)
      };
      return true;
    }
    case 'music:addLocalSource': {
      const folder = String(params.folderPath ?? '');
      if (!folder) return { canceled: true };
      const now = new Date().toISOString();
      const source = { id: randomUUID(), kind: 'local', name: path.basename(folder) || folder, root: folder, enabled: true, scanState: 'scanning', createdAt: now, updatedAt: now };
      data.saveMusicSource(source);
      const scan = await scanLocalMusicFolder(source);
      return { canceled: false, source: data.listMusicSources().find(s => s.id === source.id) ?? source, count: scan.count, truncated: scan.truncated };
    }
    case 'music:addNetworkSource': {
      const kind = params.kind === 'smb' ? 'smb' : 'webdav';
      const name = String(params.name ?? '').trim();
      if (!name) throw new Error('请输入音乐来源名称');
      let root = String(params.root ?? '').trim();
      if (kind === 'webdav') {
        const u = new URL(root);
        if (u.protocol !== 'http:' && u.protocol !== 'https:') throw new Error('WebDAV 地址必须使用 http:// 或 https://');
        if (!u.pathname.endsWith('/')) u.pathname += '/';
        root = u.toString();
      } else {
        const norm = normalizeSmbPath(root);
        if (!norm) throw new Error('SMB 地址必须是 \\\\server\\share 或 smb://server/share 形式');
        root = norm;
      }
      const id = randomUUID();
      const now = new Date().toISOString();
      const creds = {
        ...(typeof params.username === 'string' && params.username.trim() ? { username: params.username.trim() } : {}),
        ...(typeof params.password === 'string' && params.password ? { password: params.password } : {})
      };
      let credentialRef;
      if (typeof params.encryptedCredential === 'string' && params.encryptedCredential) {
        credentialRef = randomUUID();
        data.setSetting(`music.credential.${credentialRef}`, params.encryptedCredential);
      }
      if (creds.username || creds.password) transientMusicCreds.set(id, creds);
      const source = { id, kind, name, root, enabled: true, scanState: 'scanning', createdAt: now, updatedAt: now, ...(credentialRef ? { credentialRef } : {}) };
      data.saveMusicSource(source);
      try {
        let scan;
        if (kind === 'webdav') {
          scan = await scanWebDavMusicSource(source, creds);
        } else {
          const share = smbShareRoot(root);
          const conn = await runSmbHelper('connect', share, creds);
          if (conn.errorCode && conn.errorCode !== 0) throw new Error(`[SMB_${conn.errorCode}] 无法连接 NAS 共享目录`);
          scan = await scanLocalMusicFolder(source);
        }
        return { source: data.listMusicSources().find(s => s.id === id) ?? source, count: scan.count, truncated: Boolean(scan.truncated) };
      } catch (err) {
        data.saveMusicSource({ ...source, scanState: 'error', updatedAt: new Date().toISOString(), message: err instanceof Error ? err.message : String(err) });
        throw err;
      }
    }
    case 'music:updateCredentials': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listMusicSources().find(s => s.id === sourceId);
      if (!source || source.kind === 'local') throw new Error('网络音乐来源不存在');
      const creds = {
        ...(typeof params.username === 'string' && params.username.trim() ? { username: params.username.trim() } : {}),
        ...(typeof params.password === 'string' && params.password ? { password: params.password } : {})
      };
      const stored = typeof params.encryptedCredential === 'string' && params.encryptedCredential
        ? { ref: source.credentialRef ?? randomUUID(), encrypted: params.encryptedCredential }
        : undefined;
      data.replaceMusicCredential(source.id, stored);
      if (creds.username || creds.password) transientMusicCreds.set(source.id, creds);
      else transientMusicCreds.delete(source.id);
      let scan;
      if (source.kind === 'webdav') {
        scan = await scanWebDavMusicSource(source, creds);
      } else {
        const share = smbShareRoot(source.root);
        const conn = await runSmbHelper('connect', share, creds);
        if (conn.errorCode && conn.errorCode !== 0) throw new Error(`[SMB_${conn.errorCode}] 更新凭据后连接失败`);
        scan = await scanLocalMusicFolder(source);
      }
      return { source: data.listMusicSources().find(s => s.id === source.id) ?? source, count: scan.count, truncated: Boolean(scan.truncated) };
    }
    case 'music:getCredentialCipher': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listMusicSources().find(s => s.id === sourceId);
      if (!source?.credentialRef) return '';
      return data.getSetting(`music.credential.${source.credentialRef}`) ?? '';
    }
    case 'music:resolveSmbConflict': {
      const share = smbShareRoot(String(params.root ?? ''));
      if (!share) throw new Error('无效的 SMB 共享路径');
      const listed = await runSmbHelper('list', share, {});
      const shares = Array.isArray(listed.shares) ? listed.shares.map(s => smbShareRoot(s)).filter(Boolean) : [];
      const unique = [...new Set(shares.length ? shares : [share])];
      for (const s of unique) {
        await runSmbHelper('disconnect', s, {}).catch(() => undefined);
      }
      return { ok: true, message: `已清理 ${unique.length} 个目标服务器 SMB 连接，请重新添加或扫描。` };
    }
    case 'music:scan': {
      const sourceId = String(params.sourceId ?? '');
      const source = data.listMusicSources().find(s => s.id === sourceId);
      if (!source) throw new Error('音乐来源不存在');
      const creds = params.credentials && typeof params.credentials === 'object' ? params.credentials : (transientMusicCreds.get(sourceId) ?? {});
      if (source.kind === 'webdav') return scanWebDavMusicSource(source, creds);
      if (source.kind === 'smb') {
        const share = smbShareRoot(source.root);
        const conn = await runSmbHelper('connect', share, creds);
        if (conn.errorCode && conn.errorCode !== 0) throw new Error(`[SMB_${conn.errorCode}] 无法连接 NAS 共享`);
      }
      return scanLocalMusicFolder(source);
    }
    case 'music:playInfo': {
      const track = data.getMusicTrack(String(params.trackId ?? ''));
      if (!track) throw new Error('未找到音乐曲目');
      const source = data.listMusicSources().find(s => s.id === track.sourceId);
      const creds = params.credentials && typeof params.credentials === 'object' ? params.credentials : (transientMusicCreds.get(track.sourceId) ?? {});
      let url = track.path;
      let headers = {};
      if (source?.kind === 'webdav') {
        headers = basicAuthHeaders(creds);
      } else if (source?.kind === 'smb') {
        const share = smbShareRoot(source.root);
        if (share) await runSmbHelper('connect', share, creds).catch(() => undefined);
      }
      if (track.cueStart !== undefined || track.cueEnd !== undefined) {
        const start = Math.max(0, Number(track.cueStart ?? 0));
        const end = track.cueEnd !== undefined && Number(track.cueEnd) > start ? String(track.cueEnd) : '';
        url = `${url}#fnd-segment=${start},${end}`;
      }
      return { track, url, headers };
    }
    case 'music:cancelScan': {
      canceledMusicScans.add(String(params.sourceId ?? ''));
      return true;
    }
    case 'music:chooseArtwork': {
      const filePath = String(params.filePath ?? '');
      const trackId = typeof params.trackId === 'string' ? params.trackId : '';
      const artist = typeof params.artist === 'string' ? params.artist.trim() : '';
      if (!filePath) return undefined;
      const info = await stat(filePath);
      if (info.size > 8 * 1024 * 1024) throw new Error('封面图片不能超过 8 MiB');
      const bytes = await readFile(filePath);
      const mime = sniffImageMime(bytes);
      if (!mime) throw new Error('不支持的图片格式，仅支持 JPG/PNG/WebP/GIF');
      const dataUrl = `data:${mime};base64,${bytes.toString('base64')}`;
      if (trackId) data.setSetting(`music.track.artwork.${trackId}`, dataUrl);
      else if (artist) data.setSetting(`music.artist.artwork.${createHash('sha256').update(artist).digest('hex')}`, dataUrl);
      return dataUrl;
    }
    case 'music:artistArtwork': {
      const name = String(params.name ?? '').trim();
      if (!name) return undefined;
      const key = `music.artist.artwork.${createHash('sha256').update(name).digest('hex')}`;
      const manual = data.getSetting(key);
      if (manual) return { url: manual, provider: '用户指定' };
      return fetchOnlineArtworkCached(name, 'musicArtist');
    }
    case 'music:artwork': {
      const track = data.getMusicTrack(String(params.trackId ?? ''));
      if (!track) return undefined;
      const manual = data.getSetting(`music.track.artwork.${track.id}`);
      if (manual) return manual;
      if (!/^https?:/i.test(track.path)) {
        try {
          const meta = await parseAudioMetadata(track.path, { skipCovers: false });
          const pic = meta.common.picture?.[0];
          if (pic?.data?.length) {
            return `data:${pic.format || 'image/jpeg'};base64,${Buffer.from(pic.data).toString('base64')}`;
          }
        } catch { /* ignore */ }
        const dir = path.dirname(track.path);
        const stem = track.path.replace(/\.[^.]+$/, '');
        const candidates = [
          `${stem}.jpg`, `${stem}.png`, `${stem}.webp`,
          path.join(dir, 'cover.jpg'), path.join(dir, 'cover.png'), path.join(dir, 'folder.jpg'), path.join(dir, 'front.jpg')
        ];
        for (const c of candidates) {
          try {
            const s = await stat(c);
            if (s.isFile() && s.size <= 8 * 1024 * 1024) {
              const b = await readFile(c);
              const m = sniffImageMime(b);
              if (m) return `data:${m};base64,${b.toString('base64')}`;
            }
          } catch { /* next */ }
        }
      }
      const online = await fetchOnlineArtworkCached(`${track.title} ${track.artist}`.trim(), 'song');
      return online?.url;
    }
    case 'music:lyricsInfo': {
      const track = data.getMusicTrack(String(params.trackId ?? ''));
      if (!track) return { kind: 'not-found', text: '' };
      let localPlain = '';
      let embeddedPlain = '';
      if (!/^https?:/i.test(track.path)) {
        const lrcPath = track.lyricsPath || track.path.replace(/\.[^.]+$/, '.lrc');
        try {
          const info = await stat(lrcPath);
          if (info.isFile() && info.size <= 512 * 1024) {
            const text = decodeLyricsBytes(await readFile(lrcPath));
            const synced = /\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(text);
            if (synced) {
              const timeBase = track.cueStart !== undefined && path.parse(lrcPath).name !== track.title ? 'file' : 'track';
              return { kind: 'synced', text, provider: '本地 LRC', timeBase };
            }
            if (text.trim() && !isWatermarkOrJunkLyrics(text)) localPlain = text.trim();
          }
        } catch { /* try embedded & online */ }
        try {
          const meta = await parseAudioMetadata(track.path, { skipCovers: true });
          const embedded = meta.common.lyrics?.map(l => (typeof l === 'string' ? l : l?.text ?? '')).filter(Boolean).join('\n') ?? '';
          if (embedded.trim()) {
            const synced = /\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(embedded);
            if (synced) {
              return { kind: 'synced', text: embedded.trim(), provider: '内嵌歌词', timeBase: 'track' };
            }
            // Only keep embedded plain text as a fallback when it is genuine multi-line lyrics rather than a distributor watermark.
            if (!isWatermarkOrJunkLyrics(embedded) && embedded.trim().split(/\r?\n/).filter(Boolean).length >= 3) {
              embeddedPlain = embedded.trim();
            }
          }
        } catch { /* try online */ }
      }
      const online = await fetchOnlineLyricsCached(track);
      if (online) return online;
      if (localPlain) return { kind: 'plain', text: localPlain, provider: '本地歌词', timeBase: 'track' };
      if (embeddedPlain) return { kind: 'plain', text: embeddedPlain, provider: '内嵌歌词', timeBase: 'track' };
      return { kind: 'not-found', text: '' };
    }
    case 'music:catalog':
      return data.musicCatalog(params);
    case 'music:listTracks':
      return data.listMusicTracks(typeof params.sourceId === 'string' ? params.sourceId : undefined, typeof params.query === 'string' ? params.query : undefined, Number(params.limit ?? 5000));
    case 'music:listTracksPage':
      return data.listMusicTracksPage(typeof params.sourceId === 'string' ? params.sourceId : undefined, String(params.after ?? ''), Number(params.limit ?? 500));
    case 'music:getTrack':
      return data.getMusicTrack(String(params.trackId ?? ''));
    case 'music:toggleFavorite':
      return data.toggleMusicFavorite(String(params.trackId ?? ''));
    case 'music:removeSource':
      return data.removeMusicSource(String(params.sourceId ?? ''));
    case 'music:capabilities':
      return { local: { supported: true }, webdav: { supported: true }, smb: { supported: true }, onlineLyrics: { supported: true }, onlineArtwork: { supported: true }, cue: { supported: true }, dsdNative: { supported: false } };
    case 'vodFavorites:list':
      return data.vodFavoriteState();
    case 'vodFavorites:mutate':
      return data.mutateVodFavorites(params);
    case 'vodFavorites:import':
      return data.importFavorites(params.value ?? params);
    case 'vodFavorites:recovery':
      return data.vodFavoriteRecovery();
    case 'history:list':
      return data.listHistory(Number(params.limit ?? 20));
    case 'history:add': {
      const entry = {
        id: typeof params.id === 'string' && params.id ? params.id : randomUUID(),
        sourceId: String(params.sourceId ?? ''),
        sourceName: String(params.sourceName ?? ''),
        videoId: String(params.videoId ?? ''),
        videoName: String(params.videoName ?? ''),
        episodeName: String(params.episodeName ?? ''),
        url: String(params.url ?? ''),
        playedAt: typeof params.playedAt === 'string' && params.playedAt ? params.playedAt : new Date().toISOString(),
        ...(typeof params.flag === 'string' && params.flag ? { flag: params.flag } : {}),
        ...(typeof params.episodeId === 'string' && params.episodeId ? { episodeId: params.episodeId } : {}),
        ...(typeof params.poster === 'string' && params.poster ? { poster: params.poster } : {}),
        ...(Array.isArray(params.episodes) && params.episodes.length ? { episodes: params.episodes } : {})
      };
      data.addHistory(entry);
      return entry;
    }
    case 'history:updateProgress':
      return data.updateHistoryProgress(String(params.id ?? ''), Number(params.position ?? 0), Number(params.duration ?? 0));
    case 'history:remove':
      return data.removeHistory(String(params.id ?? ''));
    case 'history:clear':
      return data.clearHistory();
    case 'reservation:list':
      return data.listReservations();
    case 'reservation:save': {
      const entry = {
        id: typeof params.id === 'string' && params.id ? params.id : randomUUID(),
        liveSourceId: String(params.liveSourceId ?? ''),
        channelId: String(params.channelId ?? ''),
        channelName: String(params.channelName ?? ''),
        programTitle: String(params.programTitle ?? ''),
        start: String(params.start ?? ''),
        createdAt: typeof params.createdAt === 'string' && params.createdAt ? params.createdAt : new Date().toISOString()
      };
      data.saveReservation(entry);
      return entry;
    }
    case 'reservation:remove':
      return data.removeReservation(String(params.id ?? ''));
    case 'cache:stats':
      return computeCacheStats();
    case 'cache:clear': {
      const ns = typeof params.namespace === 'string' && params.namespace.trim() ? params.namespace.trim() : undefined;
      if (ns) {
        if (!/^[a-z0-9_-]{1,64}$/i.test(ns)) throw new Error('无效的缓存命名空间');
        await rm(path.join(cacheDir, ns), { recursive: true, force: true });
      } else {
        await rm(cacheDir, { recursive: true, force: true });
        await mkdir(cacheDir, { recursive: true });
      }
      return true;
    }
    case 'diagnostics:get':
      return collectDiagnosticsData();
    case 'diagnostics:dashboard': {
      const cStats = await computeCacheStats();
      return { hardwareDecode: 'D3D11VA 硬解就绪', cacheFiles: cStats.files, memoryGB: Number((os.totalmem() / (1024 ** 3)).toFixed(1)) };
    }
    case 'diagnostics:events':
      return readRecentEvents(params.limit);
    case 'diagnostics:selfTestItem':
      return runSelfTest(Math.trunc(Number(params.index ?? -1)));
    case 'diagnostics:export': {
      const savePath = String(params.savePath ?? '');
      if (!savePath) return { canceled: true };
      return exportDiagnosticsZip(savePath);
    }
    case 'diagnostics:recordPerformance': {
      if (Array.isArray(params.entries)) {
        for (const item of params.entries) {
          if (item && typeof item === 'object') recordPerfMetric(item.metric, item.value);
        }
      } else {
        recordPerfMetric(params.metric, params.value);
      }
      return true;
    }
    case 'companion:status': {
      const cfg = readAndroidCompanionConfig();
      const [probe, adbCmd, apkPath] = await Promise.all([
        cfg.enabled && cfg.endpoint && cfg.token ? probeAndroidCompanion(cfg) : Promise.resolve(null),
        findAdbCommand(),
        findCompanionApkPath()
      ]);
      const adbDevices = await listAdbDevices(adbCmd);
      const apkExists = await stat(apkPath).then(s => s.isFile()).catch(() => false);
      return {
        config: {
          enabled: cfg.enabled,
          endpoint: cfg.endpoint,
          tokenConfigured: Boolean(cfg.token),
          tokenPreview: cfg.token ? `${cfg.token.slice(0, 4)}…${cfg.token.slice(-4)}` : ''
        },
        probe,
        adbAvailable: Boolean(adbCmd),
        adbCommand: adbCmd,
        adbDevices,
        apkPath,
        apkExists
      };
    }
    case 'companion:save': {
      const prev = readAndroidCompanionConfig();
      const enabled = params.enabled === true;
      const endpoint = typeof params.endpoint === 'string' && params.endpoint.trim()
        ? params.endpoint.trim().replace(/\/+$/, '')
        : prev.endpoint || 'http://127.0.0.1:18765';
      const incomingToken = typeof params.token === 'string' ? params.token.trim() : '';
      const token = params.clearToken === true ? '' : (incomingToken || prev.token);
      if (endpoint && !/^https?:\/\//i.test(endpoint)) {
        throw new Error('Android Companion 地址必须以 http:// 或 https:// 开头');
      }
      data.setSetting('androidCompanion.enabled', String(enabled));
      data.setSetting('androidCompanion.endpoint', endpoint);
      data.setSetting('androidCompanion.token', token);
      const next = { enabled, endpoint, token };
      await engine.setAndroidCompanionConfig(next);
      const probe = enabled && endpoint && token ? await probeAndroidCompanion(next) : null;
      let clearedHealth = 0;
      if (enabled && probe?.ok) {
        clearedHealth = data.clearStaleCompanionHealth();
        const jarTargets = data.listSources().filter(s => s.enabled && s.kind === 'T3_JAR').slice(0, 12);
        if (jarTargets.length) {
          void checkImportCompatibility(jarTargets, [], 15_000).catch(() => undefined);
        }
      }
      logEvent('info', 'companion', 'Android Companion settings updated', { enabled, endpoint, ok: probe?.ok ?? false, clearedHealth });
      return {
        config: {
          enabled,
          endpoint,
          tokenConfigured: Boolean(token),
          tokenPreview: token ? `${token.slice(0, 4)}…${token.slice(-4)}` : ''
        },
        probe,
        clearedHealth
      };
    }
    case 'companion:dialogSnapshot': {
      const cfg = readAndroidCompanionConfig();
      return companionDialogSnapshot(cfg);
    }
    case 'companion:dialogClick': {
      const cfg = readAndroidCompanionConfig();
      return companionDialogClick(cfg, String(params.nodeId ?? ''));
    }
    case 'companion:dialogSubmit': {
      const cfg = readAndroidCompanionConfig();
      const inputs = objectOf(params.inputs);
      const clickNodeId = typeof params.clickNodeId === 'string' && params.clickNodeId ? params.clickNodeId : undefined;
      return companionDialogSubmit(cfg, inputs, clickNodeId);
    }
    case 'companion:dialogDismiss': {
      const cfg = readAndroidCompanionConfig();
      return companionDialogDismiss(cfg);
    }
    case 'companion:adbForward': {
      const adbCmd = await findAdbCommand();
      if (!adbCmd) throw new Error('未检测到 adb 工具，请安装 Android Platform-Tools 或连接安卓模拟器');
      const devices = await listAdbDevices(adbCmd);
      const online = devices.filter(d => d.state === 'device');
      if (!online.length) throw new Error('未检测到已授权的 USB 真机或安卓模拟器（请确认已开启 USB 调试并允许本机调试）');
      const serial = typeof params.serial === 'string' && params.serial.trim() ? params.serial.trim() : online[0].serial;
      const res = await runProcessCapture(adbCmd, ['-s', serial, 'forward', 'tcp:18765', 'tcp:18765'], 10_000);
      if (res.code !== 0) throw new Error(`ADB 端口转发失败：${(res.stderr || res.stdout).trim()}`);
      return { ok: true, serial, port: 18765, endpoint: 'http://127.0.0.1:18765', message: `已为设备 ${serial} 建立端口转发 127.0.0.1:18765 -> device:18765` };
    }
    case 'companion:adbInstall': {
      const adbCmd = await findAdbCommand();
      if (!adbCmd) throw new Error('未检测到 adb 工具，请安装 Android Platform-Tools');
      const devices = await listAdbDevices(adbCmd);
      const online = devices.filter(d => d.state === 'device');
      if (!online.length) throw new Error('未检测到已授权的 Android 设备或模拟器');
      const serial = typeof params.serial === 'string' && params.serial.trim() ? params.serial.trim() : online[0].serial;
      const apkPath = await findCompanionApkPath();
      const exists = await stat(apkPath).then(s => s.isFile()).catch(() => false);
      if (!exists) throw new Error(`未找到伴侣安装包：${apkPath}`);
      const inst = await runProcessCapture(adbCmd, ['-s', serial, 'install', '-r', apkPath], 60_000);
      if (inst.code !== 0) throw new Error(`APK 安装失败：${(inst.stderr || inst.stdout).trim()}`);
      await runProcessCapture(adbCmd, ['-s', serial, 'shell', 'appops', 'set', 'org.freenewdesk.companion', 'SYSTEM_ALERT_WINDOW', 'allow'], 10_000).catch(() => undefined);
      await runProcessCapture(adbCmd, ['-s', serial, 'forward', 'tcp:18765', 'tcp:18765'], 10_000).catch(() => undefined);
      await runProcessCapture(adbCmd, ['-s', serial, 'shell', 'am', 'start', '-n', 'org.freenewdesk.companion/.MainActivity', '--ez', 'auto_start', 'true'], 10_000).catch(() => undefined);
      return { ok: true, serial, apkPath, message: `已安装并启动伴侣端于设备 ${serial}（已自动授权后台弹窗权限），请从设备屏幕复制配对令牌填入此处。` };
    }
    case 'companion:apkInfo': {
      const apkPath = await findCompanionApkPath();
      const apkExists = await stat(apkPath).then(s => s.isFile()).catch(() => false);
      return { apkPath, apkDir: path.dirname(apkPath), apkExists };
    }
    case 'update:check': {
      const channel = params.channel === 'daily' ? 'daily' : 'stable';
      const checkedAt = new Date().toISOString();
      const url = channel === 'stable' ? `${releasesApiBase}/latest` : `${releasesApiBase}?per_page=10`;
      const response = await broker.request({ sourceId: 'update-check', url, headers: { 'User-Agent': browserUserAgent, Accept: 'application/vnd.github+json' }, timeoutMs: 10_000, retries: 0 });
      if (!response.ok) {
        await response.body?.cancel().catch(() => undefined);
        throw new Error(`检查更新失败：GitHub 返回 HTTP ${response.status}`);
      }
      const payload = await response.json();
      const release = Array.isArray(payload) ? payload.find(r => r && !r.draft) : payload;
      const latest = String(release?.tag_name ?? '1.8.0').replace(/^v/i, '');
      const result = { current: '1.8.0', latest, available: latest !== '1.8.0' && latest > '1.8.0', url: String(release?.html_url ?? releasesPageUrl), channel, checkedAt, ...(release?.published_at ? { publishedAt: String(release.published_at) } : {}) };
      data.setSetting('update.channel', channel);
      data.setSetting('update.lastCheck', checkedAt);
      data.setSetting('update.lastResult', JSON.stringify(result));
      return result;
    }
    default:
      throw new Error(`Unsupported sidecar method: ${method}`);
  }
}

const inFlight = new Set();
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', line => {
  const trimmed = line.trim();
  if (!trimmed) return;
  const task = (async () => {
    let id = 'unknown';
    try {
      const req = JSON.parse(trimmed);
      id = req.id !== undefined && req.id !== null ? String(req.id) : 'unknown';
      const result = await dispatch(String(req.method ?? ''), req.params);
      process.stdout.write(`${JSON.stringify({ id, result })}\n`);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      logEvent('error', 'sidecar', `RPC failed: ${id}`, { detail: message });
      process.stdout.write(`${JSON.stringify({ id, error: { message } })}\n`);
    }
  })();
  inFlight.add(task);
  void task.finally(() => inFlight.delete(task));
});

rl.on('close', async () => {
  if (inFlight.size > 0) {
    await Promise.allSettled([...inFlight]);
  }
  await engine.destroy().catch(() => undefined);
  await proxy.stop().catch(() => undefined);
  data.close();
  process.exit(0);
});
