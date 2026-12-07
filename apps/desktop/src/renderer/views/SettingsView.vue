<script setup lang="ts">
import { computed,nextTick,onBeforeUnmount,onMounted,ref,watch } from 'vue';
import { useRoute } from 'vue-router';
import { ACCENTS, SEASONS, appearance, saveAppearance } from '../appearance';
import AppIcon from '../components/AppIcon.vue';
import type { ProgramReservation } from '@free-new-desk/contracts';

type CacheStats={bytes:number;files:number;maxBytes:number;namespaces:Array<{namespace:string;bytes:number;files:number}>};
type DiagnosticEvent={time:string;level:string;category:string;message:string};
type UpdateInfo={current:string;latest:string;available:boolean;url:string;channel:'stable'|'daily';checkedAt:string};

const route=useRoute();
const activeAnchor=ref('sec-appearance');
const versionsOpen=ref(false);
const info=ref<{version:string;platform:string;arch:string;theme:string}|null>(null);
const settings=ref<Record<string,string>>({});
const diagnostics=ref<Record<string,string|number|boolean>>({});
const reservations=ref<ProgramReservation[]>([]);
const cacheStats=ref<CacheStats>({bytes:0,files:0,maxBytes:0,namespaces:[]});
const events=ref<DiagnosticEvent[]>([]);
const fontScale=ref(1);
watch(appearance, values => { fontScale.value = Number(values['ui.fontScale']); }, { immediate: true });
const showAllReservations=ref(false);
const cacheLimit=ref(String(1024*1024*1024));
const message=ref('');
const updateInfo=ref<UpdateInfo|null>(null);
const githubAuthorization=ref<{configured:boolean;encryptionAvailable:boolean}|null>(null);
const githubToken=ref('');

const updateChannel=ref<'stable'|'daily'>('stable');
const autoCheck=ref(true);
const updateSchedule=ref<'off'|'daily'|'weekly'>('daily');
const diagnosticProgress=ref(0);const eventLimit=ref(24);const eventFilter=ref('');const selectedEvent=ref<DiagnosticEvent|null>(null);
const busy=ref(false);
const defaultVolume=ref(80);const autoNext=ref(true);const liveAutoFallback=ref(true);const proxyMode=ref<'proxy'|'direct'>('proxy');const timeoutSeconds=ref(15);
const selfTestRunning=ref(false);const selfTestProgress=ref(0);const selfTestResults=ref<Array<{name:string;ok:boolean;detail:string}>>([]);let selfTestCancel=false;const selfTestTotal=6;
const companionEnabled=ref(false);const companionEndpoint=ref('http://127.0.0.1:18765');const companionToken=ref('');const companionBusy=ref(false);const companionStatus=ref<Awaited<ReturnType<NonNullable<typeof window.desktop.companion>['status']>>|null>(null);

const seasonMeta:Record<string,string>={spring:'竹青浅碧 · 雨后清透',autumn:'宣纸暖金 · 温润书斋',summer:'朱砂绯红 · 浓烈明艳',winter:'水墨雪峰 · 极简克制'};

async function loadCompanion(){if(!window.desktop.companion)return;try{const st=await window.desktop.companion.status();companionStatus.value=st;companionEnabled.value=st.config.enabled;companionEndpoint.value=st.config.endpoint||'http://127.0.0.1:18765';}catch{/* optional */}}
async function saveCompanion(){if(!window.desktop.companion)return;companionBusy.value=true;try{const res=await window.desktop.companion.save({enabled:companionEnabled.value,endpoint:companionEndpoint.value.trim(),...(companionToken.value.trim()?{token:companionToken.value.trim()}:{})});companionToken.value='';await loadCompanion();if(res.probe?.ok){message.value=`Android Companion 已连接（Android API ${res.probe.apiLevel??'?'} · ${res.probe.latencyMs}ms），现可在来源页刷新并启用 T3_JAR 点播源`;}else if(companionEnabled.value){message.value=res.probe?.error?`设置已保存，但连接失败：${res.probe.error}`:'设置已保存，请确认伴侣端已启动并填入正确配对令牌';}else{message.value='Android Companion 已停用';}}catch(error){message.value=settingFailure(error);}finally{companionBusy.value=false;}}
async function adbForwardCompanion(){if(!window.desktop.companion)return;companionBusy.value=true;try{const res=await window.desktop.companion.adbForward();companionEndpoint.value=res.endpoint;message.value=res.message;await loadCompanion();}catch(error){message.value=error instanceof Error?error.message:String(error);}finally{companionBusy.value=false;}}
async function adbInstallCompanion(){if(!window.desktop.companion)return;companionBusy.value=true;try{const res=await window.desktop.companion.adbInstall();companionEndpoint.value='http://127.0.0.1:18765';message.value=res.message;await loadCompanion();}catch(error){message.value=error instanceof Error?error.message:String(error);}finally{companionBusy.value=false;}}
async function openCompanionApkDir(){if(!window.desktop.companion)return;try{const res=await window.desktop.companion.openApkFolder();message.value=res.error?`打开失败：${res.error}`:`已打开伴侣 APK 目录：${res.path}`;}catch(error){message.value=error instanceof Error?error.message:String(error);}}
function settingFailure(error:unknown):string{return'保存失败：'+(error instanceof Error?error.message:String(error));}
async function writeSetting(key:string,value:string):Promise<boolean>{try{const ok=await window.desktop.settings.set(key,value);if(!ok)throw new Error('设置存储未确认写入');settings.value={...settings.value,[key]:value};return true;}catch(error){message.value=settingFailure(error);return false;}}
async function writeSettingsBatch(entries:Array<[string,string]>):Promise<boolean>{try{for(const [key,value] of entries){const ok=await window.desktop.settings.set(key,value);if(!ok)throw new Error(`${key} 未确认写入`);}settings.value={...settings.value,...Object.fromEntries(entries)};return true;}catch(error){settings.value=await window.desktop.settings.list().catch(()=>settings.value);message.value='部分设置保存失败，已重新读取实际状态：'+(error instanceof Error?error.message:String(error));return false;}}
function persistDefaultVolume(){try{localStorage.setItem('player.volume',String(defaultVolume.value));message.value='新会话默认音量已保存';}catch(error){message.value=settingFailure(error);}}
async function saveAutoNext(){const previous=autoNext.value,next=!previous;autoNext.value=next;if(await writeSetting('player.autoNext',String(next)))message.value=`播完自动下一集：${next?'开启':'关闭'}`;else autoNext.value=previous;}
async function saveLiveFallback(){const previous=liveAutoFallback.value,next=!previous;liveAutoFallback.value=next;if(await writeSetting('live.autoFallback',String(next)))message.value=`直播自动切换线路：${next?'开启':'关闭'}`;else liveAutoFallback.value=previous;}
async function saveProxyMode(){const previous=settings.value['network.proxyMode']==='direct'?'direct':'proxy',next=proxyMode.value;if(await writeSetting('network.proxyMode',next))message.value=next==='direct'?'代理模式已保存：直连（重启应用后生效）':'代理模式已保存：内置代理（重启应用后生效）';else proxyMode.value=previous;}
async function saveTimeout(){const previousRaw=Number(settings.value['network.timeoutSeconds']),previous=Number.isFinite(previousRaw)&&previousRaw>=3&&previousRaw<=120?previousRaw:15,value=Math.round(Number(timeoutSeconds.value));if(!Number.isFinite(value)||value<3||value>120){message.value='连接超时必须在 3–120 秒之间';timeoutSeconds.value=previous;return;}if(await writeSetting('network.timeoutSeconds',String(value)))message.value=`连接超时已保存：${value} 秒`;else timeoutSeconds.value=previous;}
async function runSelfTest(){if(selfTestRunning.value){selfTestCancel=true;message.value='正在取消自检…';return;}selfTestCancel=false;selfTestRunning.value=true;selfTestResults.value=[];selfTestProgress.value=0;message.value='正在运行自检…';try{for(let index=0;index<selfTestTotal;index++){if(selfTestCancel){message.value='自检已取消';return;}try{selfTestResults.value=[...selfTestResults.value,await window.desktop.diagnostics.selfTestItem(index)];}catch(error){selfTestResults.value=[...selfTestResults.value,{name:`第 ${index+1} 项`,ok:false,detail:error instanceof Error?error.message:String(error)}];}selfTestProgress.value=Math.round((index+1)/selfTestTotal*100);}const failed=selfTestResults.value.filter(item=>!item.ok).length;message.value=failed?`自检完成：${selfTestTotal-failed}/${selfTestTotal} 项通过`:`自检完成：全部 ${selfTestTotal} 项通过`;}finally{selfTestRunning.value=false;}}

