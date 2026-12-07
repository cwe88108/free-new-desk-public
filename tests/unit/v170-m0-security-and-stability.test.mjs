import assert from 'node:assert/strict';
import http from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import test from 'node:test';
import { gzipSync } from 'node:zlib';
import { inspectJar } from '../../services/source-engine/dist/jar-inspector.js';
import { assertSafeDrpyUrl } from '../../services/source-engine/dist/drpy-engine-manager.js';
import { ProxyService } from '../../services/proxy-service/dist/index.js';
import { createRuntimeShim } from '../../packages/catvod-runtime-shim/dist/index.js';
import { DataService } from '../../services/data-service/dist/index.js';
import { DiskCache } from '../../apps/desktop/dist/main/cache-service.js';

test('M0: inspectJar rejects spoofed central directory signature in raw non-ZIP bytes', () => {
  const spoofed = Buffer.concat([
    Buffer.from('not-a-real-zip'),
    Buffer.from([0x50, 0x4b, 0x01, 0x02]),
    Buffer.alloc(42),
    Buffer.from('classes.dex')
  ]);
  const result = inspectJar(spoofed);
  assert.equal(result.kind, 'INVALID');
});

test('M0: assertSafeDrpyUrl blocks IPv4-mapped IPv6 hex, NAT64, and 6to4 private targets', () => {
  assert.throws(() => assertSafeDrpyUrl('http://[::ffff:127.0.0.1]/test'), /DRPY_REQ_BLOCKED/);
  assert.throws(() => assertSafeDrpyUrl('http://[::ffff:7f00:1]/test'), /DRPY_REQ_BLOCKED/);
  assert.throws(() => assertSafeDrpyUrl('http://[::ffff:a9fe:a9fe]/latest/meta-data/'), /DRPY_REQ_BLOCKED/);
  assert.throws(() => assertSafeDrpyUrl('http://[64:ff9b::127.0.0.1]/test'), /DRPY_REQ_BLOCKED/);
  assert.throws(() => assertSafeDrpyUrl('http://[2002:7f00:0001::1]/test'), /DRPY_REQ_BLOCKED/);
});

test('M0: ProxyService blocks metadata host, self-recursion, private targets when enabled, and enforces auth', async () => {
  const proxy = new ProxyService({ blockPrivateAddresses: true });
  const { token } = await proxy.start();
  const auth = { headers: { authorization: `Bearer ${token}` } };
  try {
    const unauthorized = await fetch(proxy.url('https://example.invalid/video.mp4'));
    assert.equal(unauthorized.status, 401);

    const meta = await fetch(proxy.url('http://169.254.169.254/latest/meta-data/'), auth);
    assert.equal(meta.status, 502);
    assert.match(await meta.text(), /blocked/i);

    const loopback = await fetch(proxy.url('http://127.0.0.1:1/secret'), auth);
    assert.equal(loopback.status, 502);
    assert.match(await loopback.text(), /blocked/i);

    const selfUrl = proxy.url('https://example.invalid/video.mp4');
    const recursive = await fetch(proxy.url(selfUrl), auth);
    assert.equal(recursive.status, 502);
    assert.match(await recursive.text(), /recursive/i);
  } finally {
    await proxy.stop();
  }
});

test('M0: catvod-runtime-shim pako guards against oversized zip bomb decompression', () => {
  const shim = createRuntimeShim({
    fetchText: async () => '',
    sourceId: 'm0-test'
  });
  const payload = gzipSync(Buffer.alloc(17 * 1024 * 1024, 0x41));
  assert.throws(() => shim.pako.ungzip(payload), /16 MiB|output|limit|maxOutputLength|Cannot create/i);
});

