import { createRouter, createWebHashHistory } from 'vue-router';
import HomeShellView from './views/HomeShellView.vue';

export const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    { path: '/', component: HomeShellView },
    { path: '/vod', component: () => import('./views/VodView.vue') },
    { path: '/live', component: () => import('./views/LiveView.vue') },
    { path: '/music', component: () => import('./views/MusicView.vue') },
    { path: '/search', component: () => import('./views/SearchView.vue') },
    { path: '/favorites', component: () => import('./views/FavoritesView.vue') },
    { path: '/player', component: () => import('./views/PlayerView.vue') },
    { path: '/fullscreen-overlay', component: () => import('./views/FullscreenOverlayView.vue') },
    { path: '/history', component: () => import('./views/HistoryView.vue') },
    { path: '/sources', component: () => import('./views/SourcesView.vue') },
    { path: '/settings', component: () => import('./views/SettingsView.vue') }
  ]
});