const cachePercent=computed(()=>cacheStats.value.maxBytes?Math.min(100,Math.round(cacheStats.value.bytes/cacheStats.value.maxBytes*100)):0);
const activeReservations=computed(()=>reservations.value.filter(item=>Date.parse(item.start)>Date.now()-2*60*60*1000));
const shownReservations=computed(()=>{const sorted=[...reservations.value].sort((a,b)=>Date.parse(b.start)-Date.parse(a.start));return showAllReservations.value?sorted:sorted.filter(item=>Date.parse(item.start)>Date.now()-24*60*60*1000).slice(0,8);});
const reservationConflicts=computed(()=>{const sorted=[...activeReservations.value].sort((a,b)=>Date.parse(a.start)-Date.parse(b.start));const ids=new Set<string>();for(let i=1;i<sorted.length;i++){const prev=sorted[i-1],cur=sorted[i];if(prev&&cur&&Math.abs(Date.parse(cur.start)-Date.parse(prev.start))<30*60*1000){ids.add(prev.id);ids.add(cur.id);}}return ids;});
const filteredEvents=computed(()=>events.value.filter(item=>(item.level+' '+item.category+' '+item.message).toLowerCase().includes(eventFilter.value.trim().toLowerCase())));
const lastCheck=computed(()=>settings.value['update.lastCheck']?new Date(settings.value['update.lastCheck']).toLocaleString():'尚未检查');
const versionEntries=computed(()=>[
  {k:'应用版本',v:info.value?.version},
  {k:'Source Engine',v:diagnostics.value.sourceEngineVersion},
  {k:'JVM Spider Host',v:diagnostics.value.jvmSpiderHostVersion},
  {k:'Plugin SDK',v:diagnostics.value.pluginSdkVersion},
  {k:'运行时',v:diagnostics.value.electron},
  {k:'Node',v:diagnostics.value.node},
  {k:'数据库',v:'Schema '+(diagnostics.value.databaseVersion??'—')},
  {k:'Windows',v:diagnostics.value.windowsBuild}
]);

