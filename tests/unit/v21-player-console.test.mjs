import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { parse } from '@vue/compiler-sfc';

const root = new URL('../../', import.meta.url);

test('V2.1 player console components parse cleanly and contain zero structural emojis', async () => {
  const files = [
    'apps/desktop/src/renderer/views/PlayerView.vue',
    'apps/desktop/src/renderer/views/FullscreenOverlayView.vue',
    'apps/desktop/src/renderer/components/player/PlayerDanmakuPanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerSubtitlePanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerAudioPanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerSkipPanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerEpisodesPanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerSwitchSourcePanel.vue',
    'apps/desktop/src/renderer/components/player/PlayerMorePanel.vue',
  ];
  const emojiRe = /[\u{1F300}-\u{1FAFF}]/u;
  for (const rel of files) {
    const src = await readFile(new URL(rel, root), 'utf8');
    const parsed = parse(src);
    assert.equal(parsed.errors.length, 0, `${rel} SFC must parse without errors`);
    assert.equal(emojiRe.test(parsed.descriptor.template?.content ?? ''), false, `${rel} must not use emoji UI icons`);
  }
});

test('PlayerView implements 3-layer dock, split danmaku pill, live adaptive mode, and zero-occlusion side context panels', async () => {
  const src = await readFile(new URL('apps/desktop/src/renderer/views/PlayerView.vue', root), 'utf8');
  assert.match(src, /pl-split-pill/);
  assert.match(src, /pl-tools-row/);
  assert.match(src, /pl-live-bar/);
  assert.match(src, /pl-skip-banner/);
  assert.match(src, /<PlayerDanmakuPanel/);
  assert.match(src, /<PlayerSubtitlePanel/);
  assert.match(src, /<PlayerAudioPanel/);
  assert.match(src, /<PlayerSkipPanel/);
  assert.match(src, /<PlayerEpisodesPanel/);
  assert.match(src, /<PlayerSwitchSourcePanel/);
  assert.match(src, /<PlayerMorePanel/);
  assert.match(src, /prefers-reduced-motion/);
});

test('App shell isolates /fullscreen-overlay route without rendering main chrome', async () => {
  const app = await readFile(new URL('apps/desktop/src/renderer/App.vue', root), 'utf8');
  const router = await readFile(new URL('apps/desktop/src/renderer/router.ts', root), 'utf8');
  assert.match(router, /\/fullscreen-overlay/);
  assert.match(app, /isFullscreenOverlayRoute/);
  assert.match(app, /fs-overlay-mode/);
});
