import type {
  CategoryResult,
  CompanionDialogSnapshot,
  DetailResult,
  HomeResult,
  PlaybackDescriptorV2,
  PlayResult,
  SearchResult,
  SourceActionResult,
  SourceAdapter,
  SourceConfig,
  SourceContext
} from '@free-new-desk/contracts';
import { parseJarSpec, resolveCspClassName } from './java-spider-adapter.js';
import {
  extractSpiderPlayUrls,
  normalizeSpiderCategory,
  normalizeSpiderDetail,
  normalizeSpiderHome,
  normalizeSpiderPlay,
  normalizeSpiderSearch
} from './result-normalizer.js';

export interface AndroidCompanionConfig {
  enabled: boolean;
  endpoint: string;
  token: string;
  timeoutMs?: number;
}

export interface AndroidCompanionProbeResult {
  ok: boolean;
  endpoint: string;
  latencyMs: number;
  protocol?: number;
  runtime?: string;
  apiLevel?: number;
  device?: string;
  abis?: string[];
  loadedJars?: number;
  activeSpiders?: number;
  error?: string;
}

function normalizeEndpoint(raw: string): string {
  const trimmed = String(raw ?? '').trim().replace(/\/+$/, '');
  if (!trimmed) return '';
  const url = new URL(/^https?:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`);
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new Error('Android Companion 地址必须使用 http:// 或 https://');
  }
  return url.toString().replace(/\/+$/, '');
}

async function companionRpc(
  config: AndroidCompanionConfig,
  payload: Record<string, unknown>,
  signal?: AbortSignal
): Promise<Record<string, unknown>> {
  const endpoint = normalizeEndpoint(config.endpoint);
  if (!endpoint) throw new Error('[ANDROID_COMPANION_UNCONFIGURED] 未配置 Android Companion 地址');
  const token = String(config.token ?? '').trim();
  if (!token) throw new Error('[ANDROID_COMPANION_UNCONFIGURED] 未配置 Android Companion 配对令牌');

  const timeoutMs = Math.max(5_000, Math.min(90_000, Number(config.timeoutMs ?? 45_000)));
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(new Error(`Android Companion 请求超时 (${timeoutMs}ms)`)), timeoutMs);
  const onAbort = () => controller.abort(signal?.reason ?? new DOMException('Aborted', 'AbortError'));
  signal?.addEventListener('abort', onAbort, { once: true });

  try {
    const res = await fetch(`${endpoint}/rpc`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json; charset=utf-8',
        Authorization: `Bearer ${token}`
      },
      body: JSON.stringify(payload),
      signal: controller.signal
    });
    if (res.status === 401) {
      throw new Error('[ANDROID_COMPANION_UNAUTHORIZED] 配对令牌无效，请在伴侣端复制最新令牌');
    }
    if (!res.ok) {
      throw new Error(`[ANDROID_COMPANION_HTTP_${res.status}] 伴侣端返回 HTTP ${res.status}`);
    }
    const json = (await res.json()) as Record<string, unknown>;
    if (json.ok === false) {
      throw new Error(`[ANDROID_COMPANION_EXEC_ERR] ${String(json.error ?? '伴侣端执行失败')}`);
    }
    return json;
  } catch (err) {
    if (err instanceof Error && /^\[ANDROID_COMPANION_/.test(err.message)) throw err;
    const detail = err instanceof Error ? err.message : String(err);
    throw new Error(`[ANDROID_COMPANION_UNREACHABLE] 无法连接 Android Companion (${endpoint})：${detail}`);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', onAbort);
  }
}

export async function probeAndroidCompanion(
  config: AndroidCompanionConfig,
  signal?: AbortSignal
): Promise<AndroidCompanionProbeResult> {
  const started = performance.now();
  let endpoint = '';
  try {
    endpoint = normalizeEndpoint(config.endpoint);
    const res = await companionRpc({ ...config, timeoutMs: Math.min(config.timeoutMs ?? 6_000, 8_000) }, { method: 'capabilities' }, signal);
    return {
      ok: true,
      endpoint,
      latencyMs: Math.round(performance.now() - started),
      ...(typeof res.protocol === 'number' ? { protocol: res.protocol } : {}),
      ...(typeof res.runtime === 'string' ? { runtime: res.runtime } : {}),
      ...(typeof res.apiLevel === 'number' ? { apiLevel: res.apiLevel } : {}),
      ...(typeof res.device === 'string' ? { device: res.device } : {}),
      ...(Array.isArray(res.abis) ? { abis: res.abis.map(String) } : {}),
      ...(typeof res.loadedJars === 'number' ? { loadedJars: res.loadedJars } : {}),
      ...(typeof res.activeSpiders === 'number' ? { activeSpiders: res.activeSpiders } : {})
    };
  } catch (err) {
    return {
      ok: false,
      endpoint: endpoint || String(config.endpoint ?? ''),
      latencyMs: Math.round(performance.now() - started),
      error: err instanceof Error ? err.message : String(err)
    };
  }
}

/**
 * Unwraps Spider-owned Android loopback multi-thread proxy URLs (such as Wex's Go proxy
 * `http://127.0.0.1:<port>/kaiser?url=https%3A%2F%2F...`) into their direct upstream media URL
 * so the desktop player can stream 4K files directly without bottlenecking through the TV box.
 */
export function unwrapLocalProxyDirectUrl(rawUrl: string): string | null {
  const value = String(rawUrl ?? '').trim();
  if (!/^https?:\/\/(?:127\.0\.0\.1|localhost):\d+\//i.test(value)) return null;
  try {
    const parsed = new URL(value);
    if (parsed.pathname === '/proxy') return null;
    const inner = parsed.searchParams.get('url')?.trim() ?? '';
    if (!/^https?:\/\//i.test(inner)) return null;
    const innerParsed = new URL(inner);
    if (innerParsed.hostname === '127.0.0.1' || innerParsed.hostname === 'localhost') return null;
    return innerParsed.toString();
  } catch {
    return null;
  }
}

export function rewriteCompanionProxyUrl(
  rawUrl: string,
  config: AndroidCompanionConfig,
  sourceId: string,
  formatHint = ''
): string {
  const value = String(rawUrl ?? '').trim();
  if (!value) return value;
  const endpoint = normalizeEndpoint(config.endpoint);
  if (!endpoint) return value;
  const token = String(config.token ?? '').trim();
  const extSuffix = /dash|mpd/i.test(formatHint)
    ? '/stream.mpd'
    : /mpegurl|m3u8/i.test(formatHint)
      ? '/stream.m3u8'
      : '';

  if (/^proxy:\/\//i.test(value)) {
    const query = value.slice('proxy://'.length).replace(/^\?/, '');
    const sep = query ? '&' : '';
    return `${endpoint}/proxy${extSuffix}?${query}${sep}_fnd_source=${encodeURIComponent(sourceId)}&_fnd_token=${encodeURIComponent(token)}`;
  }
  const localProxy = /^https?:\/\/(?:127\.0\.0\.1|localhost)(?::\d+)?\/proxy(?:\?(.*))?$/i.exec(value);
  if (localProxy) {
    const query = localProxy[1] ?? '';
    const sep = query ? '&' : '';
    return `${endpoint}/proxy${extSuffix}?${query}${sep}_fnd_source=${encodeURIComponent(sourceId)}&_fnd_token=${encodeURIComponent(token)}`;
  }
  // Forward Spider-owned local HTTP servers running on the Android device (e.g. http://127.0.0.1:2626/p/...).
  const localLoopback = /^https?:\/\/(?:127\.0\.0\.1|localhost):(\d+)(\/.*)?$/i.exec(value);
  if (localLoopback && Number(localLoopback[1]) > 0) {
    const port = localLoopback[1]!;
    const pathAndQuery = localLoopback[2] || '/';
    return `${endpoint}/local-forward${extSuffix}?_fnd_port=${encodeURIComponent(port)}&_fnd_path=${encodeURIComponent(pathAndQuery)}&_fnd_token=${encodeURIComponent(token)}`;
  }
  return value;
}

/**
 * Rewrites loopback config/proxy URLs inside spider JSON payloads (e.g. Wexconfig's
 * http://127.0.0.1:19988/config or proxy://...) to the Companion device's reachable LAN host.
 */
export function rewriteCompanionLanUrlsInPayload(
  rawText: string,
  config: AndroidCompanionConfig,
  sourceId: string
): string {
  if (!rawText) return rawText;
  const endpoint = normalizeEndpoint(config.endpoint);
  if (!endpoint) return rawText;
  let companionHost = '';
  try {
    companionHost = new URL(endpoint).hostname;
  } catch {
    return rawText;
  }
  let out = rawText;
  if (out.includes('proxy://')) {
    out = out.replace(/proxy:\/\/\??([^\s"'<>\\]+)/gi, (_m, q: string) =>
      rewriteCompanionProxyUrl(`proxy://${q}`, config, sourceId)
    );
  }
  if (companionHost && companionHost !== '127.0.0.1' && companionHost !== 'localhost') {
    out = out.replace(
      /(https?:\/\/)(?:127\.0\.0\.1|localhost)(:\d{2,5})/gi,
      (_m, scheme: string, port: string) => `${scheme}${companionHost}${port}`
    );
  }
  return out;
}

function parseDialogSnapshot(raw: unknown): CompanionDialogSnapshot | undefined {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined;
  const obj = raw as Record<string, unknown>;
  const open = obj.open === true;
  const title = typeof obj.title === 'string' ? obj.title : '';
  const subtitle = typeof obj.subtitle === 'string' && obj.subtitle ? obj.subtitle : undefined;
  const texts = Array.isArray(obj.texts) ? obj.texts.map(v => String(v ?? '')).filter(Boolean) : [];
  const items = Array.isArray(obj.items)
    ? obj.items
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object')
        .map(it => ({
          nodeId: String(it.nodeId ?? ''),
          title: String(it.title ?? ''),
          ...(typeof it.subtitle === 'string' && it.subtitle ? { subtitle: it.subtitle } : {}),
          ...(typeof it.enabled === 'boolean' ? { enabled: it.enabled } : {})
        }))
        .filter(it => Boolean(it.nodeId) && Boolean(it.title))
    : [];
  const inputs = Array.isArray(obj.inputs)
    ? obj.inputs
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object')
        .map(it => ({
          nodeId: String(it.nodeId ?? ''),
          ...(typeof it.hint === 'string' && it.hint ? { hint: it.hint } : {}),
          text: typeof it.text === 'string' ? it.text : '',
          ...(typeof it.multiline === 'boolean' ? { multiline: it.multiline } : {}),
          ...(typeof it.password === 'boolean' ? { password: it.password } : {})
        }))
        .filter(it => Boolean(it.nodeId))
    : [];
  const toggles = Array.isArray(obj.toggles)
    ? obj.toggles
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object')
        .map(it => ({
          nodeId: String(it.nodeId ?? ''),
          label: String(it.label ?? ''),
          checked: it.checked === true,
          ...(typeof it.enabled === 'boolean' ? { enabled: it.enabled } : {})
        }))
        .filter(it => Boolean(it.nodeId))
    : [];
  const buttons = Array.isArray(obj.buttons)
    ? obj.buttons
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object')
        .map(it => ({
          nodeId: String(it.nodeId ?? ''),
          text: String(it.text ?? ''),
          role: (it.role === 'positive' || it.role === 'negative' || it.role === 'neutral' ? it.role : 'normal') as 'positive' | 'negative' | 'neutral' | 'normal',
          ...(typeof it.enabled === 'boolean' ? { enabled: it.enabled } : {})
        }))
        .filter(it => Boolean(it.nodeId) && Boolean(it.text))
    : [];
  const images = Array.isArray(obj.images)
    ? obj.images
        .filter((it): it is Record<string, unknown> => Boolean(it) && typeof it === 'object' && typeof it.dataUrl === 'string' && it.dataUrl.startsWith('data:image/'))
        .map(it => ({
          dataUrl: String(it.dataUrl),
          ...(typeof it.width === 'number' ? { width: it.width } : {}),
          ...(typeof it.height === 'number' ? { height: it.height } : {})
        }))
    : [];
  return {
    open,
    title,
    ...(subtitle ? { subtitle } : {}),
    texts,
    items,
    inputs,
    toggles,
    buttons,
    ...(images.length ? { images } : {})
  };
}

export async function companionDialogSnapshot(config: AndroidCompanionConfig, signal?: AbortSignal): Promise<CompanionDialogSnapshot> {
  const res = await companionRpc({ ...config, timeoutMs: 10_000 }, { method: 'dialog/snapshot' }, signal);
  return parseDialogSnapshot(res.dialog) ?? { open: false, title: '', texts: [], items: [], inputs: [], toggles: [], buttons: [] };
}

export async function companionDialogClick(config: AndroidCompanionConfig, nodeId: string, signal?: AbortSignal): Promise<CompanionDialogSnapshot> {
  const res = await companionRpc({ ...config, timeoutMs: 12_000 }, { method: 'dialog/click', nodeId }, signal);
  return parseDialogSnapshot(res.dialog) ?? { open: false, title: '', texts: [], items: [], inputs: [], toggles: [], buttons: [] };
}

export async function companionDialogSubmit(
  config: AndroidCompanionConfig,
  inputs: Record<string, string>,
  clickNodeId?: string,
  signal?: AbortSignal
): Promise<CompanionDialogSnapshot> {
  const res = await companionRpc(
    { ...config, timeoutMs: 15_000 },
    { method: 'dialog/submit', inputs, ...(clickNodeId ? { clickNodeId } : {}) },
    signal
  );
  return parseDialogSnapshot(res.dialog) ?? { open: false, title: '', texts: [], items: [], inputs: [], toggles: [], buttons: [] };
}

export async function companionDialogDismiss(config: AndroidCompanionConfig, signal?: AbortSignal): Promise<CompanionDialogSnapshot> {
  const res = await companionRpc({ ...config, timeoutMs: 10_000 }, { method: 'dialog/dismiss' }, signal);
  return parseDialogSnapshot(res.dialog) ?? { open: false, title: '', texts: [], items: [], inputs: [], toggles: [], buttons: [] };
}

export class AndroidCompanionAdapter implements SourceAdapter {
  readonly #config: SourceConfig;
  readonly #companion: AndroidCompanionConfig;
  #initialized = false;

  constructor(config: SourceConfig, companion: AndroidCompanionConfig) {
    this.#config = config;
    this.#companion = companion;
  }

  #className(): string {
    const api = this.#config.endpoint.trim();
    if (/^csp_/i.test(api)) return resolveCspClassName(api);
    const ext = this.#config.ext ?? '';
    try {
      const parsed = JSON.parse(ext) as { class?: unknown };
      if (typeof parsed.class === 'string' && parsed.class.trim()) {
        return resolveCspClassName(parsed.class.trim());
      }
    } catch { /* ext may be plain string */ }
    if (ext.startsWith('class:')) return resolveCspClassName(ext.slice(6).trim());
    throw new Error('Android Companion JAR 来源缺少 csp_ClassName');
  }

  async init(_ctx: SourceContext, signal?: AbortSignal): Promise<void> {
    const jarSpec = parseJarSpec(this.#config.jar ?? '');
    const className = this.#className();
    await companionRpc(
      this.#companion,
      {
        method: 'spider/init',
        sourceId: this.#config.id,
        jarUrl: jarSpec.location,
        jarMd5: jarSpec.md5 ?? '',
        className,
        ext: typeof this.#config.ext === 'string' ? this.#config.ext : (this.#config.ext ? JSON.stringify(this.#config.ext) : ''),
        ...(this.#config.headers ? { headers: this.#config.headers } : {})
      },
      signal
    );
    this.#initialized = true;
  }

  async getHome(signal?: AbortSignal): Promise<HomeResult> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/home', sourceId: this.#config.id, filter: true },
      signal
    );
    return normalizeSpiderHome(rewriteCompanionLanUrlsInPayload(String(res.data ?? '{}'), this.#companion, this.#config.id));
  }

  async getCategory(
    categoryId: string,
    page = 1,
    filters: Record<string, string> = {},
    signal?: AbortSignal
  ): Promise<CategoryResult> {
    const res = await companionRpc(
      this.#companion,
      {
        method: 'spider/category',
        sourceId: this.#config.id,
        tid: categoryId,
        pg: String(page),
        filter: true,
        extend: filters
      },
      signal
    );
    return normalizeSpiderCategory(rewriteCompanionLanUrlsInPayload(String(res.data ?? '{}'), this.#companion, this.#config.id), page);
  }

  async #fetchRawDetail(ids: string[], signal?: AbortSignal): Promise<{ text: string; list: Array<Record<string, unknown>> }> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/detail', sourceId: this.#config.id, ids },
      signal
    );
    const text = rewriteCompanionLanUrlsInPayload(String(res.data ?? '{}'), this.#companion, this.#config.id);
    try {
      const parsed = JSON.parse(text) as { list?: unknown };
      const list = Array.isArray(parsed?.list)
        ? parsed.list.filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === 'object' && !Array.isArray(item))
        : [];
      return { text, list };
    } catch {
      return { text, list: [] };
    }
  }

  static #scoreFolderGroup(item: Record<string, unknown>): number {
    const label = `${String(item.vod_name ?? '')} ${String(item.name ?? '')}`.toLowerCase();
    if (/磁力|magnet|bt|种子|电驴/.test(label)) return -1;
    if (/夸克|quark/.test(label)) return 100;
    if (/采集|在线|直连|线路|collect/.test(label)) return 90;
    if (/移动|pan139|uc|百度|baidu|天翼|123|115|迅雷|光鸭/.test(label)) return 50;
    return 30;
  }

  async #expandMultiLevelFolderDetail(
    groups: Array<Record<string, unknown>>,
    requestedId: string,
    signal?: AbortSignal
  ): Promise<DetailResult | null> {
    const ranked = groups
      .map(item => ({ item, score: AndroidCompanionAdapter.#scoreFolderGroup(item), id: String(item.vod_id ?? item.id ?? '').trim() }))
      .filter(entry => entry.score >= 0 && Boolean(entry.id) && entry.id !== requestedId)
      .sort((a, b) => b.score - a.score);
    if (!ranked.length) return null;

    let baseDetail: DetailResult | null = null;
    const mergedEpisodes: DetailResult['episodes'] = [];
    const seenEp = new Set<string>();
    const appendDetail = (det: DetailResult) => {
      if (!baseDetail || (!baseDetail.poster && det.poster) || (!baseDetail.description && det.description)) {
        baseDetail = {
          ...(baseDetail ?? det),
          ...det,
          id: requestedId || det.id,
          name: det.name || baseDetail?.name || requestedId
        };
      }
      for (const ep of det.episodes) {
        const key = `${ep.flag}::${ep.id}`;
        if (!seenEp.has(key)) {
          seenEp.add(key);
          mergedEpisodes.push(ep);
        }
      }
    };

    let succeededGroups = 0;
    for (const entry of ranked.slice(0, 4)) {
      if (succeededGroups >= 2) break;
      try {
        const sub = await this.#fetchRawDetail([entry.id], signal);
        const directPlayable = sub.list.find(x => typeof x.vod_play_url === 'string' && x.vod_play_url.trim().length > 0);
        if (directPlayable) {
          const det = normalizeSpiderDetail({ list: [directPlayable] }, requestedId);
          if (det.episodes.length > 0) {
            appendDetail(det);
            succeededGroups += 1;
            continue;
          }
        }
        // Level-3 share list (e.g. 夸克网盘 -> 29 share items -> first working share's detail)
        const shareIds = sub.list
          .map(x => String(x.vod_id ?? x.id ?? '').trim())
          .filter(id => Boolean(id) && id !== entry.id && id !== requestedId)
          .slice(0, 2);
        for (const shareId of shareIds) {
          try {
            const leaf = await this.#fetchRawDetail([shareId], signal);
            const leafPlayable = leaf.list.find(x => typeof x.vod_play_url === 'string' && x.vod_play_url.trim().length > 0);
            if (!leafPlayable) continue;
            const det = normalizeSpiderDetail({ list: [leafPlayable] }, requestedId);
            if (det.episodes.length > 0) {
              appendDetail(det);
              succeededGroups += 1;
              break;
            }
          } catch { /* try next share item */ }
        }
      } catch { /* try next group */ }
    }

    if (!baseDetail || mergedEpisodes.length === 0) return null;
    const finalBase = baseDetail as DetailResult;
    return { ...finalBase, id: requestedId || finalBase.id, episodes: mergedEpisodes };
  }

  async getDetail(ids: string[], signal?: AbortSignal): Promise<DetailResult> {
    const requestedId = ids[0] ?? '';
    const first = await this.#fetchRawDetail(ids, signal);
    const hasPlayable = first.list.some(item => typeof item.vod_play_url === 'string' && item.vod_play_url.trim().length > 0);
    const looksLikeFolderGroups =
      !hasPlayable &&
      first.list.length > 0 &&
      (first.list.length > 1 ||
        first.list.some(item => {
          const tag = String(item.vod_tag ?? '').toLowerCase();
          const itemId = String(item.vod_id ?? item.id ?? '').trim();
          return (tag === 'folder' || tag === 'file') && Boolean(itemId) && itemId !== requestedId;
        }));
    if (looksLikeFolderGroups) {
      const expanded = await this.#expandMultiLevelFolderDetail(first.list, requestedId, signal);
      if (expanded) return expanded;
    }
    return normalizeSpiderDetail(first.text, requestedId);
  }

  async search(keyword: string, page = 1, signal?: AbortSignal): Promise<SearchResult> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/search', sourceId: this.#config.id, keyword, quick: false, pg: String(page) },
      signal
    );
    return normalizeSpiderSearch(rewriteCompanionLanUrlsInPayload(String(res.data ?? '{}'), this.#companion, this.#config.id), page);
  }

  async getPlay(flag: string, episodeId: string, signal?: AbortSignal): Promise<PlayResult> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/play', sourceId: this.#config.id, flag, id: episodeId, vipFlags: [] },
      signal
    );
    const rawStr = String(res.data ?? '{}');
    let formatHint = '';
    try {
      const parsed = JSON.parse(rawStr) as { format?: unknown };
      if (typeof parsed.format === 'string') formatHint = parsed.format;
    } catch { /* ignore */ }
    const normalized = normalizeSpiderPlay(rawStr);
    return {
      ...normalized,
      url: rewriteCompanionProxyUrl(normalized.url, this.#companion, this.#config.id, formatHint)
    };
  }

  async getPlayV2(flag: string, episodeId: string, signal?: AbortSignal): Promise<PlaybackDescriptorV2> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/play', sourceId: this.#config.id, flag, id: episodeId, vipFlags: [] },
      signal
    );
    const rawStr = String(res.data ?? '{}');
    let parsedRaw: Record<string, unknown> = {};
    try {
      const p = JSON.parse(rawStr);
      if (p && typeof p === 'object' && !Array.isArray(p)) parsedRaw = p as Record<string, unknown>;
    } catch { /* ignore */ }
    const formatHint = typeof parsedRaw.format === 'string' ? parsedRaw.format : '';
    const normalized = normalizeSpiderPlay(rawStr);
    const allRawUrls = extractSpiderPlayUrls(parsedRaw.url ?? parsedRaw.playUrl ?? parsedRaw.play_url);
    const expandedUrls: string[] = [];
    for (const rawCandidate of allRawUrls.length ? allRawUrls : [normalized.url]) {
      // Prefer the Spider's multi-threaded local proxy (forwarded with Cookie/Range) to bypass
      // cloud-drive single-connection throttling on multi-GB 4K files, with direct URL as fallback.
      const rewritten = rewriteCompanionProxyUrl(rawCandidate, this.#companion, this.#config.id, formatHint);
      if (rewritten) expandedUrls.push(rewritten);
      const direct = unwrapLocalProxyDirectUrl(rawCandidate);
      if (direct) expandedUrls.push(direct);
    }
    const uniqueUrls = [...new Set(expandedUrls)];
    const requiresParser = normalized.parse === true;
    const subtitles = normalized.subtitles?.map(item => ({ url: item.url, ...(item.name ? { name: item.name } : {}) }));
    return {
      schemaVersion: 2,
      sourceId: this.#config.id,
      configRevision: this.#config.configRevision ?? 'legacy',
      originProfileId: 'android-companion-v2',
      rawHints: { flag, ...(formatHint ? { format: formatHint } : {}) },
      resolutionIntent: requiresParser ? 'parser' : 'direct',
      candidates: uniqueUrls.map((u, idx) => ({
        id: idx === 0 ? 'primary' : `quality-${idx}`,
        target: requiresParser ? { kind: 'parser-input', value: u, parserIds: [] } : { kind: 'media', url: u },
        seekability: 'unknown',
        ...(normalized.headers ? { headers: normalized.headers } : {})
      })),
      ...(subtitles?.length ? { subtitles } : {}),
      drmStatus: normalized.drm ? 'declared-unsupported' : 'none'
    };
  }

  async runAction(action: string, signal?: AbortSignal): Promise<SourceActionResult> {
    const res = await companionRpc(
      this.#companion,
      { method: 'spider/action', sourceId: this.#config.id, action },
      signal
    );
    const data = rewriteCompanionLanUrlsInPayload(String(res.data ?? ''), this.#companion, this.#config.id);
    const dialog = parseDialogSnapshot(res.dialog);
    const needsForeground = res.needsForeground === true;
    return { data, ...(dialog ? { dialog } : {}), ...(needsForeground ? { needsForeground: true } : {}) };
  }

  async destroy(): Promise<void> {
    if (!this.#initialized) return;
    this.#initialized = false;
    await companionRpc(
      { ...this.#companion, timeoutMs: 4_000 },
      { method: 'spider/destroy', sourceId: this.#config.id }
    ).catch(() => undefined);
  }
}
