import assert from 'node:assert/strict';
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
  assert.match(tauriMain, /window\.label\(\)\s*==\s*"main"/);
  const sidecarJs = readFileSync(path.resolve('scripts/route-a-sidecar.mjs'), 'utf8');
  assert.match(sidecarJs, /isWatermarkOrJunkLyrics/);
  assert.match(sidecarJs, /queryNeteaseLyrics/);
  const musicVue = readFileSync(path.resolve('apps/desktop/src/renderer/views/MusicView.vue'), 'utf8');
  assert.match(musicVue, /lyricsLoading/);
  assert.match(musicVue, /watch\(section,/);
});