function formatBytes(value:number){if(value<=0)return'0 B';const units=['B','KB','MB','GB'];let n=value,i=0;while(n>=1024&&i<units.length-1){n/=1024;i++;}return n.toFixed(i?1:0)+' '+units[i];}
function namespaceLabel(value:string){const labels:Record<string,string>={image:'图片缓存',images:'图片缓存',epg:'EPG 节目单',http:'网络请求',source:'来源数据',proxy:'代理数据'};return labels[value]??value;}
async function updateAppearance<K extends keyof typeof appearance.value>(key: K, value: (typeof appearance.value)[K]) {
  try { await saveAppearance(key, value); message.value = '外观设置已保存'; }
  catch (error) { fontScale.value = Number(appearance.value['ui.fontScale']); message.value = settingFailure(error); }
}
function scrollToSection(id:string){activeAnchor.value=id;document.getElementById(id)?.scrollIntoView({behavior:appearance.value['ui.effects']==='lite'||matchMedia('(prefers-reduced-motion: reduce)').matches?'auto':'smooth',block:'start'});}
function parseLastUpdate(value:string|undefined):UpdateInfo|null{if(!value)return null;try{const item=JSON.parse(value) as UpdateInfo;return item&&typeof item.current==='string'&&typeof item.latest==='string'?item:null;}catch{return null;}}
async function load(){busy.value=true;try{const [appInfo,settingValues,diag,reservationValues,cacheValues,eventValues,authorization]=await Promise.all([window.desktop.app.getInfo(),window.desktop.settings.list(),window.desktop.diagnostics.get(),window.desktop.reservation.list(),window.desktop.cache.stats(),window.desktop.diagnostics.events(24),window.desktop.update.authorization()]);info.value=appInfo;githubAuthorization.value=authorization;settings.value=settingValues;diagnostics.value=diag;reservations.value=reservationValues;cacheStats.value=cacheValues;events.value=eventValues;cacheLimit.value=settings.value['cache.maxBytes']??String(cacheStats.value.maxBytes||1024*1024*1024);updateChannel.value=settings.value['update.channel']==='daily'?'daily':'stable';autoCheck.value=settings.value['update.autoCheck']!=='false';updateSchedule.value=(settings.value['update.schedule']==='weekly'?'weekly':settings.value['update.schedule']==='off'?'off':'daily');updateInfo.value=settings.value['update.lastError']?null:parseLastUpdate(settings.value['update.lastResult']);autoNext.value=settings.value['player.autoNext']!=='false';liveAutoFallback.value=settings.value['live.autoFallback']!=='false';proxyMode.value=settings.value['network.proxyMode']==='direct'?'direct':'proxy';const timeoutRaw=Number(settings.value['network.timeoutSeconds']);timeoutSeconds.value=Number.isFinite(timeoutRaw)&&timeoutRaw>=3&&timeoutRaw<=120?timeoutRaw:15;const persistedVolume=Number(localStorage.getItem('player.volume'));defaultVolume.value=Number.isFinite(persistedVolume)&&localStorage.getItem('player.volume')!==null?Math.min(100,Math.max(0,persistedVolume)):80;}catch(error){message.value='读取设置失败：'+(error instanceof Error?error.message:String(error));}finally{busy.value=false;}}
async function saveCache(){const previous=settings.value['cache.maxBytes']??String(cacheStats.value.maxBytes||1024*1024*1024),next=cacheLimit.value;if(!/^\d+$/.test(next)||Number(next)<64*1024*1024){message.value='缓存容量至少需要 64 MB';cacheLimit.value=previous;return;}if(await writeSetting('cache.maxBytes',next)){cacheStats.value=await window.desktop.cache.stats();message.value='缓存容量已保存';}else cacheLimit.value=previous;}
async function clearCache(namespace?:string){if(!namespace&&!window.confirm('确认清理全部缓存？图片、EPG 与网络缓存将被清空，来源与收藏不受影响。'))return;try{const ok=await window.desktop.cache.clear(namespace);if(!ok)throw new Error('缓存服务未确认清理完成');cacheStats.value=await window.desktop.cache.stats();message.value=namespace?`${namespaceLabel(namespace)}已清理`:'全部缓存已清理';}catch(error){message.value='清理失败：'+(error instanceof Error?error.message:String(error));}}
async function saveUpdatePrefs(){const ok=await writeSettingsBatch([['update.channel',updateChannel.value],['update.autoCheck',String(updateSchedule.value!=='off')],['update.schedule',updateSchedule.value]]);if(!ok){updateChannel.value=settings.value['update.channel']==='daily'?'daily':'stable';updateSchedule.value=settings.value['update.schedule']==='weekly'?'weekly':settings.value['update.schedule']==='off'?'off':'daily';autoCheck.value=settings.value['update.autoCheck']!=='false';return;}autoCheck.value=updateSchedule.value!=='off';message.value=`更新设置已保存：${updateChannel.value==='daily'?'每日通道':'稳定版'} · ${updateSchedule.value==='off'?'关闭自动检查':updateSchedule.value==='weekly'?'每周检查':'每日检查'}`;}
async function checkUpdate(){busy.value=true;updateInfo.value=null;try{updateInfo.value=await window.desktop.update.check(updateChannel.value);settings.value=await window.desktop.settings.list();message.value=updateInfo.value.available?'发现新版本 '+updateInfo.value.latest:'上次检查未发现更新';}catch(error){message.value=error instanceof Error?error.message:String(error);settings.value['update.lastError']=message.value;}finally{busy.value=false;}}
async function openReleases(){await window.desktop.update.openReleases();}
async function openGitHubAuthorization(){await window.desktop.update.openAuthorization();}
async function saveGitHubAuthorization(){busy.value=true;const token=githubToken.value;githubToken.value='';try{githubAuthorization.value=await window.desktop.update.authorize(token);updateInfo.value=null;settings.value=await window.desktop.settings.list();message.value='GitHub 授权已验证并保存';}catch(error){message.value=settingFailure(error);}finally{busy.value=false;}}
async function forgetGitHubAuthorization(){busy.value=true;try{githubAuthorization.value=await window.desktop.update.forgetAuthorization();updateInfo.value=null;settings.value=await window.desktop.settings.list();message.value='本机授权已移除。可在 GitHub 中撤销令牌。';}catch(error){message.value=settingFailure(error);}finally{busy.value=false;}}
async function exportDiagnostics(){diagnosticProgress.value=10;message.value='正在收集系统与来源信息…';try{await new Promise(resolve=>setTimeout(resolve,100));diagnosticProgress.value=45;message.value='正在打包日志与播放器状态…';const result=await window.desktop.diagnostics.export();diagnosticProgress.value=100;message.value=result.canceled?'已取消导出':`诊断包已导出：${result.path}`;}catch(error){message.value=error instanceof Error?error.message:String(error);}finally{setTimeout(()=>{diagnosticProgress.value=0;},1500);}}
async function openPath(kind:'logs'|'temp'|`cache:${string}`){try{const result=await window.desktop.maintenance.openPath(kind);message.value=result.error?`打开失败：${result.error}`:`已打开：${result.path}`;}catch(error){message.value=error instanceof Error?error.message:String(error);}}
async function refreshEvents(){try{events.value=await window.desktop.diagnostics.events(eventLimit.value);message.value='诊断事件已刷新';}catch(error){message.value='刷新诊断事件失败：'+(error instanceof Error?error.message:String(error));}}
async function showAllEvents(){eventLimit.value=1000;await refreshEvents();}
async function copyValue(value:unknown){try{const ok=await window.desktop.app.action({copy:String(value??'')});message.value=ok?'已复制到剪贴板':'复制失败：系统未确认写入剪贴板';}catch(error){message.value='复制失败：'+(error instanceof Error?error.message:String(error));}}
function reservationState(item:ProgramReservation){const start=Date.parse(item.start),now=Date.now();if(start<now-2*60*60*1000)return'已结束';if(start<=now)return'进行中';return'即将开始';}
async function removeReservation(id:string){try{const ok=await window.desktop.reservation.remove(id);if(!ok)throw new Error('预约不存在或删除未确认');reservations.value=await window.desktop.reservation.list();message.value='预约已删除';}catch(error){message.value='删除预约失败：'+(error instanceof Error?error.message:String(error));}}
function dialogEscape(event:KeyboardEvent){if(event.key==='Escape'&&selectedEvent.value)selectedEvent.value=null;}

onMounted(async()=>{
  window.addEventListener('keydown',dialogEscape);
  await Promise.all([load(),loadCompanion()]);
  if(route.query.section==='update'){await nextTick();scrollToSection('sec-update');}
  if(route.query.section==='companion'){await nextTick();scrollToSection('sec-companion');}
  if(route.query.section==='diagnostics'){await nextTick();scrollToSection('sec-reservations');}
});
onBeforeUnmount(()=>{window.removeEventListener('keydown',dialogEscape);});
</script>

