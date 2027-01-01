/**
 * Native Tauri 2 (WebView2) desktop bridge adapter.
 * Wires all `window.desktop` namespaces directly to the Pure Rust host commands:
 * native dialogs, `fnd-image` caching proxy, DPAPI credential storage, controlled
 * WebView2 media sniffing, system tray navigation, live stall watchdog, natural-end
 * claiming, online lyrics/artwork, and performance telemetry persistence.
 */

interface TauriInternals {
  invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
  }
}

export type HostRuntimeKind = 'electron' | 'tauri' | 'unknown';

export function detectHostRuntime(): HostRuntimeKind {
  if (typeof window === 'undefined') return 'unknown';
  if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === 'function') return 'tauri';
  if (window.desktop) return 'electron';
  return 'unknown';
}

export async function invokeTauriCommand<T = unknown>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const internals = typeof window !== 'undefined' ? window.__TAURI_INTERNALS__ : undefined;
  if (!internals || typeof internals.invoke !== 'function') {
    throw new Error(`Tauri runtime is not available for command: ${cmd}`);
  }
  return internals.invoke<T>(cmd, args);
}

function sidecar<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  return invokeTauriCommand<T>('sidecar_invoke', { method, params });
}

const BROWSER_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36';
const FALLBACK_UAS = ['okhttp/3.15', 'Goiptv/8.8.8'];

function toBase64Url(input: string): string {
  const bytes = new TextEncoder().encode(input);
  let binary = '';
  for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]!);
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
}