test('M0: DiskCache ignores NaN maxBytes without wiping existing entries', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'fnd-m0-cache-'));
  try {
    const cache = new DiskCache(dir, Number.NaN);
    await cache.init();
    await cache.put('demo', 'key1', Buffer.from('hello-cache'), 'text/plain', 60_000);
    cache.setMaxBytes(Number.NaN);
    await cache.prune();
    const hit = await cache.get('demo', 'key1');
    assert.equal(hit?.data.toString('utf8'), 'hello-cache');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('M0: DataService clamps negative music track page limit and purges source credentials on remove', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'fnd-m0-data-'));
  const data = new DataService(path.join(dir, 'app.db'));
  try {
    const page = data.listMusicTracksPage(undefined, '', -1);
    assert.ok(Array.isArray(page));
    const source = {
      id: 'ms-cred-test',
      kind: 'webdav',
      name: 'NAS Test',
      root: 'https://nas.example.invalid/music',
      enabled: true,
      credentialRef: 'nas-secret-ref',
      scanState: 'idle',
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString()
    };
    data.saveMusicSource(source);
    data.setSetting('music.credential.nas-secret-ref', 'encrypted-blob');
    assert.equal(data.getSetting('music.credential.nas-secret-ref'), 'encrypted-blob');
    data.removeMusicSource('ms-cred-test');
    assert.equal(data.getSetting('music.credential.nas-secret-ref'), '');
  } finally {
    data.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('M0: renderer regression guards for CommandPalette and AppIcon', () => {
  const palette = readFileSync(path.resolve('apps/desktop/src/renderer/components/CommandPalette.vue'), 'utf8');
  assert.match(palette, /id:'nav-home'[^}]*close\(\)/);
  assert.match(palette, /@keydown\.stop="onKeydown"/);
  const icon = readFileSync(path.resolve('apps/desktop/src/renderer/components/AppIcon.vue'), 'utf8');
  assert.match(icon, /'action-list':/);
  assert.match(icon, /Object\.hasOwn\(ICON_BODY/);
});

test('M1: C++ PlayerHost and smb-helper enforce PID check, strict JSON escape, SHM SeqLock, and RAII secret wiping', () => {
  const pipeCpp = readFileSync(path.resolve('native/player-host/src/named_pipe_server.cpp'), 'utf8');
  assert.match(pipeCpp, /GetNamedPipeClientProcessId/);
  assert.match(pipeCpp, /ResetEvent\(event\)/);
  assert.match(pipeCpp, /256\s*\*\s*1024/);
  const mainCpp = readFileSync(path.resolve('native/player-host/src/main.cpp'), 'utf8');
  assert.match(mainCpp, /\\u00/);
  assert.match(mainCpp, /std::isfinite\(\*x\)/);
  assert.match(mainCpp, /g_sharedState\.publish/);
  assert.match(mainCpp, /GetClientRect\(parent,&parentClient\)/);
  const mpvCpp = readFileSync(path.resolve('native/player-host/src/mpv_loader.cpp'), 'utf8');
  assert.match(mpvCpp, /"auto-window-resize","no"/);
  assert.match(mpvCpp, /"keepaspect-window","no"/);
  assert.match(mpvCpp, /allowed_extensions=ALL/);
  assert.match(mpvCpp, /"network-timeout","15"/);
  const parityCss = readFileSync(path.resolve('apps/desktop/src/renderer/parity.css'), 'utf8');
  assert.doesNotMatch(parityCss, /\.live-preview\{[^}]*min-height:360px/);
  const liveVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/LiveView.vue'), 'utf8');
  assert.match(liveVue, /watch\(previewSurface/);
  const smbCpp = readFileSync(path.resolve('native/player-host/src/smb_helper.cpp'), 'utf8');
  assert.match(smbCpp, /struct SecretWiper/);
  assert.match(smbCpp, /SecureZeroMemory/);
});

test('M1/M2: Spring UI defaults, runtime trimming, and Route A Tauri 2 host skeleton are wired', () => {
  const appearanceTs = readFileSync(path.resolve('apps/desktop/src/renderer/appearance.ts'), 'utf8');
  assert.match(appearanceTs, /'ui\.season':\s*'spring'/);
  const vodVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/VodView.vue'), 'utf8');
  assert.match(vodVue, /vod-without-detail/);
  const prepScript = readFileSync(path.resolve('scripts/prepare-runtime-workspaces.mjs'), 'utf8');
  assert.match(prepScript, /rendererOrBuildOnly/);
  const tauriMain = readFileSync(path.resolve('apps/desktop-tauri/src/main.rs'), 'utf8');
  assert.match(tauriMain, /fnd-image/);
  assert.match(tauriMain, /migrate_electron_credentials_if_needed/);
  const tauriShm = readFileSync(path.resolve('apps/desktop-tauri/src/player_shm.rs'), 'utf8');
  assert.match(tauriShm, /0x464E_4453/);
});

test('M2: Route A Node sidecar boots cleanly and serves NDJSON RPC over stdio', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'fnd-route-a-sidecar-'));
  const entry = path.resolve('scripts/route-a-sidecar.mjs');
  const child = spawn(process.execPath, [entry], {
    env: { ...process.env, FND_USER_DATA_DIR: dir },
    stdio: ['pipe', 'pipe', 'pipe']
  });
  try {
    const rl = readline.createInterface({ input: child.stdout });
    const nextLine = () => new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Sidecar response timeout')), 20_000);
      rl.once('line', line => { clearTimeout(timer); resolve(JSON.parse(line)); });
    });

    child.stdin.write(`${JSON.stringify({ id: 'ping-1', method: 'sidecar:ping', params: {} })}\n`);
    const ping = await nextLine();
    assert.equal(ping.id, 'ping-1');
    assert.equal(ping.result.ok, true);
    assert.ok(ping.result.dbVersion >= 16);

    child.stdin.write(`${JSON.stringify({ id: 'src-1', method: 'source:list', params: {} })}\n`);
    const sources = await nextLine();
    assert.equal(sources.id, 'src-1');
    assert.ok(Array.isArray(sources.result));

    child.stdin.write(`${JSON.stringify({ id: 'fav-1', method: 'vodFavorites:list', params: {} })}\n`);
    const favs = await nextLine();
    assert.equal(favs.id, 'fav-1');
    assert.ok(favs.result && typeof favs.result === 'object');

    const rpc = async (id, method, params = {}) => {
      child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
      const res = await nextLine();
      assert.equal(res.id, id);
      assert.equal(res.error, undefined, `RPC ${method} failed: ${res.error?.message}`);
      return res.result;
    };

    // 1. config:importText (JSON paste)
    const sampleJson = JSON.stringify({
      sites: [{ key: 'demo_vod', name: '演示点播源', type: 1, api: 'https://example.invalid/api.php/provide/vod/' }],
      lives: [{ name: '演示直播', type: 0, url: 'https://example.invalid/live.m3u' }]
    });
    const textImport = await rpc('cfg-text', 'config:importText', { text: sampleJson });
    assert.equal(textImport.sources.length, 1);
    assert.equal(textImport.liveSources.length, 1);
    assert.ok(Array.isArray(textImport.warnings));
    assert.ok(textImport.importGroupId);

    // 2. config:importFile (local JSON file)
    const jsonPath = path.join(dir, 'local-config.json');
    writeFileSync(jsonPath, JSON.stringify({
      sites: [{ key: 'file_vod', name: '本地JSON点播', type: 1, api: 'https://example.invalid/file.json' }]
    }), 'utf8');
    const fileImport = await rpc('cfg-file', 'config:importFile', { filePath: jsonPath });
    assert.equal(fileImport.canceled, false);
    assert.equal(fileImport.result.sources.length, 1);

    // 3. live:importFile + live:channels
    const m3uPath = path.join(dir, 'sample.m3u');
    writeFileSync(m3uPath, '#EXTM3U\n#EXTINF:-1 group-title="央视",CCTV-1\nhttps://example.invalid/cctv1.m3u8\n', 'utf8');
    const liveImport = await rpc('live-file', 'live:importFile', { filePath: m3uPath });
    assert.equal(liveImport.canceled, false);
    assert.equal(liveImport.channelCount, 1);
    const liveGroups = await rpc('live-ch', 'live:channels', { sourceId: liveImport.source.id });
    assert.equal(liveGroups.length, 1);
    assert.equal(liveGroups[0].channels[0].name, 'CCTV-1');

    // 4. source:executableStatus + source:removeImportGroup
    const execStatus = await rpc('exec-st', 'source:executableStatus');
    assert.ok(Array.isArray(execStatus) && execStatus.length >= 2);
    const removedGroup = await rpc('rm-grp', 'source:removeImportGroup', { importGroupId: textImport.importGroupId });
    assert.equal(removedGroup.importGroupId, textImport.importGroupId);

    // 5. cache:stats + diagnostics:get + selfTestItem + real ZIP diagnostics:export
    const cacheStats = await rpc('cache-st', 'cache:stats');
    assert.equal(typeof cacheStats.bytes, 'number');
    const diag = await rpc('diag-get', 'diagnostics:get');
    assert.equal(diag.appVersion, '1.8.0');
    const self0 = await rpc('diag-st0', 'diagnostics:selfTestItem', { index: 0 });
    assert.equal(self0.ok, true);
    const zipPath = path.join(dir, 'diagnostics-export.zip');
    const exported = await rpc('diag-zip', 'diagnostics:export', { savePath: zipPath });
    assert.equal(exported.canceled, false);
    assert.equal(exported.path, zipPath);
    assert.ok(statSync(zipPath).size > 100);

    // 6. history:add -> history:list -> history:updateProgress + live:searchChannels + cancelAggregateSearch
    const addedHist = await rpc('hist-add', 'history:add', {
      sourceId: 'file_vod',
      sourceName: '本地JSON点播',
      videoId: 'v100',
      videoName: '测试电影',
      episodeName: '第1集',
      flag: '线路1',
      episodeId: 'ep-1',
      url: 'https://example.invalid/demo.m3u8',
      episodes: [{ flag: '线路1', id: 'ep-1', name: '第1集' }]
    });
    assert.ok(addedHist.id);
    await rpc('hist-prog', 'history:updateProgress', { id: addedHist.id, position: 42, duration: 120 });
    const histList = await rpc('hist-list', 'history:list', { limit: 20 });
    assert.equal(histList.length, 1);
    assert.equal(histList[0].position, 42);
    assert.equal(histList[0].episodes.length, 1);
    const liveFound = await rpc('live-search', 'live:searchChannels', { keyword: 'CCTV' });
    assert.equal(liveFound.length, 1);
    assert.equal(liveFound[0].name, 'CCTV-1');
    const cancelOk = await rpc('search-cancel', 'source:cancelAggregateSearch');
    assert.equal(cancelOk, true);

    // 7. V1.8.0 full parity: performance metrics, music diagnostics, manual artwork, network validation
    const perfOk = await rpc('diag-perf', 'diagnostics:recordPerformance', {
      entries: [
        { metric: 'vod.search.ms', value: 42 },
        { metric: 'vod.search.ms', value: 68 },
        { metric: 'live.preview.attach.ms', value: 18 }
      ]
    });
    assert.equal(perfOk, true);
    const syncDiagOk = await rpc('music-sync-diag', 'music:syncDiagnostics', { activeTrack: 'demo', queueLength: 3 });
    assert.equal(syncDiagOk, true);
    const zipWithPerfPath = path.join(dir, 'diagnostics-export-perf.zip');
    const exportedPerf = await rpc('diag-zip-2', 'diagnostics:export', { savePath: zipWithPerfPath });
    assert.equal(exportedPerf.canceled, false);
    const zipBytes = readFileSync(zipWithPerfPath);
    assert.ok(zipBytes.includes(Buffer.from('performance-runtime.json')), 'ZIP should include performance-runtime.json');
    assert.ok(zipBytes.includes(Buffer.from('music-runtime.json')), 'ZIP should include music-runtime.json');

    const png1x1 = Buffer.from(
      '89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000a49444154789c63000100000500010d0a2db40000000049454e44ae426082',
      'hex'
    );
    const pngPath = path.join(dir, 'artist-cover.png');
    writeFileSync(pngPath, png1x1);
    const artUrl = await rpc('music-art-choose', 'music:chooseArtwork', { filePath: pngPath, artist: '测试歌手' });
    assert.match(String(artUrl), /^data:image\/png;base64,/);
    const artistArt = await rpc('music-art-get', 'music:artistArtwork', { name: '测试歌手' });
    assert.equal(artistArt.provider, '用户指定');
    assert.equal(artistArt.url, artUrl);

    child.stdin.write(`${JSON.stringify({ id: 'net-bad', method: 'music:addNetworkSource', params: { kind: 'webdav', name: 'Bad', root: 'ftp://127.0.0.1/music' } })}\n`);
    const badNet = await nextLine();
    assert.equal(badNet.id, 'net-bad');
    assert.ok(badNet.error && /HTTP|HTTPS|WebDAV/i.test(badNet.error.message));

    rl.close();
    child.stdin.end();
    await new Promise(resolve => child.once('exit', resolve));
  } finally {
    if (!child.killed) child.kill();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('V1.8.0: Route A bridge & Rust host have zero remaining feature stubs', () => {
  const bridgeTs = readFileSync(path.resolve('apps/desktop/src/renderer/desktop-bridge.ts'), 'utf8');
  assert.doesNotMatch(bridgeTs, /noopUnsub/);
  assert.doesNotMatch(bridgeTs, /后续版本实现/);
  assert.match(bridgeTs, /playback_sniff_url/);
  assert.match(bridgeTs, /cred_protect/);
  assert.match(bridgeTs, /claimNaturalEnd/);
  assert.match(bridgeTs, /recordPerformance/);
  assert.match(bridgeTs, /fnd:navigate/);
  const tauriMain = readFileSync(path.resolve('apps/desktop-tauri/src/main.rs'), 'utf8');
  assert.match(tauriMain, /TrayIconBuilder/);
  assert.match(tauriMain, /playback_sniff_url/);
  assert.match(tauriMain, /cred_protect/);
  assert.match(tauriMain, /async fn app_open_config_web_dialog/);
  assert.match(tauriMain, /async fn app_new_window/);
  assert.match(tauriMain, /window\.label\(\)\s*==\s*"main"/);
  const companionBridge = readFileSync(path.resolve('native/android-companion/app/src/main/java/org/freenewdesk/companion/SpiderRuntimeBridge.java'), 'utf8');
  assert.match(companionBridge, /extractSecondaryLoader/);
  assert.match(companionBridge, /QuickJSLoader/);
  assert.match(companionBridge, /syncProxyBridge/);
  const companionHttp = readFileSync(path.resolve('native/android-companion/app/src/main/java/org/freenewdesk/companion/SpiderProxyHttpServer.java'), 'utf8');
  assert.match(companionHttp, /"ck"\.equals\(params\.get\("do"\)\)/);
  assert.match(companionHttp, /"POST"\.equals\(method\)/);
  assert.match(companionHttp, /"cookie", "authorization"/);
  const sidecarJs = readFileSync(path.resolve('scripts/route-a-sidecar.mjs'), 'utf8');
  assert.match(sidecarJs, /isWatermarkOrJunkLyrics/);
  assert.match(sidecarJs, /queryNeteaseLyrics/);
  assert.match(sidecarJs, /fetchRemoteConfigText/);
  assert.match(sidecarJs, /'okhttp\/3\.15'/);
  assert.match(sidecarJs, /Promise\.race\(\[work, hardTimeout\]\)/);
  const musicVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/MusicView.vue'), 'utf8');
  assert.match(musicVue, /lyricsLoading/);
  assert.match(musicVue, /watch\(section,/);
  const settingsVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/SettingsView.vue'), 'utf8');
  assert.match(settingsVue, /sec-companion/);
  assert.match(settingsVue, /adbForwardCompanion/);
  assert.match(bridgeTs, /export function buildVodRoutePlan/);
  assert.match(bridgeTs, /suppressFailEmit/);
});

test('V1.8.0: buildVodRoutePlan orders primary route first and matches same-episode fallback flags', async () => {
  const { buildVodRoutePlan } = await import('../../apps/desktop/src/renderer/desktop-bridge.ts');
  const episodes = [
    { flag: '线路二 (点击换线)', id: 'nby-ep1', name: '第01集' },
    { flag: '线路二 (点击换线)', id: 'nby-ep2', name: '第02集' },
    { flag: '线路三', id: 'lf-ep1', name: '第1集' },
    { flag: '线路三', id: 'lf-ep2', name: '第2集' },
    { flag: '线路四', id: 'ff-ep1', name: '01' },
    { flag: '线路四', id: 'ff-ep2', name: '02' }
  ];
  const plan = buildVodRoutePlan({
    flag: '线路二 (点击换线)',
    episodeId: 'nby-ep2',
    episodeName: '第02集',
    episodeListJson: JSON.stringify(episodes)
  });
  assert.equal(plan.length, 3);
  assert.deepEqual(plan.map(r => [r.flag, r.episodeId]), [
    ['线路二 (点击换线)', 'nby-ep2'],
    ['线路三', 'lf-ep2'],
    ['线路四', 'ff-ep2']
  ]);

  const singleMoviePlan = buildVodRoutePlan({
    flag: '线路1(nby)',
    episodeId: 'm1',
    episodeName: 'HD中字',
    episodeListJson: JSON.stringify([
      { flag: '线路1(nby)', id: 'm1', name: 'HD中字' },
      { flag: '线路2(lz)', id: 'm2', name: '蓝光正片' }
    ])
  });
  assert.deepEqual(singleMoviePlan.map(r => r.episodeId), ['m1', 'm2']);

  const disabledPlan = buildVodRoutePlan({
    flag: '线路1(nby)',
    episodeId: 'm1',
    episodeName: 'HD中字',
    disableAutoRouteFallback: true,
    episodeListJson: JSON.stringify([
      { flag: '线路1(nby)', id: 'm1', name: 'HD中字' },
      { flag: '线路2(lz)', id: 'm2', name: '蓝光正片' }
    ])
  });
  assert.equal(disabledPlan.length, 1);
});

test('V1.8.0: extractLocalConfigUrl and rewriteCompanionLanUrlsInPayload support config center web popup without QR', async () => {
  const { extractLocalConfigUrl } = await import('../../apps/desktop/src/renderer/desktop-bridge.ts');
  const { rewriteCompanionLanUrlsInPayload, unwrapLocalProxyDirectUrl } = await import('../../services/source-engine/dist/android-companion-adapter.js');

  assert.equal(
    unwrapLocalProxyDirectUrl('http://127.0.0.1:34595/kaiser?url=https%3A%2F%2Fdl-pc-zb.drive.quark.cn%2Ftest.mp4&thread=16'),
    'https://dl-pc-zb.drive.quark.cn/test.mp4'
  );
  assert.equal(unwrapLocalProxyDirectUrl('http://127.0.0.1:18765/proxy?do=pan&url=https%3A%2F%2Fexample.com%2Fa'), null);

  const { normalizeSpiderDetail, normalizeSpiderPlay } = await import('../../services/source-engine/dist/result-normalizer.js');
  assert.throws(
    () => normalizeSpiderDetail(JSON.stringify({ list: [], msg: '蜗牛影视未登录，请先到配置中心登录或填写 Cookie' }), '1'),
    /蜗牛影视未登录/
  );
  assert.throws(
    () => normalizeSpiderPlay(JSON.stringify({ list: [], msg: '[pan139](original) 请先在配置中心登录移动云盘' })),
    /请先在配置中心登录移动云盘/
  );

  const { parseTVBoxConfigV2 } = await import('../../packages/tvbox-config/dist/index.js');
  const rawJsonWithCtrl = '{\n  "spider": "https://example.invalid/Bili.jar",\n  "lives": [{"name": "少儿", "type": 0, "url": "\thttps://example.invalid/live.txt"}],\n  "sites": [{"key": "kids", "name": "兔小贝", "type": 3, "api": "csp_XYQHiker"}]\n}';
  const pngWrapped = `\u0089PNG\r\n\u001a\nFAKE**NOISE_BEFORE_IEND**IENDdOSgoCvw**${Buffer.from(rawJsonWithCtrl, 'utf8').toString('base64')}`;
  const parsedWrapped = parseTVBoxConfigV2(pngWrapped);
  assert.equal(parsedWrapped.sources.length, 1);
  assert.equal(parsedWrapped.sources[0].name, '兔小贝');
  assert.equal(parsedWrapped.liveSources.length, 1);

  assert.equal(
    extractLocalConfigUrl('请在浏览器打开网页配置中心：http://192.168.1.100:19988/config 完成网盘配置'),
    'http://192.168.1.100:19988/config'
  );
  assert.equal(
    extractLocalConfigUrl('http://127.0.0.1:18765/proxy?do=pan&action=config'),
    'http://127.0.0.1:18765/proxy?do=pan&action=config'
  );
  assert.equal(extractLocalConfigUrl('官网地址：https://example.com/config'), null);

  const rewritten = rewriteCompanionLanUrlsInPayload(
    JSON.stringify({ vod_content: '配置页 http://127.0.0.1:19988/config 或 proxy://do=pan&action=config' }),
    { enabled: true, endpoint: 'http://192.168.1.100:18765', token: 'tok123' },
    'Wexconfig'
  );
  assert.match(rewritten, /http:\/\/192\.168\.1\.100:19988\/config/);
  assert.match(rewritten, /http:\/\/192\.168\.1\.100:18765\/proxy\?do=pan&action=config/);
});

test('V1.8.0: Android Companion routes T3_JAR end-to-end across home, category, detail, search, and proxy play', async () => {
  const token = 'test-companion-token-123456';
  const calls = [];
  const server = http.createServer((req, res) => {
    if (req.headers.authorization !== `Bearer ${token}`) {
      res.writeHead(401, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: 'unauthorized' }));
      return;
    }
    const chunks = [];
    req.on('data', c => chunks.push(c));
    req.on('end', () => {
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      calls.push(body.method);
      let payload = { ok: true };
      if (body.method === 'capabilities') {
        payload = { ok: true, protocol: 2, runtime: 'android-art', apiLevel: 34, device: 'Mock Android', abis: ['arm64-v8a'], loadedJars: 1, activeSpiders: 1 };
      } else if (body.method === 'spider/init') {
        assert.equal(body.className, 'com.github.catvod.spider.AppV7Amns');
        payload = { ok: true, sourceId: body.sourceId };
      } else if (body.method === 'spider/home') {
        payload = { ok: true, data: JSON.stringify({ class: [{ type_id: '1', type_name: '电影' }], list: [{ vod_id: 'v1', vod_name: '测试大片', vod_pic: 'https://example.invalid/p.jpg' }] }) };
      } else if (body.method === 'spider/category') {
        payload = { ok: true, data: JSON.stringify({ page: 1, pagecount: 1, list: [{ vod_id: 'v1', vod_name: '测试大片' }] }) };
      } else if (body.method === 'spider/detail') {
        // Deliberately omit vod_id and vod_name to verify fallback normalization
        payload = { ok: true, data: JSON.stringify({ list: [{ vod_play_from: '伴侣专线', vod_play_url: '第1集$ep1' }] }) };
      } else if (body.method === 'spider/search') {
        payload = { ok: true, data: JSON.stringify({ list: [{ vod_id: 'v1', vod_name: '测试大片' }] }) };
      } else if (body.method === 'spider/play') {
        // Verify JSON-stringified header + multi-quality array + proxy & local-forward rewrite
        payload = {
          ok: true,
          data: JSON.stringify({
            parse: 0,
            format: 'application/dash+xml',
            header: JSON.stringify({ Referer: 'https://example.invalid/', 'User-Agent': 'FndTest/1.0' }),
            url: ['1440p', 'proxy://do=demo&id=ep1', '1080p', 'http://127.0.0.1:2626/p/test']
          })
        };
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(payload));
    });
  });

  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  const endpoint = `http://127.0.0.1:${addr.port}`;
  const dir = mkdtempSync(path.join(os.tmpdir(), 'fnd-companion-e2e-'));
  const entry = path.resolve('scripts/route-a-sidecar.mjs');
  const child = spawn(process.execPath, [entry], {
    env: { ...process.env, FND_USER_DATA_DIR: dir },
    stdio: ['pipe', 'pipe', 'pipe']
  });
  try {
    const rl = readline.createInterface({ input: child.stdout });
    const rpc = (id, method, params = {}) => new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error(`timeout ${method}`)), 15_000);
      rl.once('line', line => {
        clearTimeout(t);
        const msg = JSON.parse(line);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      });
      child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
    });

    await rpc('save-src', 'source:save', {
      id: 'jar_amns_demo',
      name: 'Android DEX 测试源',
      kind: 'T3_JAR',
      endpoint: 'csp_AppV7Amns',
      jar: 'https://example.invalid/demo.jar;md5;0123456789abcdef0123456789abcdef',
      ext: 'AppV7Demo',
      enabled: true,
      trust: 'trusted'
    });

    const saved = await rpc('comp-save', 'companion:save', { enabled: true, endpoint, token });
    assert.equal(saved.probe.ok, true);
    assert.equal(saved.probe.apiLevel, 34);

    const status = await rpc('comp-st', 'companion:status');
    assert.equal(status.config.enabled, true);
    assert.equal(status.probe.ok, true);

    const home = await rpc('c-home', 'source:home', { sourceId: 'jar_amns_demo' });
    assert.equal(home.categories[0].name, '电影');
    assert.equal(home.items[0].name, '测试大片');

    const cat = await rpc('c-cat', 'source:category', { sourceId: 'jar_amns_demo', categoryId: '1', page: 1 });
    assert.equal(cat.items[0].id, 'v1');

    const detail = await rpc('c-det', 'source:detail', { sourceId: 'jar_amns_demo', ids: ['v1'] });
    assert.equal(detail.episodes[0].flag, '伴侣专线');

    const searched = await rpc('c-sea', 'source:search', { sourceId: 'jar_amns_demo', keyword: '测试' });
    assert.equal(searched.items[0].id, 'v1');

    const agg = await rpc('c-agg', 'source:aggregateSearch', { keyword: '测试' });
    assert.equal(agg.length, 1);
    assert.equal(agg[0].sourceId, 'jar_amns_demo');
    assert.equal(agg[0].status, 'success');
    assert.equal(agg[0].items[0].id, 'v1');

    const play = await rpc('c-play', 'source:resolvePlay', { sourceId: 'jar_amns_demo', flag: '伴侣专线', episodeId: 'ep1' });
    assert.ok(play.url.startsWith(`${endpoint}/proxy/stream.mpd?do=demo&id=ep1&_fnd_source=jar_amns_demo&_fnd_token=${token}`), `unexpected play url: ${play.url}`);
    assert.equal(play.headers?.Referer, 'https://example.invalid/');
    assert.equal(play.candidates.length, 2);
    assert.ok(play.candidates[1].url.startsWith(`${endpoint}/local-forward/stream.mpd?_fnd_port=2626`), `unexpected second candidate: ${play.candidates[1].url}`);
    assert.ok(calls.includes('spider/init') && calls.includes('spider/play'));

    rl.close();
    child.stdin.end();
    await new Promise(resolve => child.once('exit', resolve));
  } finally {
    if (!child.killed) child.kill();
    server.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('V1.8.0: TVBox source ordering preserves config order and applies smart ordering for unordered sources', async () => {
  const { parseTVBoxConfigV2 } = await import('../../packages/tvbox-config/dist/index.js');
  const { DataService } = await import('../../services/data-service/dist/index.js');

  const cfg = JSON.stringify({
    spider: 'https://example.invalid/spider.jar',
    sites: [
      { key: 'Douban', name: '🌕️┆片单┆精选', type: 3, api: 'csp_Douban' },
      { key: 'YGP', name: '🎬┆预告┆新片', type: 3, api: 'csp_YGP' },
      { key: 'FishConfig', name: '🍼┆设置┆中心', type: 3, api: 'csp_FishConfig' },
      { key: 'Cloud', name: '☁️┆云集┆4K', type: 3, api: 'csp_Cloud' }
    ]
  });
  const parsed = parseTVBoxConfigV2(cfg, { importedAt: '2026-12-07T10:00:00.000Z' });
  assert.deepEqual(parsed.sources.map(s => [s.id, s.sortOrder]), [
    ['Douban', 0],
    ['YGP', 1],
    ['FishConfig', 2],
    ['Cloud', 3]
  ]);

  const db = new DataService(':memory:');
  try {
    // Save imported sources in reverse order to verify sort_order controls listSources()
    for (const s of [...parsed.sources].reverse()) {
      db.saveSource({ ...s, importGroupId: 'group-sample-1', importedAt: '2026-12-07T10:00:00.000Z' });
    }
    // Add unordered manual sources (no sortOrder) to verify smart sorting
    db.saveSource({ id: 'manual_disabled', name: 'AAA停用源', kind: 'T1_JSON', endpoint: 'https://a.invalid', enabled: false, trust: 'A' });
    db.saveSource({ id: 'manual_low', name: 'BBB低分源', kind: 'T3_JS', endpoint: 'https://b.invalid', enabled: true, trust: 'B' });
    db.saveSource({ id: 'manual_good', name: 'ZZZ高分源', kind: 'T1_JSON', endpoint: 'https://c.invalid', enabled: true, trust: 'A' });
    db.saveSource({ id: 'manual_cfg', name: '配置中心', kind: 'T3_JAR', endpoint: 'csp_Config', enabled: true, trust: 'B' });
    db.saveSourceHealth({ sourceId: 'manual_low', ok: false, latencyMs: 500, checkedAt: '2026-12-07T10:00:00.000Z', score: 10 });
    db.saveSourceHealth({ sourceId: 'manual_good', ok: true, latencyMs: 120, checkedAt: '2026-12-07T10:00:00.000Z', score: 95 });

    const listed = db.listSources();
    assert.deepEqual(listed.slice(0, 4).map(s => s.id), ['Douban', 'YGP', 'FishConfig', 'Cloud']);
    assert.deepEqual(listed.slice(4).map(s => s.id), ['manual_cfg', 'manual_good', 'manual_disabled', 'manual_low']);

    // Verify clearStaleCompanionHealth clears outdated runtime/preflight errors when companion is enabled
    db.saveSource({ id: 'Douban', name: '🌕️┆片单┆精选', kind: 'T3_JAR', endpoint: 'csp_Douban', enabled: true, trust: 'B', importGroupId: 'group-sample-1', importedAt: '2026-12-07T10:00:00.000Z', sortOrder: 0 });
    db.saveSourceHealth({
      sourceId: 'Douban',
      ok: false,
      latencyMs: 5,
      checkedAt: '2026-12-07T10:00:00.000Z',
      score: 0,
      compatibilityStage: 'preflight',
      failureReason: '来源当前已停用，启用后可重试兼容性检查。'
    });
    db.saveSourceHealth({
      sourceId: 'FishConfig',
      ok: false,
      latencyMs: 5,
      checkedAt: '2026-12-07T10:00:00.000Z',
      score: 0,
      compatibilityStage: 'runtime',
      failureReason: '[SRC_JAR_DEX_UNSUPPORTED] 需要 Android Companion 伴侣运行'
    });
    const cleared = db.clearStaleCompanionHealth();
    assert.equal(cleared, 2);
    assert.equal(db.listSourceHealth().length, 2); // only manual_low and manual_good remain
  } finally {
    db.close();
  }
});

test('V1.8.0: VideoCard action field normalization and sourceCapabilities disabled/companion states', async () => {
  const { normalizeSpiderCategory } = await import('../../services/source-engine/dist/result-normalizer.js');
  const { sourceCapabilities } = await import('../../apps/desktop/src/renderer/source-capabilities.ts');

  const cat = normalizeSpiderCategory(JSON.stringify({
    list: [
      { vod_id: 'quark_scan', vod_name: '扫码登录', vod_remarks: '未登录', action: 'quark_scan' }
    ]
  }), 1);
  assert.equal(cat.items[0]?.action, 'quark_scan');

  const disabledCap = sourceCapabilities({
    sourceId: 'FishConfig',
    ok: false,
    latencyMs: 1,
    checkedAt: '2026-12-07T10:00:00.000Z',
    score: 0,
    compatibilityStage: 'preflight',
    retryable: true,
    failureReason: 'Android 伴侣已连接，该 JAR 来源支持通过伴侣运行；启用后即可使用并完成兼容性检测。'
  });
  assert.equal(disabledCap.label, '待启用');
  assert.equal(disabledCap.runtimeMissing, false);

  const companionReadyCap = sourceCapabilities({
    sourceId: 'Wogg',
    ok: true,
    latencyMs: 180,
    checkedAt: '2026-12-07T10:00:00.000Z',
    score: 90,
    compatibilityStage: 'normalize',
    message: 'Android 伴侣已兼容浏览'
  });
  assert.equal(companionReadyCap.label, '伴侣可用');

  const vodVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/VodView.vue'), 'utf8');
  assert.match(vodVue, /companion-action-qr-img/);
  assert.match(vodVue, /startActionDialogPollIfNeeded/);
  const zxingJar = path.resolve('native/android-companion/app/libs/zxing-core-3.5.3.jar');
  assert.ok(readFileSync(zxingJar).length > 100_000, 'Android Companion must bundle zxing-core for QR login dialogs');
});