<template>
  <section class="page settings-page">
    <header class="set-head">
      <div>
        <h1>设置与诊断</h1>
        <p>管理外观主题、播放与网络策略、更新缓存、Android 伴侣及系统诊断。</p>
      </div>
      <div class="set-head-actions">
        <button class="secondary-button" @click="runSelfTest">{{selfTestRunning?'取消自检':'运行自检'}}</button>
        <button class="primary-button" @click="exportDiagnostics">导出诊断包</button>
      </div>
    </header>

    <nav class="settings-anchors" aria-label="设置分区">
      <div class="anchor-pills">
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-appearance'}" @click="scrollToSection('sec-appearance')">外观与体验</button>
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-playback'}" @click="scrollToSection('sec-playback')">播放与网络</button>
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-update'}" @click="scrollToSection('sec-update')">更新与缓存</button>
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-companion'}" @click="scrollToSection('sec-companion')">扩展与伴侣</button>
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-system'}" @click="scrollToSection('sec-system')">环境与维护</button>
        <button class="anchor-pill" :class="{active:activeAnchor==='sec-reservations'}" @click="scrollToSection('sec-reservations')">预约与事件</button>
      </div>
      <span class="autosave-hint">● {{message||'实时自动保存'}}</span>
    </nav>

    <progress v-if="diagnosticProgress" :value="diagnosticProgress" max="100" aria-label="诊断包导出进度"/>
    <section v-if="selfTestResults.length||selfTestRunning" class="card selftest-panel">
      <div class="sc-head">
        <div class="sc-head-title">
          <h2>{{selfTestRunning?`正在自检（${selfTestResults.length}/${selfTestTotal}）`:`自检结果（${selfTestResults.filter(item=>item.ok).length}/${selfTestTotal} 通过）`}}</h2>
        </div>
        <button v-if="!selfTestRunning" class="text-link" @click="selfTestResults=[]">收起</button>
      </div>
      <div class="sc-body">
        <progress v-if="selfTestRunning" :value="selfTestProgress" max="100" aria-label="自检进度"/>
        <dl class="selftest-list">
          <div v-for="item in selfTestResults" :key="item.name"><dt>{{item.name}}</dt><dd :class="item.ok?'good':'danger'">{{item.ok?'通过':'失败'}} · {{item.detail}}</dd></div>
        </dl>
      </div>
    </section>

    <div class="settings-grid-stack">
      <article id="sec-appearance" class="card">
        <div class="sc-head">
          <div class="sc-head-title">
            <span class="sc-icon"><AppIcon name="nav-settings" :size="14"/></span>
            <div><h2>外观与体验</h2><small>四季主题、明暗模式、动效档位与界面字号缩放</small></div>
          </div>
        </div>
        <div class="sc-body appearance-split">
          <div class="season-grid-2x2" role="group" aria-label="四季主题">
            <button v-for="choice in SEASONS" :key="choice.id" class="season-tile" :class="{active:appearance['ui.season']===choice.id}" :aria-pressed="appearance['ui.season']===choice.id" @click="updateAppearance('ui.season',choice.id)">
              <span class="season-swatch-bar" aria-hidden="true"><i v-for="color in choice.palette" :key="color" :style="{background:color}"/></span>
              <span class="season-tile-copy">
                <strong>{{choice.name}}</strong>
                <small>{{seasonMeta[choice.id]??'四季主题'}}</small>
              </span>
            </button>
          </div>
          <div class="setting-rows">
            <div class="setting-row">
              <div class="sr-label"><strong>明暗外观</strong><small>支持跟随系统或手动切换浅色 / 深色</small></div>
              <div class="sr-ctrl segmented" role="group" aria-label="明暗">
                <button v-for="mode in (['system','light','dark'] as const)" :key="mode" :class="{active:appearance.theme===mode}" :aria-pressed="appearance.theme===mode" @click="updateAppearance('theme',mode)">{{{system:'跟随系统',light:'浅色',dark:'深色'}[mode]}}</button>
              </div>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>界面动效</strong><small>轻量模式会关闭过渡动画与背景柔光</small></div>
              <div class="sr-ctrl segmented" role="group" aria-label="界面效果">
                <button :class="{active:appearance['ui.effects']==='standard'}" :aria-pressed="appearance['ui.effects']==='standard'" @click="updateAppearance('ui.effects','standard')">标准效果</button>
                <button :class="{active:appearance['ui.effects']==='lite'}" :aria-pressed="appearance['ui.effects']==='lite'" @click="updateAppearance('ui.effects','lite')">轻量效果</button>
              </div>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>主题强调色</strong><small>默认随四季自动匹配，也可固定主色调</small></div>
              <div class="sr-ctrl accent-swatches" role="group" aria-label="强调色">
                <button class="op-btn" :class="{active:appearance['ui.accentChoice']==='season'}" :aria-pressed="appearance['ui.accentChoice']==='season'" @click="updateAppearance('ui.accentChoice','season')">随季节</button>
                <button v-for="(choice,id) in ACCENTS" :key="id" class="swatch-dot" :class="{on:appearance['ui.accentChoice']===id}" :aria-pressed="appearance['ui.accentChoice']===id" :style="{background:choice.light[0]}" :aria-label="`强调色 ${choice.label}`" :title="choice.label" @click="updateAppearance('ui.accentChoice',id)"/>
              </div>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>界面字号缩放</strong><small>按百分比调整全局文本可读性</small></div>
              <div class="sr-ctrl slider-pair">
                <input type="range" min="0.9" max="1.5" step="0.05" v-model.number="fontScale" aria-label="界面字号" @change="updateAppearance('ui.fontScale',String(fontScale))"/>
                <b class="slider-val tnum">{{Math.round(fontScale*100)}}%</b>
              </div>
            </div>
          </div>
        </div>
      </article>

      <div id="sec-playback" class="two-col-equal">
        <article class="card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="nav-player" :size="14"/></span>
              <div><h2>播放行为</h2><small>默认音量、续集联动与直播容错策略</small></div>
            </div>
          </div>
          <div class="sc-body setting-rows">
            <div class="setting-row">
              <div class="sr-label"><strong>新会话默认音量</strong><small>启动新播放任务时的初始音量</small></div>
              <div class="sr-ctrl slider-pair">
                <input type="range" min="0" max="100" v-model.number="defaultVolume" aria-label="默认音量" @change="persistDefaultVolume"/>
                <b class="slider-val tnum">{{defaultVolume}}%</b>
              </div>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>播完自动下一集</strong><small>当前剧集播放结束自动接续下一集</small></div>
              <button type="button" class="switch" role="switch" :aria-checked="autoNext" :class="{on:autoNext}" @click="saveAutoNext"><i/></button>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>直播失败自动切换线路</strong><small>断流或超时时自动顺延备选源</small></div>
              <button type="button" class="switch" role="switch" :aria-checked="liveAutoFallback" :class="{on:liveAutoFallback}" @click="saveLiveFallback"><i/></button>
            </div>
          </div>
        </article>

        <article id="sec-network" class="card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="nav-layers" :size="14"/></span>
              <div><h2>代理与超时</h2><small>用于来源、EPG 与远程配置下载请求</small></div>
            </div>
          </div>
          <div class="sc-body setting-rows">
            <div class="setting-row">
              <div class="sr-label"><strong>代理模式</strong><small>切换代理模式后重启应用生效</small></div>
              <select v-model="proxyMode" class="ctrl-select" aria-label="代理模式" @change="saveProxyMode">
                <option value="proxy">内置代理（默认）</option>
                <option value="direct">直连</option>
              </select>
            </div>
            <div class="setting-row">
              <div class="sr-label"><strong>连接超时（秒）</strong><small>允许范围 3 – 120 秒</small></div>
              <input v-model.number="timeoutSeconds" class="ctrl-num tnum" type="number" min="3" max="120" step="1" aria-label="连接超时秒数" @change="saveTimeout"/>
            </div>
          </div>
        </article>
      </div>

      <div id="sec-update" class="two-col-equal">
        <article class="card update-card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="action-refresh" :size="14"/></span>
              <div><h2>更新与通道</h2><small>上次检查：{{lastCheck}}</small></div>
            </div>
            <span class="badge" :class="updateInfo?.available?'warn':'good'">{{updateInfo?.available?`发现 ${updateInfo.latest}`:'已是最新'}}</span>
          </div>
          <div class="sc-body">
            <div class="setting-rows">
              <div class="setting-row">
                <div class="sr-label"><strong>发布通道</strong><small>稳定版适合日常，每日版包含最新修复</small></div>
                <div class="segmented">
                  <button :class="{active:updateChannel==='stable'}" @click="updateChannel='stable';saveUpdatePrefs()">稳定版</button>
                  <button :class="{active:updateChannel==='daily'}" @click="updateChannel='daily';saveUpdatePrefs()">每日</button>
                </div>
              </div>
              <div class="setting-row">
                <div class="sr-label"><strong>自动检查频率</strong><small>定期在后台检查本仓库 Release</small></div>
                <select v-model="updateSchedule" class="ctrl-select" @change="saveUpdatePrefs">
                  <option value="off">关闭</option>
                  <option value="daily">每日</option>
                  <option value="weekly">每周</option>
                </select>
              </div>
            </div>
            <p v-if="settings['update.lastError']" class="error-inline" role="status">{{settings['update.lastError']}}</p>
            <details v-if="githubAuthorization" class="sub-disclosure">
              <summary>
                <span>GitHub 私有仓库授权</span>
                <span class="badge" :class="githubAuthorization.configured?'good':'warn'">{{githubAuthorization.configured?'已加密保存':'未配置'}}</span>
              </summary>
              <div class="disclosure-body">
                <p v-if="!githubAuthorization.encryptionAvailable">当前系统无法加密保存令牌。</p>
                <p>在 GitHub 创建细粒度令牌，只选择此私有仓库，并将 Contents 设为只读。</p>
                <input v-model="githubToken" type="password" autocomplete="off" spellcheck="false" maxlength="512" placeholder="粘贴 GitHub 访问令牌" :disabled="busy||!githubAuthorization.encryptionAvailable" @keydown.enter.prevent="githubToken.trim()&&!busy&&githubAuthorization.encryptionAvailable&&saveGitHubAuthorization()"/>
                <div class="row-actions">
                  <button class="text-link" @click="openGitHubAuthorization">创建令牌</button>
                  <button class="secondary-button" :disabled="busy||!githubToken.trim()||!githubAuthorization.encryptionAvailable" @click="saveGitHubAuthorization">验证并保存</button>
                  <button v-if="githubAuthorization.configured" class="secondary-button" :disabled="busy" @click="forgetGitHubAuthorization">移除授权</button>
                </div>
              </div>
            </details>
            <div class="card-foot-actions">
              <button class="secondary-button" :disabled="busy" @click="checkUpdate">立即检查</button>
              <button class="text-link" @click="openReleases">GitHub Releases</button>
            </div>
          </div>
        </article>

        <article id="sec-cache" class="card cache-card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="nav-clock" :size="14"/></span>
              <div><h2>缓存管理</h2><small>{{cacheStats.files}} 个缓存文件 · 已用 {{cachePercent}}%</small></div>
            </div>
            <select v-model="cacheLimit" class="ctrl-select" @change="saveCache">
              <option :value="String(512*1024*1024)">上限 512 MB</option>
              <option :value="String(1024*1024*1024)">上限 1 GB</option>
              <option :value="String(2*1024*1024*1024)">上限 2 GB</option>
              <option :value="String(4*1024*1024*1024)">上限 4 GB</option>
            </select>
          </div>
          <div class="sc-body">
            <div class="cache-meter">
              <div class="cache-meter-top"><strong class="tnum">{{formatBytes(cacheStats.bytes)}}</strong><span class="tnum">{{cachePercent}}% 上限</span></div>
              <div class="meter-rail"><i :style="{width:cachePercent+'%'}"/></div>
            </div>
            <div class="ns-list">
              <div v-for="item in cacheStats.namespaces" :key="item.namespace" class="ns-item">
                <span><strong>{{namespaceLabel(item.namespace)}}</strong><small class="tnum">{{formatBytes(item.bytes)}} · {{item.files}} 项</small></span>
                <span class="ns-ops">
                  <button class="op-btn" @click="openPath(`cache:${item.namespace}`)">打开</button>
                  <button class="op-btn" @click="clearCache(item.namespace)">清理</button>
                </span>
              </div>
              <div v-if="cacheStats.namespaces.length===0" class="compact-empty">暂无缓存数据。</div>
            </div>
            <div class="card-foot-actions">
              <button class="secondary-button" @click="clearCache()">清理全部缓存</button>
            </div>
          </div>
        </article>
      </div>

      <div id="sec-companion" class="two-col-weighted">
        <article class="card companion-card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="nav-vod" :size="14"/></span>
              <div>
                <h2>Android Companion · DEX/JAR 点播伴侣</h2>
                <small v-if="companionStatus?.probe?.ok">{{companionStatus.probe.device||'Android 设备'}} · API {{companionStatus.probe.apiLevel??'?'}} · {{companionStatus.probe.latencyMs}}ms · {{companionStatus.probe.loadedJars??0}} JAR / {{companionStatus.probe.activeSpiders??0}} 爬虫</small>
                <small v-else-if="companionStatus?.probe?.error">{{companionStatus.probe.error}}</small>
                <small v-else>通过手机、电视盒子或安卓模拟器运行伴侣 APK，兼容加壳 DEX/JAR 4K 点播源</small>
              </div>
            </div>
            <span class="badge" :class="companionStatus?.probe?.ok?'good':companionEnabled?'warn':''">
              {{companionStatus?.probe?.ok?'已连接':companionEnabled?'待连接':'未启用'}}
            </span>
          </div>
          <div class="sc-body">
            <div class="setting-row compact-row">
              <div class="sr-label"><strong>启用 Android Companion 运行 T3_JAR 点播源</strong></div>
              <button type="button" class="switch" role="switch" :aria-checked="companionEnabled" :class="{on:companionEnabled}" @click="companionEnabled=!companionEnabled"><i/></button>
            </div>
            <div class="companion-inputs">
              <div class="field-col">
                <label>伴侣服务地址（ADB 用 127.0.0.1:18765，局域网填设备 IP）</label>
                <input v-model="companionEndpoint" type="text" placeholder="http://127.0.0.1:18765" spellcheck="false"/>
              </div>
              <div class="field-col">
                <label>配对令牌（从伴侣端复制）</label>
                <input v-model="companionToken" type="password" autocomplete="off" spellcheck="false" :placeholder="companionStatus?.config.tokenConfigured?`已保存（${companionStatus.config.tokenPreview}），留空保留`:'粘贴伴侣端显示的配对令牌'"/>
              </div>
            </div>
            <small class="adb-hint" v-if="companionStatus?.adbDevices?.length">ADB 已检测设备：{{companionStatus.adbDevices.map(d=>`${d.model||d.serial}(${d.state})`).join('、')}}</small>
            <small class="adb-hint" v-else>未检测到 USB/模拟器 ADB 设备；也可安装 APK 到同 Wi-Fi 设备后直连局域网地址。</small>
            <div class="companion-actions">
              <button class="primary-button" :disabled="companionBusy" @click="saveCompanion">保存并测试连接</button>
              <button class="secondary-button" :disabled="companionBusy||!companionStatus?.adbAvailable" @click="adbForwardCompanion">一键 ADB 转发</button>
              <button class="secondary-button" :disabled="companionBusy||!companionStatus?.adbAvailable||!companionStatus?.apkExists" @click="adbInstallCompanion">一键安装伴侣 APK</button>
              <button class="text-link" @click="openCompanionApkDir">打开 APK 目录</button>
            </div>
          </div>
        </article>

        <article class="card java-runtime-card">
          <div class="sc-head">
            <div class="sc-head-title">
              <span class="sc-icon"><AppIcon name="nav-search" :size="14"/></span>
              <div><h2>Java Runtime</h2><small>本地标准 JVM 爬虫支持状态</small></div>
            </div>
            <span class="badge" :class="diagnostics.javaAvailable?'good':'warn'">{{diagnostics.javaAvailable?`Java ${diagnostics.javaMajor??'17+'}`:'未检测到'}}</span>
          </div>
          <div class="sc-body">
            <div class="kv-mini">
              <div class="kv-box"><small>运行状态</small><strong>{{diagnostics.javaAvailable?(diagnostics.javaVersion??'已就绪'):'JAR 本地不可执行'}}</strong></div>
              <div class="kv-box"><small>JAR 来源统计</small><strong class="tnum">{{diagnostics.jarSourceCount??0}} 个 · 受限 {{diagnostics.jarRestrictedCount??0}}</strong></div>
            </div>
            <p class="java-cmd" :title="String(diagnostics.javaCommand??'')">{{diagnostics.javaAvailable?String(diagnostics.javaCommand??'java'):'请安装 Java 17+ 或开启左侧 Android Companion'}}</p>
          </div>
        </article>
      </div>

      <section id="sec-system" class="card">
        <div class="env-strip">
          <div class="env-item"><small>CPU</small><strong :title="String(diagnostics.cpu??'—')">{{diagnostics.cpu??'—'}}</strong><span>{{diagnostics.cpuCores??'—'}} 线程</span></div>
          <div class="env-item"><small>GPU 硬解</small><strong :title="String(diagnostics.gpu??'—')">{{String(diagnostics.gpu??'—').slice(0,44)}}</strong><span>解码：{{diagnostics.hardwareDecode??'—'}}</span></div>
          <div class="env-item"><small>系统内存</small><strong class="tnum">{{diagnostics.memoryGB??'—'}} GB</strong><span>总物理内存</span></div>
          <div class="env-item"><small>SQLite 数据库</small><strong class="tnum">Schema {{diagnostics.databaseVersion??'—'}}</strong><span>{{diagnostics.sourceCount??0}} 点播 · {{diagnostics.liveSourceCount??0}} 直播</span></div>
          <button class="secondary-button" @click="versionsOpen=!versionsOpen">组件版本（{{versionEntries.length}}）{{versionsOpen?'▴':'▾'}}</button>
        </div>
        <div v-if="versionsOpen" class="version-drawer">
          <div v-for="entry in versionEntries" :key="entry.k" class="ver-chip" role="button" tabindex="0" title="点击复制" @click="copyValue(entry.v)" @keyup.enter="copyValue(entry.v)">
            <small>{{entry.k}}</small>
            <strong class="tnum">{{entry.v??'—'}}</strong>
          </div>
        </div>
      </section>

      <div id="sec-maintenance" class="maint-grid-4">
        <button class="maint-tile" @click="exportDiagnostics"><span class="sc-icon"><AppIcon name="action-more" :size="15"/></span><div><strong>导出诊断包</strong><span>日志、健康与播放状态</span></div></button>
        <button class="maint-tile" @click="runSelfTest"><span class="sc-icon"><AppIcon name="state-check" :size="15"/></span><div><strong>{{selfTestRunning?'取消自检':'运行自检'}}</strong><span>逐项校验 6 项核心模块</span></div></button>
        <button class="maint-tile" @click="openPath('logs')"><span class="sc-icon"><AppIcon name="nav-clock" :size="15"/></span><div><strong>打开日志目录</strong><span>查看 app.log 与轮转日志</span></div></button>
        <button class="maint-tile" @click="openPath('temp')"><span class="sc-icon"><AppIcon name="nav-layers" :size="15"/></span><div><strong>打开临时目录</strong><span>检查缓存与诊断中间文件</span></div></button>
      </div>

      <section id="sec-reservations" class="bottom-split">
        <article class="card">
          <div class="sc-head">
            <div class="sc-head-title"><h2>节目预约</h2><small>活跃 {{activeReservations.length}} 项</small></div>
            <button v-if="reservations.length>shownReservations.length||showAllReservations" class="text-link" @click="showAllReservations=!showAllReservations">{{showAllReservations?'收起':'查看全部'}}</button>
          </div>
          <div class="sc-body">
            <div v-if="shownReservations.length" class="mini-list">
              <div v-for="item in shownReservations" :key="item.id" class="mini-list-row">
                <time class="tnum">{{new Date(item.start).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'})}}</time>
                <span class="badge" :class="reservationState(item)==='进行中'?'good':reservationState(item)==='即将开始'?'warn':''">{{reservationState(item)}}</span>
                <div class="txt"><strong>{{item.programTitle}}</strong><small>{{item.channelName}} <b v-if="reservationConflicts.has(item.id)" class="danger">冲突</b></small></div>
                <button class="op-btn" @click="removeReservation(item.id)">取消</button>
              </div>
            </div>
            <div v-else class="compact-empty">暂无节目预约。</div>
          </div>
        </article>

        <article class="card diagnostic-events">
          <div class="sc-head">
            <div class="sc-head-title"><h2>诊断事件</h2><small>最近运行记录</small></div>
            <div class="event-head-ctrls">
              <input v-model="eventFilter" class="ev-filter" placeholder="过滤事件" aria-label="过滤诊断事件"/>
              <select v-model.number="eventLimit" class="ev-limit" @change="refreshEvents">
                <option :value="24">24 条</option>
                <option :value="100">100 条</option>
                <option :value="1000">1000 条</option>
              </select>
              <button class="text-link" @click="refreshEvents">刷新</button>
              <button class="text-link" @click="showAllEvents">全部</button>
            </div>
          </div>
          <div class="sc-body">
            <div v-if="events.length" class="event-list">
              <div v-for="item in filteredEvents" :key="item.time+item.category+item.message" class="mini-list-row clickable" role="button" tabindex="0" @click="selectedEvent=item" @keyup.enter="selectedEvent=item">
                <time class="tnum">{{new Date(item.time).toLocaleTimeString()}}</time>
                <span class="badge" :class="item.level.toLowerCase()==='info'?'good':'warn'">{{item.level}}</span>
                <div class="txt"><strong>{{item.category}}</strong><small>{{item.message}}</small></div>
                <span class="ev-arrow">›</span>
              </div>
            </div>
            <div v-else class="compact-empty">暂无诊断事件。</div>
          </div>
        </article>
      </section>
    </div>

    <dialog :open="Boolean(selectedEvent)" class="event-dialog">
      <article v-if="selectedEvent">
        <h3>诊断事件详情</h3>
        <pre>{{JSON.stringify(selectedEvent,null,2)}}</pre>
        <div class="row-actions">
          <button class="secondary-button" @click="copyValue(JSON.stringify(selectedEvent,null,2))">复制详情</button>
          <button class="primary-button" @click="selectedEvent=null">关闭</button>
        </div>
      </article>
    </dialog>
  </section>
</template>

<style scoped>
.settings-page{display:flex;flex-direction:column;gap:10px}
.set-head{display:flex;align-items:center;justify-content:space-between;gap:14px}
.set-head h1{margin:0;font-size:23px;line-height:1.2}
.set-head p{margin:3px 0 0;font-size:12px;color:var(--muted)}
.set-head-actions{display:flex;align-items:center;gap:8px}

.settings-anchors{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:6px 10px;border-radius:var(--radius-m);background:var(--surface);border:1px solid var(--line-soft);position:sticky;top:0;z-index:10}
.anchor-pills{display:flex;align-items:center;gap:4px;flex-wrap:wrap}
.anchor-pill{height:28px;padding:0 11px;border:0;border-radius:7px;background:transparent;color:var(--muted);font-size:12px;font-weight:500;white-space:nowrap}
.anchor-pill.active{background:var(--accent-soft);color:var(--accent-strong);font-weight:650}
.autosave-hint{font-size:11.5px;color:var(--good);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:340px}

.settings-grid-stack{display:flex;flex-direction:column;gap:10px}
.card{background:var(--surface);border:1px solid var(--line);border-radius:var(--radius-l);box-shadow:var(--shadow)}
.sc-head{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:10px 14px;border-bottom:1px solid var(--line-soft)}
.sc-head-title{display:flex;align-items:center;gap:9px;min-width:0}
.sc-icon{width:26px;height:26px;border-radius:7px;background:var(--accent-soft);color:var(--accent-strong);display:grid;place-items:center;flex:none}
.sc-head h2{margin:0;font-size:14.5px;font-weight:650}
.sc-head small{font-size:11px;color:var(--muted);display:block}
.sc-body{padding:11px 14px}

.badge{display:inline-flex;align-items:center;padding:2px 8px;border-radius:6px;font-size:11px;font-weight:600;white-space:nowrap;border:1px solid var(--line-soft);background:var(--surface-2);color:var(--muted)}
.badge.good{color:var(--good);background:color-mix(in srgb,var(--good) 12%,var(--surface));border-color:color-mix(in srgb,var(--good) 34%,var(--line-soft))}
.badge.warn{color:var(--warn);background:color-mix(in srgb,var(--warn) 13%,var(--surface));border-color:color-mix(in srgb,var(--warn) 36%,var(--line-soft))}
.tnum{font-variant-numeric:tabular-nums}

.appearance-split{display:grid;grid-template-columns:1.05fr 1.2fr;gap:16px;align-items:stretch}
.season-grid-2x2{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:9px;align-content:center}
.season-tile{display:flex;align-items:center;gap:10px;padding:11px 12px;border-radius:9px;border:1px solid var(--line);background:var(--surface);text-align:left}
.season-tile.active{border-color:var(--accent);background:var(--accent-soft);box-shadow:0 0 0 1px color-mix(in srgb,var(--accent) 30%,transparent)}
.season-swatch-bar{display:inline-flex;border-radius:5px;overflow:hidden;border:1px solid var(--line);flex:none}
.season-swatch-bar i{width:10px;height:26px;display:block}
.season-tile-copy{display:flex;flex-direction:column;gap:2px}
.season-tile-copy strong{font-size:12.5px}
.season-tile-copy small{font-size:10.5px;color:var(--muted)}

.setting-rows{display:flex;flex-direction:column}
.setting-row{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:7px 0;border-bottom:1px solid var(--line-soft)}
.setting-row:first-child{padding-top:0}
.setting-row:last-child{padding-bottom:0;border-bottom:0}
.compact-row{padding:0 0 8px;margin-bottom:8px;border-bottom:1px solid var(--line-soft)}
.sr-label{display:flex;flex-direction:column;gap:1px;min-width:0}
.sr-label strong{font-size:12.5px;font-weight:550}
.sr-label small{font-size:11px;color:var(--muted)}
.sr-ctrl{display:flex;align-items:center;gap:8px;flex:none}
.segmented{display:inline-flex;padding:2px;border-radius:var(--radius-s);background:var(--surface-2);border:1px solid var(--line-soft);gap:2px}
.segmented button{height:26px;padding:0 11px;border:0;border-radius:6px;background:transparent;color:var(--muted);font-size:12px;font-weight:500;white-space:nowrap}
.segmented button.active{background:var(--surface);color:var(--accent-strong);font-weight:650;box-shadow:0 1px 2px rgba(0,0,0,.08)}
.accent-swatches{display:flex;align-items:center;gap:6px}
.swatch-dot{width:20px;height:20px;border-radius:6px;border:2px solid transparent;padding:0}
.swatch-dot.on{border-color:var(--text);box-shadow:0 0 0 2px var(--surface)}
.op-btn{height:26px;padding:0 9px;border-radius:6px;border:1px solid var(--line);background:var(--surface);color:var(--text);font-size:11.5px;font-weight:500}
.op-btn.active{background:var(--accent-soft);border-color:var(--accent);color:var(--accent-strong);font-weight:650}
.slider-pair{display:flex;align-items:center;gap:9px}
.slider-pair input[type=range]{width:128px}
.slider-val{min-width:38px;text-align:right;font-size:12px;font-weight:600}
.ctrl-select{height:30px;min-width:130px;font-size:12px}
.ctrl-num{height:30px;width:90px;font-size:12px}

.two-col-equal{display:grid;grid-template-columns:1fr 1fr;gap:10px}
.two-col-weighted{display:grid;grid-template-columns:1.58fr 1fr;gap:10px}
.card-foot-actions{display:flex;align-items:center;gap:10px;margin-top:10px;padding-top:8px;border-top:1px solid var(--line-soft)}
.error-inline{margin:8px 0 0;font-size:11.5px;color:var(--danger)}

.sub-disclosure{margin-top:9px;padding:8px 10px;border-radius:8px;background:var(--surface-2);border:1px solid var(--line-soft);font-size:12px}
.sub-disclosure summary{display:flex;align-items:center;justify-content:space-between;cursor:pointer;list-style:none}
.sub-disclosure summary::-webkit-details-marker{display:none}
.disclosure-body{display:grid;gap:7px;margin-top:8px;padding-top:8px;border-top:1px solid var(--line-soft)}
.disclosure-body p{margin:0;font-size:11.5px;color:var(--muted)}

.cache-meter{display:flex;flex-direction:column;gap:5px;margin-bottom:8px}
.cache-meter-top{display:flex;align-items:baseline;justify-content:space-between}
.cache-meter-top strong{font-size:17px;font-weight:700}
.cache-meter-top span{font-size:11.5px;color:var(--muted)}
.meter-rail{height:5px;border-radius:99px;background:var(--line-soft);overflow:hidden}
.meter-rail i{display:block;height:100%;border-radius:99px;background:var(--progress-fill)}
.ns-list{display:flex;flex-direction:column;max-height:132px;overflow:auto}
.ns-item{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:5px 0;border-top:1px solid var(--line-soft);font-size:12px}
.ns-item small{color:var(--muted);margin-left:6px}
.ns-ops{display:flex;gap:5px}

.companion-inputs{display:grid;grid-template-columns:1.15fr 1fr;gap:10px;margin-bottom:7px}
.field-col{display:flex;flex-direction:column;gap:4px}
.field-col label{font-size:11px;color:var(--muted);font-weight:500}
.field-col input{height:32px;font-size:12px}
.adb-hint{display:block;font-size:11px;color:var(--muted);margin-bottom:9px}
.companion-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap}

.kv-mini{display:grid;grid-template-columns:1fr 1fr;gap:8px}
.kv-box{padding:8px 10px;border-radius:8px;background:var(--surface-2);border:1px solid var(--line-soft)}
.kv-box small{font-size:10.5px;color:var(--muted);display:block}
.kv-box strong{font-size:12.5px;display:block;margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.java-cmd{margin:10px 0 0;font-size:11px;color:var(--muted);word-break:break-all}

.env-strip{padding:11px 14px;display:grid;grid-template-columns:repeat(4,minmax(0,1fr)) auto;gap:14px;align-items:center}
.env-item{border-left:1px solid var(--line-soft);padding-left:14px;min-width:0}
.env-item:first-child{border-left:0;padding-left:0}
.env-item small{font-size:10.5px;color:var(--muted);display:block}
.env-item strong{font-size:12.5px;display:block;margin-top:1px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.env-item span{font-size:11px;color:var(--muted)}
.version-drawer{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:8px;padding:10px 14px;border-top:1px solid var(--line-soft);background:color-mix(in srgb,var(--surface-2) 55%,var(--surface))}
.ver-chip{padding:7px 9px;border-radius:8px;border:1px solid var(--line-soft);background:var(--surface);cursor:pointer}
.ver-chip small{display:block;font-size:10.5px;color:var(--muted)}
.ver-chip strong{display:block;font-size:12px;margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}

.maint-grid-4{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:10px}
.maint-tile{padding:11px 12px;border-radius:var(--radius-m);border:1px solid var(--line);background:var(--surface);display:flex;align-items:center;gap:10px;text-align:left;box-shadow:var(--shadow)}
.maint-tile:hover{border-color:var(--accent);background:var(--accent-soft)}
.maint-tile strong{display:block;font-size:12.5px;font-weight:650}
.maint-tile span{display:block;font-size:11px;color:var(--muted);margin-top:1px}

.bottom-split{display:grid;grid-template-columns:1fr 1.25fr;gap:10px}
.event-head-ctrls{display:flex;align-items:center;gap:6px}
.ev-filter{height:27px;width:128px;font-size:11.5px;padding:0 8px}
.ev-limit{height:27px;font-size:11.5px}
.event-list,.mini-list{max-height:250px;overflow:auto}
.mini-list-row{display:grid;grid-template-columns:56px auto 1fr auto;gap:9px;align-items:center;padding:6px 0;border-bottom:1px solid var(--line-soft);font-size:12px}
.mini-list-row.clickable{cursor:pointer}
.mini-list-row:last-child{border-bottom:0;padding-bottom:0}
.mini-list-row time{font-size:11px;color:var(--muted)}
.mini-list-row .txt{min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.mini-list-row .txt small{color:var(--muted);margin-left:6px;font-size:11px}
.ev-arrow{color:var(--muted)}

.selftest-list{margin:6px 0 0}
.selftest-list>div{display:flex;justify-content:space-between;gap:14px;padding:6px 0;border-top:1px solid var(--line-soft);font-size:12px}
.selftest-list dd{margin:0}
.selftest-list dd.good{color:var(--good)}
.selftest-list dd.danger{color:var(--danger)}
.event-dialog{position:fixed;inset:0;margin:auto;z-index:2000;max-width:620px;border:1px solid var(--line);border-radius:12px;background:var(--surface);color:var(--text)}
.event-dialog pre{white-space:pre-wrap;word-break:break-word;max-height:55vh;overflow:auto;font-size:11.5px}
@media(max-width:1100px){.appearance-split,.two-col-equal,.two-col-weighted,.bottom-split{grid-template-columns:1fr}.env-strip{grid-template-columns:repeat(2,1fr)}.maint-grid-4,.version-drawer{grid-template-columns:repeat(2,1fr)}.companion-inputs{grid-template-columns:1fr}}
</style>