/** Rewrites external http(s) poster/logo URLs to Tauri's local `fnd-image` caching proxy so CSP and hotlink Referer rules succeed cleanly. */
export function toFndImageUrl(raw: unknown, sourceId = 'image'): string | undefined {
  if (typeof raw !== 'string') return undefined;
  let value = raw.trim();
  if (!value) return undefined;
  if (value.startsWith('//')) value = `https:${value}`;
  if (
    value.startsWith('http://fnd-image.localhost/') ||
    value.startsWith('http://127.0.0.1:') ||
    /^data:image\/(?:png|jpeg|jpg|webp|gif|avif);base64,/i.test(value) ||
    value.startsWith('blob:')
  ) {
    return value;
  }
  if (value.startsWith('fnd-image://')) {
    return value.replace(/^fnd-image:\/\//i, 'http://fnd-image.localhost/');
  }
  if (/^https?:\/\//i.test(value)) {
    return `http://fnd-image.localhost/cache/${toBase64Url(sourceId || 'image')}/${toBase64Url(value)}`;
  }
  return undefined;
}

function rewriteCardImages<T extends Record<string, unknown>>(item: T, sourceId: string): T {
  if (!item || typeof item !== 'object') return item;
  const poster = toFndImageUrl(item.poster, sourceId);
  const logo = toFndImageUrl(item.logo, sourceId);
  if (poster === item.poster && logo === item.logo) return item;
  return {
    ...item,
    ...(poster !== undefined ? { poster } : {}),
    ...(logo !== undefined ? { logo } : {})
  };
}

function rewriteItemList<T extends Record<string, unknown>>(list: unknown, sourceId: string): T[] {
  if (!Array.isArray(list)) return [];
  return list.map(entry => (entry && typeof entry === 'object' ? rewriteCardImages(entry as T, sourceId) : entry as T));
}

function sanitizeMpvHeaderPart(value: string): string {
  return value.replace(/[\r\n]+/g, '').replace(/,/g, '%2C').trim();
}

function buildMpvHeaderFields(headers: Record<string, string>): string {
  return Object.entries(headers)
    .map(([k, v]) => [sanitizeMpvHeaderPart(k), sanitizeMpvHeaderPart(String(v))] as const)
    .filter(([k, v]) => Boolean(k) && Boolean(v))
    .map(([k, v]) => `${k}: ${v}`)
    .join(',');
}

function hasHeaderKey(headers: Record<string, string>, name: string): boolean {
  const lower = name.toLowerCase();
  return Object.keys(headers).some(k => k.toLowerCase() === lower);
}

const LOCAL_CONFIG_URL_RE = /https?:\/\/(?:localhost|127\.\d+\.\d+\.\d+|10\.\d+\.\d+\.\d+|192\.168\.\d+\.\d+|172\.(?:1[6-9]|2\d|3[0-1])\.\d+\.\d+):\d{2,5}(?:\/[^\s"'<>，。；）)\]]*)?/i;

/**
 * Extracts a loopback or private LAN HTTP(S) config-center URL from plugin detail text
 * (e.g. Wexconfig's http://192.168.x.x:19988/config or /proxy?do=pan&action=config),
 * intentionally ignoring public external links.
 */
export function extractLocalConfigUrl(text: unknown): string | null {
  if (typeof text !== 'string' || !text.trim()) return null;
  const matched = LOCAL_CONFIG_URL_RE.exec(text)?.[0];
  if (!matched) return null;
  try {
    const parsed = new URL(matched);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    if (parsed.username || parsed.password) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

export interface VodEpisodeEntry {
  flag: string;
  id: string;
  name: string;
}

export interface VodRouteCandidate {
  flag: string;
  episodeId: string;
  episodeName: string;
}

function normalizeEpisodeLabel(name: string): string {
  return name.normalize('NFKC').trim().toLowerCase().replace(/\s+/g, '');
}

function extractEpisodeNumber(name: string): number | null {
  const cleaned = name.normalize('NFKC').trim();
  const matched = /^(?:第\s*0*(\d+)\s*[集话期回]?|ep?\s*0*(\d+)|0*(\d+))$/i.exec(cleaned);
  const digits = matched?.[1] ?? matched?.[2] ?? matched?.[3];
  if (!digits) return null;
  const num = Number.parseInt(digits, 10);
  return Number.isSafeInteger(num) ? num : null;
}

function parseVodEpisodeList(raw: unknown): VodEpisodeEntry[] {
  if (typeof raw !== 'string' || !raw.trim()) return [];
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((item): item is VodEpisodeEntry =>
        Boolean(
          item &&
          typeof item === 'object' &&
          typeof (item as VodEpisodeEntry).flag === 'string' &&
          typeof (item as VodEpisodeEntry).id === 'string' &&
          typeof (item as VodEpisodeEntry).name === 'string'
        )
      )
      .map(item => ({ flag: item.flag.trim(), id: item.id.trim(), name: item.name.trim() }))
      .filter(item => Boolean(item.flag && item.id));
  } catch {
    return [];
  }
}

/**
 * Builds an ordered VOD playback route plan starting with the requested route and followed
 * by matched same-episode candidates from alternative source flags (for automatic failover).
 */
export function buildVodRoutePlan(
  request: Record<string, unknown>,
  maxRoutes = 5
): VodRouteCandidate[] {
  const primary: VodRouteCandidate = {
    flag: String(request.flag ?? '').trim(),
    episodeId: String(request.episodeId ?? '').trim(),
    episodeName: String(request.episodeName ?? '').trim()
  };
  if (request.disableAutoRouteFallback === true) return [primary];
  const episodes = parseVodEpisodeList(request.episodeListJson);
  if (!episodes.length) return [primary];

  const primaryList = episodes.filter(item => item.flag === primary.flag);
  let originIndex = primaryList.findIndex(item => item.id === primary.episodeId);
  const targetNorm = normalizeEpisodeLabel(primary.episodeName);
  const targetNum = extractEpisodeNumber(primary.episodeName);
  if (originIndex < 0 && targetNorm) {
    originIndex = primaryList.findIndex(item => normalizeEpisodeLabel(item.name) === targetNorm);
  }

  const seen = new Set<string>([`${primary.flag}::${primary.episodeId}`]);
  const plan: VodRouteCandidate[] = [primary];
  const altFlags: string[] = [];
  for (const ep of episodes) {
    if (ep.flag && ep.flag !== primary.flag && !altFlags.includes(ep.flag)) {
      altFlags.push(ep.flag);
    }
  }

  for (const altFlag of altFlags) {
    if (plan.length >= Math.max(1, maxRoutes)) break;
    const group = episodes.filter(item => item.flag === altFlag);
    if (!group.length) continue;

    let matched: VodEpisodeEntry | undefined;
    if (targetNorm) {
      matched = group.find(item => normalizeEpisodeLabel(item.name) === targetNorm);
    }
    if (!matched && targetNum !== null) {
      matched = group.find(item => extractEpisodeNumber(item.name) === targetNum);
    }
    if (!matched && originIndex >= 0 && originIndex < group.length) {
      matched = group[originIndex];
    }
    if (!matched && primaryList.length <= 1 && group.length === 1) {
      matched = group[0];
    }
    if (!matched) continue;

    const key = `${matched.flag}::${matched.id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    plan.push({
      flag: matched.flag,
      episodeId: matched.id,
      episodeName: matched.name || primary.episodeName
    });
  }

  return plan;
}

interface LoadIntoPlayerOptions {
  timeoutMs?: number;
  maxUaAttempts?: number;
  suppressFailEmit?: boolean;
}

interface ActiveLiveRoute {
  url: string;
  headers: Record<string, string>;
}

interface ActiveLiveContext {
  sourceId: string;
  channelId: string;
  channelName: string;
  group: string;
  tvgId: string;
  routes: ActiveLiveRoute[];
  routeIndex: number;
  allowFallback: boolean;
  requestId: string;
  stalledSince: number;
  switching: boolean;
  cooldownUntil: Map<number, number>;
}

export function installTauriDesktopShimIfNeeded(): HostRuntimeKind {
  const kind = detectHostRuntime();
  if (kind !== 'tauri' || window.desktop) return kind;

  const appearanceListeners = new Set<(values: Record<string, string>) => void>();
  const sourceChangedListeners = new Set<() => void>();
  const healthChangedListeners = new Set<(value: { ok: boolean; checkedAt: string }) => void>();
  const navigateListeners = new Set<(path: string) => void>();
  const liveRouteListeners = new Set<(value: { sourceId: string; channelId: string; routeIndex: number; routeCount: number; reason: string }) => void>();
  const runtimeSessionListeners = new Set<(value: Record<string, unknown>) => void>();
  const stageListeners = new Set<(value: { stage: string; message: string; error?: string; at: number }) => void>();
  const fullscreenListeners = new Set<(value: boolean) => void>();
  const overlayActionListeners = new Set<(value: { action: 'next'; requestId: string }) => void>();
  const subtitleDropListeners = new Set<(paths: string[]) => void>();
  const fullscreenOverlayCmdListeners = new Set<(cmd: Record<string, unknown>) => void>();

  const claimedNaturalEnds = new Set<string>();
  const perfQueue: Array<{ metric: string; value: number }> = [];
  let perfFlushTimer: ReturnType<typeof setTimeout> | undefined;

  let loadSerial = 0;
  let sessionGeneration = 0;
  let vodPlaySerial = 0;
  let lastSampleSeq = 0;
  let lastSeekRevision = 0;
  let pauseRevision = 0;
  let lastFreshStats: Record<string, unknown> | null = null;
  let lastFreshAt = 0;
  let lastFullscreen = false;
  let activeLive: ActiveLiveContext | null = null;
  let liveWatchdogTimer: ReturnType<typeof setInterval> | undefined;

  let runtimeSession: Record<string, unknown> = {
    generation: 0,
    sessionId: '',
    requestId: '',
    domain: null,
    status: 'idle',
    loadId: '',
    hostEpoch: '',
    controlRevision: 0,
    desiredPaused: false,
    updatedAt: Date.now()
  };

  window.addEventListener('fnd:navigate', event => {
    const route = (event as CustomEvent<unknown>).detail;
    if (typeof route === 'string' && route.startsWith('/')) {
      for (const fn of navigateListeners) {
        try { fn(route); } catch { /* best-effort */ }
      }
    }
  });

  window.addEventListener('fnd:overlay-action', event => {
    const detail = (event as CustomEvent<unknown>).detail as { action?: string; requestId?: string } | undefined;
    if (detail?.action === 'next') {
      const reqId = detail.requestId || String(runtimeSession.requestId ?? '');
      for (const fn of overlayActionListeners) {
        try { fn({ action: 'next', requestId: reqId }); } catch { /* best-effort */ }
      }
    }
  });

  window.addEventListener('fnd:subtitle-dropped', event => {
    const detail = (event as CustomEvent<unknown>).detail;
    if (Array.isArray(detail) && detail.length) {
      const list = detail.filter((p): p is string => typeof p === 'string' && p.length > 0);
      if (list.length) {
        for (const fn of subtitleDropListeners) {
          try { fn(list); } catch { /* best-effort */ }
        }
      }
    }
  });

  window.addEventListener('fnd:fs-overlay-cmd', event => {
    const detail = (event as CustomEvent<unknown>).detail;
    if (detail && typeof detail === 'object') {
      for (const fn of fullscreenOverlayCmdListeners) {
        try { fn(detail as Record<string, unknown>); } catch { /* best-effort */ }
      }
    }
  });

  const emitSourcesChanged = () => {
    for (const fn of sourceChangedListeners) {
      try { fn(); } catch { /* listener best-effort */ }
    }
  };

  const emitHealthChanged = (ok: boolean) => {
    const payload = { ok, checkedAt: new Date().toISOString() };
    for (const fn of healthChangedListeners) {
      try { fn(payload); } catch { /* listener best-effort */ }
    }
  };

  const emitStage = (stage: string, message: string, error?: string) => {
    const payload = { stage, message, ...(error ? { error } : {}), at: Date.now() };
    for (const fn of stageListeners) {
      try { fn(payload); } catch { /* listener best-effort */ }
    }
  };

  const emitLiveRoute = (sourceId: string, channelId: string, routeIndex: number, routeCount: number, reason: string) => {
    const payload = { sourceId, channelId, routeIndex, routeCount, reason };
    for (const fn of liveRouteListeners) {
      try { fn(payload); } catch { /* listener best-effort */ }
    }
  };

  const emitSession = (patch: Record<string, unknown>) => {
    runtimeSession = { ...runtimeSession, ...patch, updatedAt: Date.now() };
    for (const fn of runtimeSessionListeners) {
      try { fn({ ...runtimeSession }); } catch { /* listener best-effort */ }
    }
  };

  const emitFullscreen = (next: boolean) => {
    if (next === lastFullscreen) return;
    lastFullscreen = next;
    for (const fn of fullscreenListeners) {
      try { fn(next); } catch { /* listener best-effort */ }
    }
  };

  const flushPerfQueue = () => {
    if (perfFlushTimer) { clearTimeout(perfFlushTimer); perfFlushTimer = undefined; }
    if (!perfQueue.length) return;
    const batch = perfQueue.splice(0, 60);
    void sidecar('diagnostics:recordPerformance', { entries: batch }).catch(() => undefined);
  };

  const stopLiveWatchdog = () => {
    if (liveWatchdogTimer) {
      clearInterval(liveWatchdogTimer);
      liveWatchdogTimer = undefined;
    }
  };

  const LIVE_ROUTE_COOLDOWN_MS = 120_000;

  const pickNextLiveRoute = (ctx: ActiveLiveContext): number => {
    const now = Date.now();
    const total = ctx.routes.length;
    for (let offset = 1; offset < total; offset++) {
      const candidate = (ctx.routeIndex + offset) % total;
      const until = ctx.cooldownUntil.get(candidate) ?? 0;
      if (until <= now) return candidate;
    }
    return (ctx.routeIndex + 1) % total;
  };

  const startLiveWatchdog = () => {
    stopLiveWatchdog();
    liveWatchdogTimer = setInterval(() => {
      const ctx = activeLive;
      if (!ctx || ctx.switching || runtimeSession.domain !== 'live' || runtimeSession.status !== 'playing') return;
      if (!ctx.allowFallback || ctx.routes.length <= 1) return;
      const sample = lastFreshStats;
      if (!sample || sample.loadId !== runtimeSession.loadId) return;
      const buffering = sample.pausedForCache === true && sample.paused !== true;
      if (buffering) {
        if (!ctx.stalledSince) {
          ctx.stalledSince = Date.now();
        } else if (Date.now() - ctx.stalledSince >= 10_000) {
          ctx.stalledSince = 0;
          ctx.switching = true;
          ctx.cooldownUntil.set(ctx.routeIndex, Date.now() + LIVE_ROUTE_COOLDOWN_MS);
          const nextIdx = pickNextLiveRoute(ctx);
          const nextRoute = ctx.routes[nextIdx]!;
          emitStage('connecting', `检测到卡顿，自动切换至线路 ${nextIdx + 1}/${ctx.routes.length}…`);
          void loadIntoPlayer(nextRoute.url, 'live', nextRoute.headers, {
            sourceId: ctx.sourceId,
            channelId: ctx.channelId,
            routeIndex: nextIdx,
            routeCount: ctx.routes.length
          })
            .then(opened => {
              ctx.routeIndex = nextIdx;
              ctx.requestId = opened.requestId;
              emitLiveRoute(ctx.sourceId, ctx.channelId, nextIdx, ctx.routes.length, 'auto-switch');
              emitStage('playing', `已自动切换至线路 ${nextIdx + 1}/${ctx.routes.length}`);
            })
            .catch(() => {
              ctx.cooldownUntil.set(nextIdx, Date.now() + LIVE_ROUTE_COOLDOWN_MS);
            })
            .finally(() => { ctx.switching = false; });
        }
      } else {
        ctx.stalledSince = 0;
      }
    }, 3_000);
  };

  async function waitForPlayerLoad(loadId: string, expectedGen: number, expectedReqId: string, timeoutMs = 25_000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    let pollDelayMs = 80;
    while (Date.now() < deadline) {
      if (runtimeSession.generation !== expectedGen || runtimeSession.requestId !== expectedReqId || runtimeSession.status === 'stopped') {
        throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
      }
      const st = await invokeTauriCommand<{ loadId?: string; status?: string; error?: string }>('playback_query', { query: 'load-status' });
      if (st?.loadId === loadId) {
        if (st.status === 'loaded') return;
        if (st.status === 'failed' || st.status === 'ended') {
          throw new Error(st.error || `播放器打开媒体失败 (${st.status})`);
        }
      }
      const remaining = deadline - Date.now();
      if (remaining <= 0) break;
      await new Promise(resolve => setTimeout(resolve, Math.min(pollDelayMs, remaining)));
      pollDelayMs = Math.min(180, pollDelayMs + 25);
    }
    throw new Error(`播放器打开媒体超时（${Math.max(1, Math.round(timeoutMs / 1000))}s）`);
  }

  async function loadIntoPlayer(
    url: string,
    profile: 'vod' | 'live' | 'music',
    headers: Record<string, string>,
    meta: Record<string, unknown>,
    options: LoadIntoPlayerOptions = {}
  ): Promise<{ loadId: string; hostEpoch: string; requestId: string; generation: number }> {
    if (profile !== 'live') {
      activeLive = null;
      stopLiveWatchdog();
    }
    if (profile !== 'vod') {
      vodPlaySerial += 1;
    }
    const isHttp = /^https?:\/\//i.test(url);
    const hasUa = hasHeaderKey(headers, 'User-Agent');
    const attempts: Record<string, string>[] = [
      isHttp && !hasUa ? { ...headers, 'User-Agent': BROWSER_UA } : { ...headers }
    ];
    if (isHttp && !hasUa && profile !== 'music') {
      for (const ua of FALLBACK_UAS) attempts.push({ ...headers, 'User-Agent': ua });
    }
    const effectiveAttempts = options.maxUaAttempts && options.maxUaAttempts > 0
      ? attempts.slice(0, options.maxUaAttempts)
      : attempts;

    const gen = ++sessionGeneration;
    const reqId = crypto.randomUUID();
    const sid = crypto.randomUUID();
    lastSampleSeq = 0;
    lastSeekRevision = 0;
    pauseRevision = 0;
    lastFreshStats = null;
    lastFreshAt = 0;

    emitSession({
      generation: gen,
      sessionId: sid,
      requestId: reqId,
      domain: profile,
      status: 'starting',
      loadId: '',
      hostEpoch: '',
      historyId: undefined,
      error: undefined,
      controlRevision: 0,
      desiredPaused: false,
      ...meta
    });

    if (profile === 'music') {
      await invokeTauriCommand('playback_control', {
        command: { command: 'window-sync', x: 0, y: 0, width: 1, height: 1, scale: 1, visible: false }
      }).catch(() => undefined);
    }

    let lastError: unknown;
    const loadTimeoutMs = options.timeoutMs ?? 25_000;
    for (let i = 0; i < effectiveAttempts.length; i++) {
      const attemptHeaders = effectiveAttempts[i] ?? {};
      const headerFields = buildMpvHeaderFields(attemptHeaders);
      const loadGen = ++loadSerial;
      try {
        emitStage('connecting', '正在连接媒体服务器…');
        const accepted = await invokeTauriCommand<{ ok?: boolean; accepted?: boolean; loadId?: string; hostEpoch?: string; detail?: string }>('playback_load', {
          params: {
            url,
            profile,
            generation: loadGen,
            sessionGeneration: gen,
            paused: false,
            pauseRevision: 0,
            ...(headerFields ? { headerFields } : {})
          }
        });
        if (!accepted?.ok || !accepted?.loadId) {
          throw new Error(accepted?.detail ?? 'PlayerHost 未接受播放任务');
        }
        const loadId = accepted.loadId;
        const hostEpoch = accepted.hostEpoch ?? '';
        emitSession({
          generation: gen,
          requestId: reqId,
          domain: profile,
          status: 'loading',
          loadId,
          hostEpoch
        });
        emitStage('buffering', '正在缓冲媒体…');
        await waitForPlayerLoad(loadId, gen, reqId, loadTimeoutMs);
        emitSession({
          generation: gen,
          requestId: reqId,
          domain: profile,
          status: 'playing',
          loadId,
          hostEpoch
        });
        emitStage('playing', '媒体已打开');
        return { loadId, hostEpoch, requestId: reqId, generation: gen };
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (msg.includes('PLAYBACK_SUPERSEDED')) throw err;
        lastError = err;
      }
    }
    const failMsg = lastError instanceof Error ? lastError.message : String(lastError ?? '播放失败');
    if (!options.suppressFailEmit && runtimeSession.requestId === reqId) {
      emitSession({ status: 'failed', error: failMsg });
      emitStage('failed', '播放失败', failMsg);
    }
    throw new Error(failMsg);
  }

  const tauriBridge = {
    rollback: { playbackClock: false, nativeOcclusion: false },
    app: {
      getInfo: () => invokeTauriCommand('app_get_info'),
      isUiSmoke: () => false,
      openRoute: (route: string) => invokeTauriCommand<boolean>('app_new_window', { route }),
      openConfigWebDialog: (url: string, title?: string) =>
        invokeTauriCommand<boolean>('app_open_config_web_dialog', { url, ...(title ? { title } : {}) }),
      action: (action: unknown) => {
        if (action && typeof action === 'object' && 'copy' in action) {
          const text = String((action as { copy: string }).copy ?? '');
          return navigator.clipboard?.writeText(text).then(() => true, () => false) ?? Promise.resolve(false);
        }
        return invokeTauriCommand<boolean>('app_action', { action });
      },
      onNavigate: (fn: (path: string) => void) => {
        navigateListeners.add(fn);
        return () => navigateListeners.delete(fn);
      }
    },
    source: {
      onChanged: (fn: () => void) => { sourceChangedListeners.add(fn); return () => sourceChangedListeners.delete(fn); },
      executableStatus: () => sidecar('source:executableStatus'),
      reviewExecutable: async (sourceId: string) => {
        const savePath = await invokeTauriCommand<string | null>('dialog_save_file', {
          title: '导出代码供人工审核',
          defaultName: `来源代码审核-${sourceId.replace(/[^a-zA-Z0-9_-]/g, '_')}.md`,
          filters: [{ name: 'Markdown', extensions: ['md'] }]
        });
        if (!savePath) return { canceled: true };
        return sidecar('source:reviewExecutable', { sourceId, savePath });
      },
      approveExecutable: async (sourceId: string) => {
        const confirmed = await invokeTauriCommand<boolean>('dialog_confirm', {
          title: '批准已审核代码执行',
          description: '仅批准你已人工审核并信任的代码版本。确认批准执行此来源？'
        });
        if (!confirmed) return { approved: false };
        const res = await sidecar('source:approveExecutable', { sourceId });
        emitSourcesChanged();
        return res;
      },
      revokeExecutable: async (sourceId: string) => {
        const res = await sidecar<boolean>('source:revokeExecutable', { sourceId });
        emitSourcesChanged();
        return res;
      },
      ping: () => sidecar<boolean>('source:ping').catch(() => false),
      list: () => sidecar('source:list'),
      save: async (source: Record<string, unknown>) => { const res = await sidecar('source:save', source); emitSourcesChanged(); return res; },
      setEnabledBulk: async (value: Record<string, unknown>) => {
        const res = await sidecar('source:setEnabledBulk', value);
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      remove: async (sourceId: string) => { const res = await sidecar<boolean>('source:remove', { sourceId }); emitSourcesChanged(); return res; },
      removeImportGroup: async (importGroupId: string) => { const res = await sidecar('source:removeImportGroup', { importGroupId }); emitSourcesChanged(); return res; },
      checkImportGroup: async (importGroupId: string) => {
        const res = await sidecar<Array<{ compatible?: boolean }>>('source:checkImportGroup', { importGroupId });
        emitSourcesChanged();
        emitHealthChanged(Array.isArray(res) && res.some(r => r?.compatible));
        return res;
      },
      home: async (sourceId: string, force = false) => {
        const res = await sidecar<{ items?: Record<string, unknown>[] }>('source:home', { sourceId, force });
        return res ? { ...res, items: rewriteItemList(res.items, sourceId) } : res;
      },
      category: async (sourceId: string, categoryId: string, page = 1, filters: Record<string, string> = {}, force = false) => {
        const res = await sidecar<{ items?: Record<string, unknown>[] }>('source:category', { sourceId, categoryId, page, filters, force });
        return res ? { ...res, items: rewriteItemList(res.items, sourceId) } : res;
      },
      search: async (sourceId: string, keyword: string, page = 1, force = false) => {
        const res = await sidecar<{ items?: Record<string, unknown>[] }>('source:search', { sourceId, keyword, page, force });
        return res ? { ...res, items: rewriteItemList(res.items, sourceId) } : res;
      },
      detail: async (sourceId: string, ids: string[], force = false) => {
        const res = await sidecar<Record<string, unknown>>('source:detail', { sourceId, ids, force });
        return res ? rewriteCardImages(res, sourceId) : res;
      },
      action: async (sourceId: string, action: string) =>
        sidecar<{ data: string; dialog?: unknown }>('source:action', { sourceId, action }),
      aggregateSearch: async (keyword: string, sourceId?: string) => {
        const res = await sidecar<Array<{ sourceId: string; items?: Record<string, unknown>[] }>>('source:aggregateSearch', {
          keyword,
          ...(sourceId && sourceId !== 'all' ? { sourceId } : {})
        });
        if (!Array.isArray(res)) return [];
        return res.map(entry => ({ ...entry, items: rewriteItemList(entry.items, entry.sourceId) }));
      },
      cancelAggregateSearch: () => sidecar<boolean>('source:cancelAggregateSearch').catch(() => true),
      audit: async (sourceId: string) => {
        const res = await sidecar<{ ok?: boolean }>('source:audit', { sourceId });
        emitHealthChanged(Boolean(res?.ok));
        return res;
      },
      exportAudit: async (sourceId: string) => {
        const savePath = await invokeTauriCommand<string | null>('dialog_save_file', {
          title: '导出来源审计报告',
          defaultName: `Free-New-Desk-Audit-${new Date().toISOString().slice(0, 10)}.json`,
          filters: [{ name: 'JSON', extensions: ['json'] }]
        });
        if (!savePath) return { canceled: true };
        return sidecar('source:exportAudit', { sourceId, savePath });
      },
      health: () => sidecar('source:health'),
      onHealthChanged: (fn: (value: { ok: boolean; checkedAt: string }) => void) => {
        healthChangedListeners.add(fn);
        return () => healthChangedListeners.delete(fn);
      }
    },
    config: {
      importText: async (text: string) => {
        const trimmed = String(text ?? '').trim();
        if (/^https?:\/\//i.test(trimmed)) {
          let host = '';
          try { host = new URL(trimmed.split(';pk;')[0]!).hostname; } catch { /* validated by backend */ }
          if (host) {
            const ok = await invokeTauriCommand<boolean>('dialog_confirm', {
              title: '确认远程配置来源',
              description: `配置将从 ${host} 下载。远程配置可能引用脚本、JAR 或外部播放地址，确认信任并导入？`
            });
            if (!ok) throw new Error('已取消远程配置导入');
          }
        }
        const res = await sidecar('config:importText', { text });
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      importFile: async () => {
        const filePath = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '导入本地 TVBox / FongMi 配置',
          filters: [{ name: '配置文件 (JSON / TXT)', extensions: ['json', 'txt'] }]
        });
        if (!filePath) return { canceled: true };
        const res = await sidecar('config:importFile', { filePath });
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      }
    },
    live: {
      listSources: () => sidecar('live:listSources'),
      importFile: async () => {
        const filePath = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '导入直播播放列表',
          filters: [{ name: 'IPTV 播放列表 (M3U / M3U8 / TXT / JSON)', extensions: ['m3u', 'm3u8', 'txt', 'json'] }]
        });
        if (!filePath) return { canceled: true };
        const res = await sidecar('live:importFile', { filePath });
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      importUrl: async (value: Record<string, unknown>) => {
        const res = await sidecar('live:importUrl', value);
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      saveSource: async (source: Record<string, unknown>) => { const res = await sidecar('live:saveSource', source); emitSourcesChanged(); return res; },
      removeSource: async (sourceId: string) => { const res = await sidecar<boolean>('live:removeSource', { sourceId }); emitSourcesChanged(); return res; },
      channels: async (sourceId: string, force = false) => {
        const groups = await sidecar<Array<{ name: string; channels: Record<string, unknown>[] }>>('live:channels', { sourceId, force });
        if (!Array.isArray(groups)) return [];
        return groups.map(group => ({
          ...group,
          channels: rewriteItemList(group.channels, `live:${sourceId}`)
        }));
      },
      searchChannels: (keyword: string) => sidecar<Array<{ sourceId: string; sourceName: string; channelId: string; name: string; group: string }>>('live:searchChannels', { keyword }),
      retry: async () => {
        const ctx = activeLive;
        if (!ctx || !ctx.routes.length) return { ok: false, detail: '当前没有活跃的直播播放上下文' };
        const order = ctx.allowFallback
          ? [ctx.routeIndex, ...ctx.routes.map((_, i) => i).filter(i => i !== ctx.routeIndex)]
          : [ctx.routeIndex];
        let lastErr = '直播重试失败';
        for (const idx of order) {
          const route = ctx.routes[idx]!;
          try {
            const opened = await loadIntoPlayer(route.url, 'live', route.headers, {
              sourceId: ctx.sourceId,
              channelId: ctx.channelId,
              channelName: ctx.channelName,
              group: ctx.group,
              tvgId: ctx.tvgId,
              routeIndex: idx,
              routeCount: ctx.routes.length
            });
            const switched = idx !== ctx.routeIndex;
            ctx.routeIndex = idx;
            ctx.requestId = opened.requestId;
            ctx.stalledSince = 0;
            ctx.cooldownUntil.delete(idx);
            activeLive = ctx;
            startLiveWatchdog();
            emitLiveRoute(ctx.sourceId, ctx.channelId, idx, ctx.routes.length, switched ? 'auto-switch' : 'auto-reconnect');
            return { ok: true, routeIndex: idx, routeCount: ctx.routes.length };
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            if (msg.includes('PLAYBACK_SUPERSEDED')) throw err;
            ctx.cooldownUntil.set(idx, Date.now() + LIVE_ROUTE_COOLDOWN_MS);
            lastErr = msg;
          }
        }
        return { ok: false, detail: lastErr };
      },
      play: async (request: Record<string, unknown>) => {
        const sourceId = String(request.sourceId ?? '');
        const channelId = String(request.channelId ?? '');
        const groups = await sidecar<Array<{
          name?: string;
          channels: Array<{
            id: string;
            name?: string;
            group?: string;
            tvgId?: string;
            url: string;
            urls?: string[];
            headers?: Record<string, string>;
            routes?: Array<{ url: string; headers?: Record<string, string> }>;
          }>;
        }>>('live:channels', { sourceId });
        const channel = groups.flatMap(g => g.channels).find(c => c.id === channelId);
        if (!channel) throw new Error('未找到对应直播频道');
        const defaultHeaders = channel.headers ?? {};
        const routeList: ActiveLiveRoute[] = [];
        const seenUrls = new Set<string>();
        const pushRoute = (u: unknown, hdrs?: Record<string, string>) => {
          const clean = String(u ?? '').trim();
          if (!clean || seenUrls.has(clean)) return;
          seenUrls.add(clean);
          routeList.push({ url: clean, headers: hdrs && Object.keys(hdrs).length ? hdrs : defaultHeaders });
        };
        if (Array.isArray(channel.routes) && channel.routes.length) {
          for (const r of channel.routes) pushRoute(r?.url, r?.headers);
        }
        pushRoute(channel.url, defaultHeaders);
        for (const u of channel.urls ?? []) pushRoute(u, defaultHeaders);
        if (!routeList.length) throw new Error('该频道没有可播放线路');
        const preferred = typeof request.routeIndex === 'number' && request.routeIndex >= 0 && request.routeIndex < routeList.length ? request.routeIndex : 0;
        const allowFallback = request.allowFallback !== false;
        const order = allowFallback ? [preferred, ...routeList.map((_, i) => i).filter(i => i !== preferred)] : [preferred];
        const attempts: Array<{ index: number; ok: boolean; detail?: string }> = [];
        const cooldownUntil = new Map<number, number>();
        let lastErr = '所有直播线路均不可用';
        for (const idx of order) {
          const route = routeList[idx]!;
          try {
            const opened = await loadIntoPlayer(route.url, 'live', route.headers, {
              sourceId,
              channelId,
              channelName: channel.name ?? channelId,
              group: channel.group ?? '',
              tvgId: channel.tvgId ?? '',
              routeIndex: idx,
              routeCount: routeList.length
            });
            activeLive = {
              sourceId,
              channelId,
              channelName: channel.name ?? channelId,
              group: channel.group ?? '',
              tvgId: channel.tvgId ?? '',
              routes: routeList,
              routeIndex: idx,
              allowFallback,
              requestId: opened.requestId,
              stalledSince: 0,
              switching: false,
              cooldownUntil
            };
            startLiveWatchdog();
            emitLiveRoute(sourceId, channelId, idx, routeList.length, idx === preferred ? 'play' : 'auto-switch');
            attempts.push({ index: idx, ok: true });
            return { ok: true, routeIndex: idx, routeCount: routeList.length, attempts };
          } catch (err) {
            const detail = err instanceof Error ? err.message : String(err);
            if (detail.includes('PLAYBACK_SUPERSEDED')) throw err;
            cooldownUntil.set(idx, Date.now() + LIVE_ROUTE_COOLDOWN_MS);
            lastErr = detail;
            attempts.push({ index: idx, ok: false, detail });
          }
        }
        throw new Error(`直播播放失败：${lastErr}`);
      },
      speedTest: (sourceId: string, channelId: string) => sidecar('live:speedTest', { sourceId, channelId }),
      favorites: async () => {
        const favs = await sidecar<Record<string, unknown>[]>('live:favorites');
        return Array.isArray(favs) ? favs.map(item => rewriteCardImages(item, `live:${String(item.liveSourceId ?? 'fav')}`)) : [];
      },
      toggleFavorite: (liveSourceId: string, channelId: string) => sidecar('live:toggleFavorite', { liveSourceId, channelId }),
      saveFavorite: (value: Record<string, unknown>) => sidecar('live:saveFavorite', value),
      removeFavorite: (liveSourceId: string, channelId: string) => sidecar('live:removeFavorite', { liveSourceId, channelId }),
      onRouteChanged: (fn: (value: { sourceId: string; channelId: string; routeIndex: number; routeCount: number; reason: string }) => void) => {
        liveRouteListeners.add(fn);
        return () => liveRouteListeners.delete(fn);
      }
    },
    epg: {
      refresh: (liveSourceId: string) => sidecar('epg:refresh', { sourceId: liveSourceId }),
      list: (liveSourceId: string, channelId?: string) => sidecar('epg:list', { liveSourceId, ...(channelId ? { channelId } : {}) })
    },
    music: {
      catalog: (value: Record<string, unknown>) => sidecar('music:catalog', value),
      syncDiagnostics: (value: Record<string, unknown>) => sidecar<boolean>('music:syncDiagnostics', value).catch(() => false),
      pauseScan: (sourceId: string) => sidecar<boolean>('music:cancelScan', { sourceId }),
      listTracksPage: (sourceId?: string, after = '') => sidecar('music:listTracksPage', { ...(sourceId ? { sourceId } : {}), after }),
      getTrack: (trackId: string) => sidecar('music:getTrack', { trackId }),
      artistArtwork: (name: string) => sidecar<{ url?: string; provider: string } | undefined>('music:artistArtwork', { name }),
      chooseArtwork: async (value: { trackId?: string; artist?: string } = {}) => {
        const filePath = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '选择封面图片',
          filters: [{ name: '图片文件', extensions: ['jpg', 'jpeg', 'png', 'webp'] }]
        });
        if (!filePath) return undefined;
        return sidecar<string | undefined>('music:chooseArtwork', { ...value, filePath });
      },
      resolveSmbConflict: async (root: string) => {
        const confirmed = await invokeTauriCommand<boolean>('dialog_confirm', {
          title: '切换 NAS 凭据',
          description: `确认断开目标服务器 (${root}) 的现有 SMB 连接并重试？`
        });
        if (!confirmed) return { ok: false, message: '已取消，现有连接未变更。' };
        return sidecar<{ ok: boolean; message: string }>('music:resolveSmbConflict', { root });
      },
      listSources: () => sidecar('music:listSources'),
      addLocalSource: async () => {
        const folderPath = await invokeTauriCommand<string | null>('dialog_pick_folder', { title: '选择本地音乐文件夹' });
        if (!folderPath) return { canceled: true };
        return sidecar('music:addLocalSource', { folderPath });
      },
      addNetworkSource: async (value: { kind: 'webdav' | 'smb'; name: string; root: string; username?: string; password?: string; rememberCredential?: boolean }) => {
        let encryptedCredential = '';
        if (value.rememberCredential && (value.username || value.password)) {
          encryptedCredential = await invokeTauriCommand<string>('cred_protect', {
            plain: JSON.stringify({ username: value.username ?? '', password: value.password ?? '' })
          });
        }
        return sidecar('music:addNetworkSource', { ...value, ...(encryptedCredential ? { encryptedCredential } : {}) });
      },
      updateCredentials: async (value: { sourceId: string; username?: string; password?: string; rememberCredential?: boolean }) => {
        let encryptedCredential = '';
        if (value.rememberCredential && (value.username || value.password)) {
          encryptedCredential = await invokeTauriCommand<string>('cred_protect', {
            plain: JSON.stringify({ username: value.username ?? '', password: value.password ?? '' })
          });
        }
        return sidecar('music:updateCredentials', { ...value, ...(encryptedCredential ? { encryptedCredential } : {}) });
      },
      scan: async (sourceId: string) => sidecar('music:scan', { sourceId }),
      cancelScan: (sourceId: string) => sidecar<boolean>('music:cancelScan', { sourceId }),
      removeSource: (sourceId: string) => sidecar('music:removeSource', { sourceId }),
      listTracks: (sourceId?: string, query?: string, limit = 5000) => sidecar('music:listTracks', { ...(sourceId ? { sourceId } : {}), ...(query ? { query } : {}), limit }),
      toggleFavorite: (trackId: string) => sidecar('music:toggleFavorite', { trackId }),
      artwork: (trackId: string) => sidecar('music:artwork', { trackId }),
      lyrics: async (trackId: string) => {
        const info = await sidecar<{ text?: string }>('music:lyricsInfo', { trackId });
        return info?.text ?? '';
      },
      lyricsInfo: (trackId: string) => sidecar('music:lyricsInfo', { trackId }),
      capabilities: () => sidecar('music:capabilities'),
      play: async (request: {
        trackId: string;
        initiator?: string;
        parentRequestId?: string;
        expectedLoadId?: string;
        expectedControlRevision?: number;
      }) => {
        if (request.initiator === 'auto-next') {
          const curRev = Number(runtimeSession.controlRevision ?? 0);
          if (
            (request.expectedLoadId && runtimeSession.loadId !== request.expectedLoadId) ||
            (request.parentRequestId && runtimeSession.requestId !== request.parentRequestId) ||
            (typeof request.expectedControlRevision === 'number' && curRev !== request.expectedControlRevision)
          ) {
            throw new Error('[PLAYBACK_SUPERSEDED] 自动连播请求已被新的用户操作替代');
          }
        }
        const track = await sidecar<{ id: string; sourceId: string; path: string }>('music:getTrack', { trackId: request.trackId });
        if (!track) throw new Error('未找到音乐曲目');
        const info = await sidecar<{ track: Record<string, unknown>; url: string; headers?: Record<string, string> }>('music:playInfo', {
          trackId: request.trackId
        });
        await loadIntoPlayer(info.url, 'music', info.headers ?? {}, { trackId: track.id, sourceId: track.sourceId });
        return { ok: true, track: info.track, session: runtimeSession };
      }
    },
    playback: {
      play: async (request: Record<string, unknown>) => {
        const myVodSerial = ++vodPlaySerial;
        const isSuperseded = () =>
          vodPlaySerial !== myVodSerial ||
          runtimeSession.status === 'stopped' ||
          (Boolean(runtimeSession.domain) && runtimeSession.domain !== 'vod');

        const routePlan = buildVodRoutePlan(request, 5);
        const primaryRoute = routePlan[0]!;
        const preGen = ++sessionGeneration;
        const preReqId = crypto.randomUUID();
        emitSession({
          generation: preGen,
          sessionId: crypto.randomUUID(),
          requestId: preReqId,
          domain: 'vod',
          status: 'starting',
          loadId: '',
          hostEpoch: '',
          historyId: undefined,
          error: undefined,
          sourceId: request.sourceId,
          videoId: request.videoId,
          episodeId: primaryRoute.episodeId,
          flag: primaryRoute.flag,
          episodeName: primaryRoute.episodeName
        });

        type ResolvedPlay = {
          url: string;
          headers?: Record<string, string>;
          candidates?: Array<{ url: string; headers?: Record<string, string>; parse?: boolean }>;
          subtitles?: Array<{ url?: string }>;
          danmaku?: Array<{ url?: string; name?: string }>;
          danmakuUrl?: string;
          sourceName?: string;
          needsSniff?: boolean;
          sniffUrl?: string;
        };

        let openedUrl = '';
        let openedSession: { loadId: string; hostEpoch: string; requestId: string; generation: number } | undefined;
        let activeRoute: VodRouteCandidate = primaryRoute;
        let activeResolved: ResolvedPlay | undefined;
        let lastErr: unknown;
        const routeErrors: string[] = [];

        for (let routeIdx = 0; routeIdx < routePlan.length; routeIdx++) {
          if (isSuperseded()) {
            throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
          }
          const route = routePlan[routeIdx]!;
          const hasMoreRoutes = routeIdx < routePlan.length - 1;
          const label = route.flag || `线路 ${routeIdx + 1}`;

          if (routeIdx === 0) {
            emitStage('source-resolving', route.flag ? `正在获取线路「${route.flag}」播放地址…` : '正在获取点播线路…');
          } else {
            emitStage('fallback-resolving', `当前线路不可用，正在自动切换至备用线路「${label}」…`);
          }

          let resolved: ResolvedPlay;
          try {
            resolved = await sidecar<ResolvedPlay>('source:resolvePlay', {
              ...request,
              flag: route.flag,
              episodeId: route.episodeId,
              episodeName: route.episodeName
            });
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            lastErr = err;
            routeErrors.push(`${label}: ${msg}`);
            continue;
          }
          if (isSuperseded()) {
            throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
          }

          const rawCandidates = resolved.candidates?.length
            ? resolved.candidates
            : [{ url: resolved.url, headers: resolved.headers ?? {} }];
          const candidates = rawCandidates.filter(item => typeof item?.url === 'string' && item.url.trim().length > 0);
          const hasPlayableScheme = candidates.some(item => /^(?:https?|file|rtsp|rtmp):\/\//i.test(item.url.trim()));
          if (!hasPlayableScheme && !(resolved.needsSniff && resolved.sniffUrl)) {
            const badMsg = `线路返回了不可直接播放的地址`;
            lastErr = new Error(badMsg);
            routeErrors.push(`${label}: ${badMsg}`);
            continue;
          }

          const loadOptions: LoadIntoPlayerOptions = {
            timeoutMs: hasMoreRoutes ? 14_000 : 25_000,
            ...(hasMoreRoutes ? { maxUaAttempts: 1 } : {}),
            suppressFailEmit: hasMoreRoutes
          };
          const routeMeta = {
            sourceId: request.sourceId,
            videoId: request.videoId,
            episodeId: route.episodeId,
            flag: route.flag,
            episodeName: route.episodeName
          };

          // If source explicitly requires page sniffing, try controlled sniffer first.
          if (resolved.needsSniff && resolved.sniffUrl) {
            try {
              emitStage('fallback-resolving', '正在通过受控网页嗅探解析媒体流…');
              const sniffed = await invokeTauriCommand<{ url: string; headers?: Record<string, string> }>('playback_sniff_url', {
                url: resolved.sniffUrl,
                headers: resolved.headers ?? {},
                timeoutMs: 10_000
              });
              if (isSuperseded()) {
                throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
              }
              if (sniffed?.url) {
                openedSession = await loadIntoPlayer(sniffed.url, 'vod', sniffed.headers ?? resolved.headers ?? {}, routeMeta, loadOptions);
                openedUrl = sniffed.url;
                activeRoute = route;
                activeResolved = resolved;
                break;
              }
            } catch (err) {
              const msg = err instanceof Error ? err.message : String(err);
              if (msg.includes('PLAYBACK_SUPERSEDED')) throw err;
              lastErr = err;
            }
          }

          if (!openedSession) {
            let routeLastErr = '';
            for (let cIdx = 0; cIdx < candidates.length; cIdx++) {
              if (isSuperseded()) {
                throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
              }
              const cand = candidates[cIdx]!;
              const candUrl = cand.url.trim();
              if (!/^(?:https?|file|rtsp|rtmp):\/\//i.test(candUrl)) continue;
              const candHasMore = hasMoreRoutes || cIdx < candidates.length - 1;
              const candOptions: LoadIntoPlayerOptions = {
                ...loadOptions,
                suppressFailEmit: candHasMore
              };
              try {
                openedSession = await loadIntoPlayer(candUrl, 'vod', cand.headers ?? {}, routeMeta, candOptions);
                openedUrl = candUrl;
                activeRoute = route;
                activeResolved = resolved;
                break;
              } catch (err) {
                const msg = err instanceof Error ? err.message : String(err);
                if (msg.includes('PLAYBACK_SUPERSEDED')) throw err;
                lastErr = err;
                routeLastErr = msg;
                // Automatic fallback sniff only when direct HTTP target looks like a web page/HTML rather than a broken m3u8 manifest.
                const looksLikeM3u8 = /\.m3u8(?:$|\?)|getm3u8|\/m3u8\//i.test(candUrl);
                if (
                  /^https?:\/\//i.test(candUrl) &&
                  !looksLikeM3u8 &&
                  /(?:unrecognized file format|mpv\s*-17|\(-17\)|403|html)/i.test(msg)
                ) {
                  try {
                    emitStage('fallback-resolving', '直连打开失败，正在尝试受控网页嗅探兜底…');
                    const sniffed = await invokeTauriCommand<{ url: string; headers?: Record<string, string> }>('playback_sniff_url', {
                      url: candUrl,
                      headers: cand.headers ?? {},
                      timeoutMs: 10_000
                    });
                    if (isSuperseded()) {
                      throw new Error('[PLAYBACK_SUPERSEDED] 播放请求已被新的操作替代');
                    }
                    if (sniffed?.url && sniffed.url !== candUrl) {
                      openedSession = await loadIntoPlayer(sniffed.url, 'vod', sniffed.headers ?? cand.headers ?? {}, routeMeta, candOptions);
                      openedUrl = sniffed.url;
                      activeRoute = route;
                      activeResolved = resolved;
                      break;
                    }
                  } catch (sniffErr) {
                    const sniffMsg = sniffErr instanceof Error ? sniffErr.message : String(sniffErr);
                    if (sniffMsg.includes('PLAYBACK_SUPERSEDED')) throw sniffErr;
                  }
                }
              }
            }
            if (openedSession) break;
            if (routeLastErr) routeErrors.push(`${label}: ${routeLastErr}`);
          }
        }

        if (!openedSession || !activeResolved) {
          const baseMsg = lastErr instanceof Error ? lastErr.message : String(lastErr ?? '点播媒体打开失败');
          const finalMsg = routePlan.length > 1
            ? `已自动尝试 ${routePlan.length} 条线路均播放失败（${routeErrors.slice(0, 3).join('；') || baseMsg}）`
            : baseMsg;
          if (!isSuperseded()) {
            emitSession({ status: 'failed', error: finalMsg });
            emitStage('failed', '播放失败', finalMsg);
          }
          throw new Error(finalMsg);
        }

        const switchedRoute = activeRoute.flag !== primaryRoute.flag || activeRoute.episodeId !== primaryRoute.episodeId;
        if (switchedRoute) {
          try {
            localStorage.setItem('vod.nowPlaying', JSON.stringify({ videoId: String(request.videoId ?? ''), episodeId: activeRoute.episodeId }));
          } catch { /* optional */ }
          emitStage('playing', `已自动切换至可用线路「${activeRoute.flag}」`);
        }

        for (const sub of activeResolved.subtitles ?? []) {
          if (sub?.url && /^https?:\/\//i.test(sub.url)) {
            await invokeTauriCommand('playback_control', {
              command: { command: 'subtitle-add', value: sub.url, loadId: openedSession.loadId }
            }).catch(() => undefined);
          }
        }

        let episodes: Array<{ flag: string; id: string; name: string }> | undefined;
        if (typeof request.episodeListJson === 'string' && request.episodeListJson) {
          try {
            const parsed = JSON.parse(request.episodeListJson);
            if (Array.isArray(parsed)) episodes = parsed.slice(0, 500);
          } catch { /* optional */ }
        }
        try {
          const historyEntry = await sidecar<{ id: string }>('history:add', {
            sourceId: String(request.sourceId ?? ''),
            sourceName: String(activeResolved.sourceName ?? request.sourceId ?? ''),
            videoId: String(request.videoId ?? ''),
            videoName: String(request.videoName ?? ''),
            episodeName: String(activeRoute.episodeName || request.episodeName || ''),
            url: openedUrl,
            flag: String(activeRoute.flag || request.flag || ''),
            episodeId: String(activeRoute.episodeId || request.episodeId || ''),
            ...(typeof request.poster === 'string' && request.poster ? { poster: request.poster } : {}),
            ...(episodes?.length ? { episodes } : {})
          });
          if (historyEntry?.id && runtimeSession.requestId === openedSession.requestId) {
            emitSession({
              historyId: historyEntry.id,
              flag: activeRoute.flag,
              episodeId: activeRoute.episodeId,
              episodeName: activeRoute.episodeName
            });
          }
        } catch { /* non-fatal history persistence error */ }

        const embeddedDanmakuUrl =
          (typeof activeResolved.danmakuUrl === 'string' && activeResolved.danmakuUrl.trim()) ||
          (activeResolved.danmaku?.find(d => typeof d?.url === 'string' && d.url.trim().length > 0)?.url?.trim() ?? '');
        if (embeddedDanmakuUrl && runtimeSession.requestId === openedSession.requestId) {
          emitSession({ embeddedDanmakuUrl });
        }

        return {
          ok: true,
          session: runtimeSession,
          activeFlag: activeRoute.flag,
          activeEpisodeId: activeRoute.episodeId,
          ...(embeddedDanmakuUrl ? { embeddedDanmakuUrl } : {}),
          ...(switchedRoute ? { switchedFromFlag: primaryRoute.flag } : {})
        };
      },
      control: async (command: Record<string, unknown>) => {
        const cmdName = String(command.command ?? '');
        const payload: Record<string, unknown> = { ...command };
        if (runtimeSession.generation) {
          payload.sessionGeneration = runtimeSession.generation;
        }
        if (cmdName === 'stop') {
          vodPlaySerial += 1;
          delete payload.loadId;
          activeLive = null;
          stopLiveWatchdog();
          emitSession({ status: 'stopped' });
        } else if (cmdName !== 'window-sync' && runtimeSession.loadId && !payload.loadId) {
          payload.loadId = runtimeSession.loadId;
        }
        if (cmdName === 'pause') {
          pauseRevision += 1;
          payload.pauseRevision = pauseRevision;
        }
        const res = await invokeTauriCommand<Record<string, unknown>>('playback_control', { command: payload });
        if (cmdName !== 'window-sync' && res?.ok) {
          const nextCtrlRev = Number(runtimeSession.controlRevision ?? 0) + 1;
          if (cmdName === 'seek' && typeof res.seekRevision === 'number') {
            lastSeekRevision = res.seekRevision;
          }
          if (cmdName === 'fullscreen') {
            emitFullscreen(Boolean(command.value));
          }
          if (cmdName === 'pause') {
            emitSession({ desiredPaused: Boolean(command.value), status: command.value ? 'paused' : 'playing', controlRevision: nextCtrlRev });
          } else {
            emitSession({ controlRevision: nextCtrlRev });
          }
        }
        return res;
      },
      query: async (query: 'stats' | 'tracks' | 'load-status') => {
        const raw = await invokeTauriCommand<unknown>('playback_query', { query });
        if (query === 'tracks') return Array.isArray(raw) ? raw : [];
        if (query === 'load-status') {
          const st = (raw && typeof raw === 'object' ? raw : { loadId: '', status: 'idle' }) as Record<string, unknown>;
          if (runtimeSession.loadId && st.loadId === runtimeSession.loadId && runtimeSession.domain !== 'live') {
            if (st.status === 'ended' && runtimeSession.status !== 'ended') emitSession({ status: 'ended' });
            else if (st.status === 'failed' && runtimeSession.status !== 'failed') emitSession({ status: 'failed', error: String(st.error ?? '播放失败') });
          }
          return {
            ...st,
            domain: runtimeSession.domain,
            requestId: runtimeSession.requestId,
            sessionGeneration: runtimeSession.generation,
            sessionStatus: runtimeSession.status,
            ...(runtimeSession.loadId ? { sessionLoadId: runtimeSession.loadId } : {})
          };
        }
        const sample = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
        if (typeof sample.fullscreen === 'boolean') emitFullscreen(sample.fullscreen);
        const curLoadId = String(runtimeSession.loadId ?? '');
        const sampleSeq = Number(sample.sampleSeq ?? 0);
        const sampleSeekRev = Number(sample.seekRevision ?? 0);
        const isCurrent = Boolean(
          curLoadId
          && sample.sampleValid === true
          && typeof sample.hostEpoch === 'string' && sample.hostEpoch
          && sample.loadId === curLoadId
          && Number.isSafeInteger(sampleSeq)
          && sampleSeq >= lastSampleSeq
          && sampleSeekRev >= lastSeekRevision
        );
        if (isCurrent) {
          lastSampleSeq = sampleSeq;
          lastFreshAt = performance.now();
          lastFreshStats = { ...sample, sampleFresh: true, sampleAgeMs: 0, sampleState: 'fresh' };
        }
        const enrichedBase = isCurrent
          ? lastFreshStats!
          : (lastFreshStats && lastFreshStats.loadId === curLoadId && (performance.now() - lastFreshAt) < 12_000)
            ? { ...lastFreshStats, sampleFresh: false, sampleAgeMs: Math.round(performance.now() - lastFreshAt), sampleState: 'stale' }
            : { ...sample, sampleFresh: false, sampleState: 'pending' };
        return {
          ...enrichedBase,
          domain: runtimeSession.domain,
          requestId: runtimeSession.requestId,
          sessionGeneration: runtimeSession.generation,
          sessionStatus: runtimeSession.status,
          ...(curLoadId ? { sessionLoadId: curLoadId } : {})
        };
      },
      runtimeSession: async () => ({ ...runtimeSession }),
      claimNaturalEnd: async (value: { loadId?: string; requestId?: string; domain?: string }) => {
        const key = `${String(value?.domain ?? '')}:${String(value?.requestId ?? '')}:${String(value?.loadId ?? '')}`;
        if (!value?.loadId || !value?.requestId || claimedNaturalEnds.has(key)) return false;
        if (runtimeSession.loadId !== value.loadId || runtimeSession.requestId !== value.requestId) return false;
        claimedNaturalEnds.add(key);
        if (claimedNaturalEnds.size > 200) {
          const first = claimedNaturalEnds.values().next().value;
          if (first) claimedNaturalEnds.delete(first);
        }
        return true;
      },
      screenshot: () => invokeTauriCommand('playback_screenshot'),
      smokeLoad: async () => ({ ok: true, acceptedMs: 1, totalMs: 1 }),
      setFullscreenOverlay: (visible: boolean, stateJson?: string) =>
        invokeTauriCommand<boolean>('fullscreen_overlay_set', { visible, ...(stateJson ? { stateJson } : {}) }).catch(() => false),
      hideFullscreenOverlayTemp: () =>
        invokeTauriCommand<boolean>('fullscreen_overlay_hide_temp').catch(() => false),
      getFullscreenOverlayState: () =>
        invokeTauriCommand<string>('fullscreen_overlay_get_state').catch(() => ''),
      syncFullscreenOverlayState: (stateJson: string) =>
        invokeTauriCommand<boolean>('fullscreen_overlay_sync_state', { stateJson }).catch(() => false),
      sendFullscreenOverlayAction: (action: Record<string, unknown>) =>
        invokeTauriCommand<boolean>('fullscreen_overlay_send_action', { action }).catch(() => false),
      onFullscreenOverlayCommand: (fn: (cmd: Record<string, unknown>) => void) => {
        fullscreenOverlayCmdListeners.add(fn);
        return () => fullscreenOverlayCmdListeners.delete(fn);
      },
      onStageChanged: (fn: (value: { stage: string; message: string; error?: string; at: number }) => void) => {
        stageListeners.add(fn);
        return () => stageListeners.delete(fn);
      },
      onFullscreenChanged: (fn: (value: boolean) => void) => { fullscreenListeners.add(fn); return () => fullscreenListeners.delete(fn); },
      onRuntimeSessionChanged: (fn: (v: Record<string, unknown>) => void) => { runtimeSessionListeners.add(fn); fn({ ...runtimeSession }); return () => runtimeSessionListeners.delete(fn); },
      onOverlayAction: (fn: (value: { action: 'next'; requestId: string }) => void) => {
        overlayActionListeners.add(fn);
        return () => overlayActionListeners.delete(fn);
      }
    },
    subtitle: {
      searchOnline: (title: string, episodeName = '') => sidecar('subtitle:searchOnline', { title, episodeName }),
      downloadAndBind: (candidate: Record<string, unknown>, bindingKey: string) => sidecar('subtitle:downloadAndBind', { candidate, bindingKey }),
      pickLocal: async (bindingKey: string) => {
        const filePath = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '选择本地外挂字幕文件',
          filters: [{ name: '字幕文件 (SRT/ASS/SSA/VTT/SUP)', extensions: ['srt', 'ass', 'ssa', 'vtt', 'sup', 'sub'] }]
        });
        if (!filePath) return { canceled: true };
        const bound = await sidecar<{ ok: boolean; path: string; name: string }>('subtitle:bindLocal', { filePath, bindingKey });
        return { canceled: false, path: bound.path, name: bound.name };
      },
      bindLocal: (filePath: string, bindingKey: string) => sidecar('subtitle:bindLocal', { filePath, bindingKey }),
      getBinding: (bindingKey: string) => sidecar('subtitle:getBinding', { bindingKey }),
      clearBinding: (bindingKey: string) => sidecar('subtitle:clearBinding', { bindingKey }),
      onDropped: (fn: (paths: string[]) => void) => {
        subtitleDropListeners.add(fn);
        return () => subtitleDropListeners.delete(fn);
      }
    },
    skipMemory: {
      get: (title: string) => sidecar('skipMemory:get', { title }),
      save: (value: { title: string; introMs: number; outroMs: number; enabled: boolean }) => sidecar('skipMemory:save', value),
      clear: (title: string) => sidecar('skipMemory:clear', { title })
    },
    danmaku: {
      search: (value: { title: string; episodeName?: string; durationMs?: number; embeddedUrl?: string; force?: boolean }) =>
        sidecar('danmaku:search', value),
      renderAss: (value: { key: string; area: string; alphaPercent: number; fontSize: number; speedPercent: number; filterSpecial: boolean; offsetMs: number }) =>
        sidecar('danmaku:renderAss', value),
      importFile: async () => {
        const filePath = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '导入本地弹幕文件',
          filters: [{ name: '弹幕文件 (XML/JSON)', extensions: ['xml', 'json'] }]
        });
        if (!filePath) return { canceled: true };
        const res = await sidecar<{ key: string; count: number; label: string }>('danmaku:importFile', { filePath });
        return { canceled: false, ...res };
      },
      importUrl: (url: string) => sidecar('danmaku:importUrl', { url })
    },
    vodFavorites: {
      list: async () => {
        const res = await sidecar<{ items?: Record<string, unknown>[] }>('vodFavorites:list');
        if (!res || !Array.isArray(res.items)) return res;
        return {
          ...res,
          items: res.items.map(item => rewriteCardImages(item, String(item.sourceId ?? 'fav')))
        };
      },
      mutate: (value: Record<string, unknown>) => sidecar('vodFavorites:mutate', value),
      import: (value: unknown) => sidecar('vodFavorites:import', { value }),
      recovery: () => sidecar('vodFavorites:recovery')
    },
    history: {
      list: async (limit = 20) => {
        const rows = await sidecar<Record<string, unknown>[]>('history:list', { limit });
        return Array.isArray(rows) ? rows.map(row => rewriteCardImages(row, String(row.sourceId ?? 'history'))) : [];
      },
      updateProgress: (id: string, position: number, duration: number) => sidecar('history:updateProgress', { id, position, duration }),
      remove: (id: string) => sidecar('history:remove', { id }),
      clear: () => sidecar('history:clear')
    },
    reservation: {
      list: () => sidecar('reservation:list'),
      save: (value: Record<string, unknown>) => sidecar('reservation:save', value),
      remove: (id: string) => sidecar('reservation:remove', { id })
    },
    settings: {
      list: () => invokeTauriCommand<Record<string, string>>('settings_list'),
      set: async (key: string, value: string) => {
        const ok = await invokeTauriCommand<boolean>('settings_set', { key, value });
        if (ok) {
          const all = await invokeTauriCommand<Record<string, string>>('settings_list').catch(() => ({}));
          for (const fn of appearanceListeners) {
            try { fn(all); } catch { /* listener best-effort */ }
          }
        }
        return ok;
      },
      onAppearanceChanged: (fn: (values: Record<string, string>) => void) => {
        appearanceListeners.add(fn);
        return () => appearanceListeners.delete(fn);
      }
    },
    cache: {
      stats: () => sidecar('cache:stats'),
      clear: (namespace?: string) => sidecar('cache:clear', namespace ? { namespace } : {})
    },
    diagnostics: {
      dashboard: () => sidecar('diagnostics:dashboard').catch(() => invokeTauriCommand('diagnostics_dashboard')),
      get: () => sidecar('diagnostics:get'),
      events: (limit = 20) => sidecar('diagnostics:events', { limit }),
      selfTestItem: (index: number) => sidecar('diagnostics:selfTestItem', { index }),
      export: async () => {
        flushPerfQueue();
        const savePath = await invokeTauriCommand<string | null>('dialog_save_file', {
          title: '导出诊断包',
          defaultName: `Free-New-Desk-Diagnostics-${new Date().toISOString().slice(0, 10)}.zip`,
          filters: [{ name: 'ZIP 压缩包', extensions: ['zip'] }]
        });
        if (!savePath) return { canceled: true };
        return sidecar('diagnostics:export', { savePath });
      },
      recordPerformance: async (metric: string, value: number) => {
        if (metric === 'surfaceTraceFlush') {
          flushPerfQueue();
          return true;
        }
        perfQueue.push({ metric, value });
        if (perfQueue.length >= 20) {
          flushPerfQueue();
        } else if (!perfFlushTimer) {
          perfFlushTimer = setTimeout(flushPerfQueue, 2_000);
        }
        return true;
      }
    },
    maintenance: {
      openPath: (kind: string) => invokeTauriCommand('shell_open_path', { kind })
    },
    companion: {
      status: () => sidecar('companion:status'),
      save: (input: { enabled: boolean; endpoint: string; token?: string; clearToken?: boolean }) => sidecar('companion:save', input),
      adbForward: (serial?: string) => sidecar('companion:adbForward', serial ? { serial } : {}),
      adbInstall: (serial?: string) => sidecar('companion:adbInstall', serial ? { serial } : {}),
      openApkFolder: () => invokeTauriCommand('shell_open_path', { kind: 'companion' }),
      localHostStatus: () => sidecar('companion:localHostStatus'),
      localHostStart: async (input: { memoryMb?: number } = {}) => {
        const res = await sidecar('companion:localHostStart', input);
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      localHostStop: async () => {
        const res = await sidecar('companion:localHostStop');
        emitSourcesChanged();
        return res;
      },
      localHostRestart: async (input: { memoryMb?: number } = {}) => {
        const res = await sidecar('companion:localHostRestart', input);
        emitSourcesChanged();
        emitHealthChanged(true);
        return res;
      },
      localHostInstallStart: (input: { installDir?: string } = {}) =>
        sidecar('companion:localHostInstallStart', input),
      localHostInstallPause: () => sidecar('companion:localHostInstallPause'),
      localHostInstallCancel: () => sidecar('companion:localHostInstallCancel'),
      localHostPickInstallDir: async () => {
        const dir = await invokeTauriCommand<string | null>('dialog_pick_folder', {
          title: '选择本机无头安卓引擎安装目录（建议选择剩余空间充足的盘符）'
        });
        if (!dir) return { canceled: true };
        const status = await sidecar('companion:localHostSetInstallDir', { dir });
        return { canceled: false, status };
      },
      localHostImportSdkDir: async () => {
        const path = await invokeTauriCommand<string | null>('dialog_pick_folder', {
          title: '选择已有的 Android SDK 根目录（含 emulator / platform-tools）'
        });
        if (!path) return { canceled: true };
        return sidecar('companion:localHostImportSdk', { path });
      },
      localHostImportOfflineZip: async () => {
        const path = await invokeTauriCommand<string | null>('dialog_open_file', {
          title: '选择本机安卓引擎离线压缩包 (.zip)',
          filters: [{ name: '离线引擎压缩包 (ZIP)', extensions: ['zip'] }]
        });
        if (!path) return { canceled: true };
        return sidecar('companion:localHostImportSdk', { path });
      },
      localHostCleanupManaged: () => sidecar('companion:localHostCleanupManaged'),
      localHostEnableWhpx: () => sidecar('companion:localHostEnableWhpx'),
      localHostAllowFirewall: () => sidecar('companion:localHostAllowFirewall'),
      dialogSnapshot: () => sidecar('companion:dialogSnapshot'),
      dialogClick: (nodeId: string) => sidecar('companion:dialogClick', { nodeId }),
      dialogSubmit: (inputs: Record<string, string>, clickNodeId?: string) =>
        sidecar('companion:dialogSubmit', { inputs, ...(clickNodeId ? { clickNodeId } : {}) }),
      dialogDismiss: () => sidecar('companion:dialogDismiss')
    },
    update: {
      check: (channel: 'stable' | 'daily' = 'stable') => sidecar('update:check', { channel }),
      openReleases: () => invokeTauriCommand<boolean>('shell_open_external', { url: 'https://github.com/cwe88108/free-new-desk-public/releases' }),
      authorization: async () => null,
      authorize: async () => { throw new Error('公开版无需授权'); },
      forgetAuthorization: async () => { throw new Error('公开版无需授权'); },
      openAuthorization: async () => false
    }
  };

  (window as unknown as Record<string, unknown>).desktop = tauriBridge;
  return 'tauri';
}

// Execute eagerly on module evaluation (imported first by main.ts) before any store reads `window.desktop`.
installTauriDesktopShimIfNeeded();
