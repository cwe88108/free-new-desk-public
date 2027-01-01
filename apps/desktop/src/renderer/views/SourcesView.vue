<script setup lang="ts">
import { computed,nextTick,onBeforeUnmount,onMounted,reactive,ref,watch } from 'vue';
import { useRoute,useRouter } from 'vue-router';
import {sourceCapabilities} from '../source-capabilities.js';
import type { ExecutableTrustStatus,LiveSourceConfig,SourceAuditResult,SourceConfig,SourceHealth,SourceKind } from '@free-new-desk/contracts';
import { listVodFavorites } from '../favorites';
import { useToastStore } from '../stores/toast';
import AppIcon from '../components/AppIcon.vue';
import SourcePager from '../components/SourcePager.vue';
import {clampSourcePage,sourcePageItems} from '../source-pagination';
import {usePageStateStore} from '../stores/page-state';
import {useSourceChanges} from '../source-changes';

interface SourcesPageSnapshot{sources:SourceConfig[];liveSources:LiveSourceConfig[];health:SourceHealth[];executableStates:ExecutableTrustStatus[];sourceOrder:string[];}
const pageState=usePageStateStore();
const cachedSources=pageState.read<SourcesPageSnapshot>('sources')?.value;
let reloadTimer:ReturnType<typeof setTimeout>|undefined;
useSourceChanges(async()=>{if(reloadTimer)clearTimeout(reloadTimer);reloadTimer=setTimeout(()=>{reloadTimer=undefined;void reload(false);},120);});
let reloadGeneration=0;
const toast=useToastStore();const router=useRouter();
const route=useRoute();
const sourceOrderBusy=ref(false);
const companionConnected=ref(false);
const workspaceTab=ref<'vod'|'live'|'compat'>('vod');
const manualOpen=ref(false);
const importExpanded=ref(false);
const bulkMenuOpen=ref(false);
const importInputRef=ref<HTMLInputElement|HTMLTextAreaElement|null>(null);

const executableStates=ref<ExecutableTrustStatus[]>(cachedSources?.executableStates??[]);const executableBusy=ref(new Set<string>());const executableStateMap=computed(()=>new Map(executableStates.value.map(item=>[item.sourceId,item])));
const auditing=ref(new Set<string>());const checkingGroups=ref(new Set<string>());const groupDeleteBusy=ref(new Set<string>());const sourceOrder=ref<string[]>(cachedSources?.sourceOrder??[]);const draggedSourceId=ref('');const sources=ref<SourceConfig[]>(cachedSources?.sources??[]);const liveSources=ref<LiveSourceConfig[]>(cachedSources?.liveSources??[]);const health=ref<SourceHealth[]>(cachedSources?.health??[]);const loading=ref(!cachedSources);const bulkBusy=ref(false);const error=ref('');const importText=ref('');const importMessage=ref('');const audit=ref<SourceAuditResult|null>(null);const importTab=ref<'config'|'local-live'|'remote-live'>('config');const draft=reactive({name:'',endpoint:'',kind:'T1_JSON' as SourceKind,ext:'',jar:''});const liveDraft=reactive({name:'',url:'',epg:'',userAgent:''});const healthMap=computed(()=>new Map(health.value.map(item=>[item.sourceId,item])));
const isExecutable=(kind:SourceKind)=>kind==='T3_JS'||kind==='T3_PY'||kind==='T3_JAR'||kind==='PLUGIN'||kind==='T4_CATVOD';
const enabledCount=computed(()=>sources.value.filter(item=>item.enabled).length+liveSources.value.filter(item=>item.enabled).length);
const passedCount=computed(()=>[...sources.value,...liveSources.value].filter(item=>healthMap.value.get(item.id)?.ok===true).length);
const confirmCount=computed(()=>executableStates.value.filter(item=>item.required&&!item.approved).length);
const unhealthyCount=computed(()=>[...sources.value,...liveSources.value].filter(item=>healthMap.value.get(item.id)?.ok===false).length);
const alertCount=computed(()=>unhealthyCount.value+confirmCount.value);
const totalCount=computed(()=>sources.value.length+liveSources.value.length);
const enabledPercent=computed(()=>totalCount.value?Math.round(enabledCount.value/totalCount.value*100):0);
const passedPercent=computed(()=>totalCount.value?Math.round(passedCount.value/totalCount.value*100):0);
const alertPercent=computed(()=>totalCount.value?Math.min(100,Math.round(alertCount.value/totalCount.value*100)):0);

const sourceStateBanner=computed(()=>{if(loading.value)return null;if(totalCount.value===0)return{kind:'empty',title:'尚未导入来源',detail:'请从上方导入 TVBox/FongMi 配置、直播列表，或手工添加来源。'};const pendingTrust=sources.value.filter(item=>!item.enabled&&executableStateMap.value.get(item.id)?.required&&!executableStateMap.value.get(item.id)?.approved).length;if(enabledCount.value===0&&pendingTrust)return{kind:'trust',title:'来源等待授权',detail:`有 ${pendingTrust} 个可执行来源保持停用。请逐项导出代码审核、批准该版本后再启用。`};if(enabledCount.value===0)return{kind:'disabled',title:'所有来源均已停用',detail:'可按来源逐个启用，或在右上角「批量操作」中使用“全部启动”。'};return null;});

type GroupKey='api'|'rule'|'spider';
const groupMeta:Record<GroupKey,{label:string;description:string}>={api:{label:'接口类来源',description:'CMS XML / JSON / Type4 等声明式接口'},rule:{label:'规则与网盘',description:'XYQ / XBPQ / AList 等规则或索引来源'},spider:{label:'Spider / 可执行来源',description:'JS / CatVod / JAR / Plugin，伴侣在线或授权后可执行'}};
function groupKey(kind:SourceKind):GroupKey{if(kind==='T0_XML'||kind==='T1_JSON'||kind==='T4_EXT')return'api';if(kind==='T3_XYQ'||kind==='T3_XBPQ'||kind==='DRIVE_ALIST')return'rule';return'spider';}
const sourceGroups=computed(()=>{const ranks=new Map<string,number>();sourceOrder.value.forEach((id,index)=>{if(!ranks.has(id))ranks.set(id,index);});const baseIndex=new Map<string,number>();sources.value.forEach((item,index)=>baseIndex.set(item.id,index));return Object.entries(groupMeta).map(([key,meta])=>({key:key as GroupKey,...meta,items:sources.value.filter(source=>groupKey(source.kind)===key).sort((a,b)=>(ranks.get(a.id)??(1000000+(baseIndex.get(a.id)??0)))-(ranks.get(b.id)??(1000000+(baseIndex.get(b.id)??0))))})).filter(group=>group.items.length>0);});
const liveOriginMeta={local:{label:'本地播放列表',origins:['local-file']},remote:{label:'网络播放列表',origins:['remote-playlist']},tvbox:{label:'TVBox / FongMi 配置直播',origins:['tvbox']},other:{label:'其他直播来源',origins:['manual',undefined]}} as const;
const liveGroups=computed(()=>Object.entries(liveOriginMeta).map(([key,meta])=>({key,label:meta.label,items:visibleItems(liveSources.value).filter(item=>(meta.origins as readonly (string|undefined)[]).includes(item.origin))})).filter(group=>group.items.length));

interface ImportGroup{id:string;label:string;importedAt:string;pointSources:SourceConfig[];liveSources:LiveSourceConfig[];compatible:number;incompatible:number;pending:number;}
const importGroups=computed<ImportGroup[]>(()=>{const groups=new Map<string,ImportGroup>();const ensure=(id:string,label:string,importedAt:string)=>{let group=groups.get(id);if(!group){group={id,label,importedAt,pointSources:[],liveSources:[],compatible:0,incompatible:0,pending:0};groups.set(id,group);}return group;};for(const source of sources.value)if(source.importGroupId)ensure(source.importGroupId,source.sourceLabel??'导入配置',source.importedAt??'').pointSources.push(source);for(const source of liveSources.value)if(source.importGroupId)ensure(source.importGroupId,source.sourceLabel??source.name,source.importedAt??'').liveSources.push(source);for(const group of groups.values())for(const source of [...group.pointSources,...group.liveSources]){const item=healthMap.value.get(source.id);if(!item)group.pending+=1;else if(item.ok)group.compatible+=1;else group.incompatible+=1;}return[...groups.values()].sort((a,b)=>b.importedAt.localeCompare(a.importedAt));});
const importGroupLabels=computed(()=>new Map(importGroups.value.map(group=>[group.id,group.label])));
const liveSourceIds=computed(()=>new Set(liveSources.value.map(source=>source.id)));
const compatibilityFilter=ref<'all'|'compatible'|'incompatible'|'pending'|'partial'|'runtime'>('all');
const compatibilityRows=computed(()=>{const rows=[...sources.value.map(source=>({source,type:'点播',group:source.importGroupId?(importGroupLabels.value.get(source.importGroupId)??'导入配置'):'未归组'})),...liveSources.value.map(source=>({source,type:'直播',group:source.importGroupId?(importGroupLabels.value.get(source.importGroupId)??'导入配置'):'未归组'}))].map(row=>({...row,health:healthMap.value.get(row.source.id)}));const labels={compatible:['接口通过','列表已解析','伴侣可用'],incompatible:['检查失败','不兼容'],pending:['待启用','待验证','待重试','待授权'],partial:['部分兼容'],runtime:['需要运行时']};return compatibilityFilter.value==='all'?rows:rows.filter(row=>labels[compatibilityFilter.value as keyof typeof labels].includes(sourceCapabilities(row.health,row.type==='直播').label));});

function originLabel(source:LiveSourceConfig){if(source.origin==='local-file')return'本地文件';if(source.origin==='remote-playlist')return'网络 URL';if(source.origin==='tvbox')return'TVBox/FongMi';return'手工';}
const editDraft=reactive({id:'',name:'',endpoint:'',ext:'',jar:''});const editLiveDraft=reactive({id:'',name:'',epg:'',userAgent:''});const editOpen=ref(false);const editLiveOpen=ref(false);
function openEdit(source:SourceConfig){editDraft.id=source.id;editDraft.name=source.name;editDraft.endpoint=source.endpoint;editDraft.ext=source.ext??'';editDraft.jar=source.jar??'';editOpen.value=true;}
async function saveEdit(){error.value='';const source=sources.value.find(item=>item.id===editDraft.id);if(!source){editOpen.value=false;return;}try{await window.desktop.source.save({...source,name:editDraft.name.trim()||source.name,endpoint:editDraft.endpoint.trim()||source.endpoint,...(editDraft.ext.trim()?{ext:editDraft.ext.trim()}:{ext:undefined}),...(editDraft.jar.trim()?{jar:editDraft.jar.trim()}:{jar:undefined})});editOpen.value=false;importMessage.value=`来源「${source.name}」已保存。`;await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);}}
function openEditLive(source:LiveSourceConfig){editLiveDraft.id=source.id;editLiveDraft.name=source.name;editLiveDraft.epg=source.epg??'';editLiveDraft.userAgent=Object.entries(source.headers??{}).find(([key])=>key.toLowerCase()==='user-agent')?.[1]??'';editLiveOpen.value=true;}
async function saveEditLive(){error.value='';const source=liveSources.value.find(item=>item.id===editLiveDraft.id);if(!source){editLiveOpen.value=false;return;}try{const headers={...source.headers};for(const key of Object.keys(headers))if(key.toLowerCase()==='user-agent')delete headers[key];if(editLiveDraft.userAgent.trim())headers['User-Agent']=editLiveDraft.userAgent.trim();await window.desktop.live.saveSource({...source,name:editLiveDraft.name.trim()||source.name,epg:editLiveDraft.epg.trim()||undefined,headers:Object.keys(headers).length?headers:undefined});editLiveOpen.value=false;importMessage.value=`直播来源「${source.name}」已保存。`;await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);}}

type DeleteDraft={kind:'vod'|'live'|'group';id:string;name:string;confirmText:string;counts:Array<{label:string;count:number|null}>};
const deleteDraft=ref<DeleteDraft|null>(null);
const vodSourcesHeading=ref<HTMLElement|null>(null);
const liveSourcesHeading=ref<HTMLElement|null>(null);
function syncDialog(element:unknown,open:boolean){if(!(element instanceof HTMLDialogElement))return;if(open&&!element.open)element.showModal();else if(!open&&element.open)element.close();}
function deleteReady(){return Boolean(deleteDraft.value&&deleteDraft.value.confirmText===deleteDraft.value.name);}
async function requestRemove(source:SourceConfig){error.value='';try{const [favorites,history]=await Promise.all([listVodFavorites().catch(()=>null),window.desktop.history.list(1000).catch(()=>null)]);deleteDraft.value={kind:'vod',id:source.id,name:source.name,confirmText:'',counts:[{label:'点播来源本身',count:1},{label:'关联收藏',count:favorites?.filter(item=>item.sourceId===source.id).length??null},{label:'最近200条历史中的关联项',count:history?.filter(item=>item.sourceId===source.id).length??null}]};}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function requestRemoveLive(source:LiveSourceConfig){error.value='';try{const [channels,favorites,reservations,epg]=await Promise.all([window.desktop.live.channels(source.id).catch(()=>null),window.desktop.live.favorites().then(items=>items.filter(item=>item.liveSourceId===source.id)).catch(()=>null),window.desktop.reservation.list().then(items=>items.filter(item=>item.liveSourceId===source.id)).catch(()=>null),window.desktop.epg.list(source.id).catch(()=>null)]);deleteDraft.value={kind:'live',id:source.id,name:source.name,confirmText:'',counts:[{label:'直播频道',count:channels?.reduce((sum,group)=>sum+group.channels.length,0)??null},{label:'直播收藏',count:favorites?.length??null},{label:'节目预约',count:reservations?.length??null},{label:'EPG 节目单条目',count:epg?.length??null},...(source.origin==='local-file'?[{label:'托管的播放列表文件',count:1}]:[])]};}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function deleteImportGroup(group:ImportGroup){const removedIds=new Set(group.pointSources.map(item=>item.id));const result=await window.desktop.source.removeImportGroup(group.id);if(removedIds.has(localStorage.getItem('vod.sourceId')??''))localStorage.removeItem('vod.sourceId');if(group.liveSources.some(item=>item.id===localStorage.getItem('live.sourceId')))localStorage.removeItem('live.sourceId');const failures=result.managedFileFailures??[];importMessage.value=failures.length?`导入源「${group.label}」的记录已删除：${result.pointSources} 个点播、${result.liveSources} 个直播；托管文件清理未全部完成。`:`导入源「${group.label}」已删除：${result.pointSources} 个点播、${result.liveSources} 个直播及全部关联数据。`;await reload();if(failures.length)error.value=[error.value,`${failures.length} 个托管播放列表文件未能删除。残留来源ID：${failures.map(item=>item.sourceId).join('、')}`].filter(Boolean).join('；');}
async function requestRemoveGroup(group:ImportGroup){if(checkingGroups.value.has(group.id)||groupDeleteBusy.value.has(group.id))return;const total=group.pointSources.length+group.liveSources.length;if(!window.confirm(`确认一键删除导入源「${group.label}」？\n\n将删除 ${group.pointSources.length} 个点播来源、${group.liveSources.length} 个直播来源（共 ${total} 个）以及关联的兼容性、历史、收藏、EPG 和预约数据。此操作不可恢复。`))return;const next=new Set(groupDeleteBusy.value);next.add(group.id);groupDeleteBusy.value=next;error.value='';importMessage.value=`正在删除导入源「${group.label}」…`;try{await deleteImportGroup(group);}catch(value){error.value=value instanceof Error?value.message:String(value);importMessage.value=`删除导入源「${group.label}」失败。`;}finally{const done=new Set(groupDeleteBusy.value);done.delete(group.id);groupDeleteBusy.value=done;}}
async function confirmDelete(){const draftVal=deleteDraft.value;if(!draftVal||!deleteReady())return;deleteDraft.value=null;try{if(draftVal.kind==='vod'){const source=sources.value.find(item=>item.id===draftVal.id);if(!source)throw new Error('点播来源不存在或已经删除');await remove(source);}else if(draftVal.kind==='live'){const source=liveSources.value.find(item=>item.id===draftVal.id);if(!source)throw new Error('直播来源不存在或已经删除');await removeLive(source);}else{const group=importGroups.value.find(item=>item.id===draftVal.id);if(!group)throw new Error('导入源不存在或已经删除');await deleteImportGroup(group);}await nextTick();if(document.activeElement===document.body){const heading=draftVal.kind==='live'?liveSourcesHeading.value:vodSourcesHeading.value;heading?.focus();}}catch(value){error.value=value instanceof Error?value.message:String(value);}}

const bulkHealthBusy=ref(false);const bulkHealthProgress=ref('');let bulkHealthCancel=false;
async function runBulkHealth(){if(bulkHealthBusy.value){bulkHealthCancel=true;bulkHealthProgress.value='正在停止：等待当前检测结束，不再启动后续检测。';return;}const targets=sources.value.filter(item=>item.enabled);if(!targets.length){error.value='没有已启用的点播来源可检测。';return;}bulkHealthCancel=false;bulkHealthBusy.value=true;error.value='';let completed=0;try{for(const source of targets){if(bulkHealthCancel)break;bulkHealthProgress.value=`健康检测中 ${completed+1}/${targets.length} · ${source.name}`;const ownsMarker=!auditing.value.has(source.id);if(ownsMarker)auditing.value=new Set([...auditing.value,source.id]);try{audit.value=await window.desktop.source.audit(source.id);health.value=await window.desktop.source.health();}catch(value){error.value=value instanceof Error?value.message:String(value);}finally{completed++;if(ownsMarker){const done=new Set(auditing.value);done.delete(source.id);auditing.value=done;}}}bulkHealthProgress.value=bulkHealthCancel?`已取消后续检测（已处理 ${completed}/${targets.length}）`:`健康检测完成：${targets.length} 个来源`;importMessage.value=bulkHealthProgress.value;}finally{bulkHealthBusy.value=false;}}

async function reload(clearError=true){
  if(reloadTimer){clearTimeout(reloadTimer);reloadTimer=undefined;}
  const generation=++reloadGeneration;
  if(totalCount.value===0)loading.value=true;
  if(clearError)error.value='';
  try{
    const results=await Promise.allSettled([window.desktop.source.list(),window.desktop.live.listSources(),window.desktop.source.health(),window.desktop.settings.list(),window.desktop.source.executableStatus(),window.desktop.companion?.status?.()??Promise.resolve(null)]);
    if(generation!==reloadGeneration)return;
    const [point,live,healthResult,settingsResult,trust,companionResult]=results;
    if(point.status==='fulfilled')sources.value=retainUnchangedRows(sources.value,point.value,'id');
    if(live.status==='fulfilled')liveSources.value=retainUnchangedRows(liveSources.value,live.value,'id');
    if(healthResult.status==='fulfilled')health.value=retainUnchangedRows(health.value,healthResult.value,'sourceId');
    if(trust.status==='fulfilled')executableStates.value=retainUnchangedRows(executableStates.value,trust.value,'sourceId');
    if(companionResult.status==='fulfilled'&&companionResult.value)companionConnected.value=Boolean(companionResult.value.config?.enabled&&companionResult.value.probe?.ok);
    const failed=results.filter(item=>item.status==='rejected');
    if(failed.length)error.value=failed.map(item=>String(item.reason instanceof Error?item.reason.message:item.reason)).join('；');
    if(settingsResult.status==='fulfilled')try{const parsed=JSON.parse(settingsResult.value['source.order']??'[]') as unknown;const order=Array.isArray(parsed)?parsed.filter((item):item is string=>typeof item==='string'):[];if(JSON.stringify(order)!==JSON.stringify(sourceOrder.value))sourceOrder.value=order;}catch{if(sourceOrder.value.length)sourceOrder.value=[];}
    pageState.save<SourcesPageSnapshot>('sources',{sources:sources.value,liveSources:liveSources.value,health:health.value,executableStates:executableStates.value,sourceOrder:sourceOrder.value});
  }catch(value){if(generation===reloadGeneration)error.value=value instanceof Error?value.message:String(value);}
  finally{if(generation===reloadGeneration)loading.value=false;}
}
function retainUnchangedRows<T>(previous:T[],incoming:T[],key:keyof T):T[]{const existing=new Map(previous.map(item=>[item[key],item]));const next=incoming.map(item=>{const old=existing.get(item[key]);return old!==undefined&&JSON.stringify(old)===JSON.stringify(item)?old:item;});return next.length===previous.length&&next.every((item,index)=>item===previous[index])?previous:next;}
function startSourceDrag(source:SourceConfig,event:DragEvent){if(sourceOrderBusy.value){event.preventDefault();return;}draggedSourceId.value=source.id;if(event.dataTransfer){event.dataTransfer.effectAllowed='move';event.dataTransfer.setData('text/plain',source.id);}}
async function stepSource(source:SourceConfig,direction:-1|1){if(sourceOrderBusy.value)return;const items=sourceGroups.value.find(group=>group.key===groupKey(source.kind))?.items??[];const target=items[items.findIndex(item=>item.id===source.id)+direction];if(!target)return;draggedSourceId.value=source.id;await moveSource(target.id);}
async function moveSource(targetId:string){const sourceId=draggedSourceId.value;draggedSourceId.value='';if(sourceOrderBusy.value||!sourceId||sourceId===targetId)return;const source=sources.value.find(item=>item.id===sourceId),target=sources.value.find(item=>item.id===targetId);if(!source||!target||groupKey(source.kind)!==groupKey(target.kind))return;const previous=[...sourceOrder.value],ids=new Set(sources.value.map(item=>item.id));const order=[...new Set([...previous,...ids])].filter(id=>ids.has(id));const from=order.indexOf(sourceId),to=order.indexOf(targetId);order.splice(from,1);order.splice(to,0,sourceId);sourceOrder.value=order;sourceOrderBusy.value=true;error.value='';try{const ok=await window.desktop.settings.set('source.order',JSON.stringify(order));if(!ok)throw new Error('来源排序未确认保存');importMessage.value='来源顺序已保存。';}catch(value){sourceOrder.value=previous;error.value=value instanceof Error?value.message:String(value);}finally{sourceOrderBusy.value=false;}}

async function addSource(){error.value='';try{const executable=isExecutable(draft.kind);await window.desktop.source.save({id:crypto.randomUUID(),name:draft.name.trim(),endpoint:draft.endpoint.trim(),kind:draft.kind,enabled:!executable,trust:executable?'B':'A',...(draft.ext.trim()?{ext:draft.ext.trim()}:{}),...(draft.jar.trim()?{jar:draft.jar.trim()}:{})});draft.name='';draft.endpoint='';draft.ext='';draft.jar='';manualOpen.value=false;importMessage.value=executable?'可执行来源已添加并保持停用；请审核批准或通过伴侣运行后启用。':'手工来源已添加。';await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function toggle(source:SourceConfig){error.value='';try{const next=!source.enabled;await window.desktop.source.save({...source,enabled:next});importMessage.value=`点播来源「${source.name}」已${next?'启用':'停用'}。`;await reload();}catch(value){error.value=`切换「${source.name}」失败：`+(value instanceof Error?value.message:String(value));}}
async function toggleLive(source:LiveSourceConfig){error.value='';try{const next=!source.enabled;await window.desktop.live.saveSource({...source,enabled:next});importMessage.value=`直播来源「${source.name}」已${next?'启用':'停用'}。`;await reload();}catch(value){error.value=`切换「${source.name}」失败：`+(value instanceof Error?value.message:String(value));}}
async function remove(source:SourceConfig){const ok=await window.desktop.source.remove(source.id);if(!ok)throw new Error(`点播来源「${source.name}」不存在或删除未确认`);importMessage.value=`点播来源「${source.name}」及其关联数据已删除。`;await reload();}
async function removeLive(source:LiveSourceConfig){const ok=await window.desktop.live.removeSource(source.id);if(!ok)throw new Error(`直播来源「${source.name}」不存在或删除未确认`);importMessage.value=`直播来源「${source.name}」已级联删除。`;await reload();}
function dialogEscape(event:KeyboardEvent){if(event.key!=='Escape')return;deleteDraft.value=null;editOpen.value=false;editLiveOpen.value=false;manualOpen.value=false;bulkMenuOpen.value=false;}
function focusImportBar(){importTab.value='config';void nextTick(()=>importInputRef.value?.focus());}
function toggleAlertFilter(){onlyUnhealthy.value=!onlyUnhealthy.value;if(onlyUnhealthy.value&&workspaceTab.value==='compat')compatibilityFilter.value='incompatible';}

const onlyUnhealthy=ref(false);
const sourcePage=ref<HTMLElement|null>(null);
const sourcePages=reactive<Record<string,number>>({});
const sourceSearch=ref('');
function matchesSource(source:{name?:string;endpoint?:string;url?:string}){const query=sourceSearch.value.trim().toLocaleLowerCase();return !query||[source.name,source.endpoint,source.url].some(value=>value?.toLocaleLowerCase().includes(query));}
function pageFor(key:string,total:number){return clampSourcePage(sourcePages[key]??1,total);}
function setSourcePage(key:string,page:number){sourcePages[key]=page;draggedSourceId.value='';}
watch([onlyUnhealthy,sourceSearch,compatibilityFilter],()=>{for(const key of Object.keys(sourcePages))delete sourcePages[key];});
watch(importText,(val)=>{if(val.includes('\n')||val.trim().startsWith('{'))importExpanded.value=true;else if(!val.trim())importExpanded.value=false;});

const filteredCompatibilityRows=computed(()=>compatibilityRows.value.filter(row=>matchesSource(row.source)&&(!onlyUnhealthy.value||row.health?.ok===false)));
const renderedCompatibilityRows=computed(()=>sourcePageItems(filteredCompatibilityRows.value,sourcePages.compatibility??1));
function renderedItems<T extends {id:string;name?:string;endpoint?:string;url?:string}>(items:T[],key:string):T[]{return sourcePageItems(visibleItems(items),sourcePages[key]??1);}
function visibleItems<T extends {id:string;name?:string;endpoint?:string;url?:string}>(items:T[]):T[]{return items.filter(item=>matchesSource(item)&&(!onlyUnhealthy.value||healthMap.value.get(item.id)?.ok===false));}
onMounted(()=>{window.addEventListener('keydown',dialogEscape);if(route.query.filter==='unhealthy')onlyUnhealthy.value=true;void reload();});
onBeforeUnmount(()=>{bulkHealthCancel=true;reloadGeneration++;if(reloadTimer){clearTimeout(reloadTimer);reloadTimer=undefined;}pageState.save<SourcesPageSnapshot>('sources',{sources:sources.value,liveSources:liveSources.value,health:health.value,executableStates:executableStates.value,sourceOrder:sourceOrder.value});window.removeEventListener('keydown',dialogEscape);});

function compatibilitySummary(items:{compatible:boolean}[]|undefined){const values=items??[],compatible=values.filter(item=>item.compatible).length;return`接口/列表检查通过 ${compatible} 个，未通过 ${values.length-compatible} 个`;}
async function importConfig(){error.value='';importMessage.value='正在导入并逐来源检查兼容性…';try{const result=await window.desktop.config.importText(importText.value);importMessage.value='已导入 '+result.sources.length+' 个点播源、'+result.liveSources.length+' 个直播源；'+compatibilitySummary(result.compatibility)+(result.warnings.length?'；'+result.warnings.join('；'):'');importText.value='';importExpanded.value=false;toast.success('配置导入完成',importMessage.value);await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);toast.error('配置导入失败',error.value);}}
async function importConfigFile(){error.value='';importMessage.value='正在导入并逐来源检查兼容性…';try{const result=await window.desktop.config.importFile();if(result.canceled){importMessage.value='已取消导入本地配置。';return;}if(result.result){importMessage.value='本地配置已导入：'+result.result.sources.length+' 个点播源、'+result.result.liveSources.length+' 个直播源；'+compatibilitySummary(result.result.compatibility);await reload();}}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function importLiveFile(){error.value='';importMessage.value='正在导入并检查直播来源兼容性…';try{const result=await window.desktop.live.importFile();if(result.canceled){importMessage.value='已取消导入直播列表。';return;}if(!result.canceled){importMessage.value='本地直播列表已导入，共 '+(result.channelCount??0)+' 个频道；'+compatibilitySummary(result.compatibility);await reload();}}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function importLiveUrl(){error.value='';importMessage.value='正在导入并检查直播来源兼容性…';try{const result=await window.desktop.live.importUrl({url:liveDraft.url.trim(),...(liveDraft.name.trim()?{name:liveDraft.name.trim()}:{}),...(liveDraft.epg.trim()?{epg:liveDraft.epg.trim()}:{}),...(liveDraft.userAgent.trim()?{userAgent:liveDraft.userAgent.trim()}:{})});importMessage.value='网络直播列表已导入，共 '+result.channelCount+' 个频道；'+compatibilitySummary(result.compatibility);liveDraft.name='';liveDraft.url='';liveDraft.epg='';liveDraft.userAgent='';await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);}}
async function checkGroup(group:ImportGroup){const next=new Set(checkingGroups.value);next.add(group.id);checkingGroups.value=next;error.value='';importMessage.value=`正在重新检查「${group.label}」的 ${group.pointSources.length+group.liveSources.length} 个来源…`;try{const results=await window.desktop.source.checkImportGroup(group.id);importMessage.value=`「${group.label}」检查完成：${compatibilitySummary(results)}`;health.value=await window.desktop.source.health();}catch(value){error.value=value instanceof Error?value.message:String(value);}finally{const done=new Set(checkingGroups.value);done.delete(group.id);checkingGroups.value=done;}}
async function executableAction(source:SourceConfig,action:'review'|'approve'|'revoke'){const next=new Set(executableBusy.value);next.add(source.id);executableBusy.value=next;error.value='';try{if(action==='review'){const result=await window.desktop.source.reviewExecutable(source.id);importMessage.value=result.canceled?'已取消导出':`代码已导出供审核：${result.path??''}。完成文件审核后点击“批准已审核版本”。`;}else if(action==='approve'){const result=await window.desktop.source.approveExecutable(source.id);importMessage.value=result.approved?'此代码版本已获执行授权；代码或配置更新后需要重新审核。':'未批准执行';}else{await window.desktop.source.revokeExecutable(source.id);importMessage.value='执行授权已撤销，现有来源运行时已停止。';}await reload();}catch(value){error.value=value instanceof Error?value.message:String(value);}finally{const done=new Set(executableBusy.value);done.delete(source.id);executableBusy.value=done;}}
async function runAudit(source:SourceConfig){const next=new Set(auditing.value);next.add(source.id);auditing.value=next;error.value='';try{audit.value=await window.desktop.source.audit(source.id);health.value=await window.desktop.source.health();}catch(value){error.value=value instanceof Error?value.message:String(value);}finally{const done=new Set(auditing.value);done.delete(source.id);auditing.value=done;}}
async function exportAudit(sourceId:string){error.value='';try{const result=await window.desktop.source.exportAudit(sourceId);importMessage.value=result.canceled?'已取消导出':`审计报告已导出：${result.path??''}`;}catch(value){error.value=value instanceof Error?value.message:String(value);}}
function fillExample(){importText.value='https://raw.githubusercontent.com/cwe88108/free-new-desk-public/main/examples/tvbox-sample.json';importMessage.value='这是本项目维护的最小 TVBox 示例配置；导入远程配置前仍会要求确认域名。';}
async function copySource(source:SourceConfig|LiveSourceConfig){const local=source.endpoint.startsWith('fnd-local://');const value=local?source.sourceLabel:source.endpoint;if(!value)return;error.value='';importMessage.value='';try{const ok=await window.desktop.app.action({copy:value});if(!ok)throw new Error('系统未确认写入剪贴板');importMessage.value=local?'来源文件路径已复制':'来源地址已复制';}catch(errorValue){error.value='复制来源地址失败：'+(errorValue instanceof Error?errorValue.message:String(errorValue));}}
function compatibilityTip(message:string|undefined){if(!message)return'';if(/SRC_JAR_NEEDS_ANDROID|SRC_JAR_DEX_UNSUPPORTED|unsupported-runtime:\s*android/i.test(message))return companionConnected.value?'Android 伴侣已连接，该历史记录已过时；点击「重检」或「健康检测」即可刷新状态。':'该来源的 JAR 依赖 Android DEX / 系统框架；请前往「设置 → Android 伴侣」连接伴侣端后重试。';if(/ANDROID_COMPANION_/i.test(message))return message;if(/SOURCE_EXECUTABLE_NOT_APPROVED/i.test(message))return'先导出来源代码、规则和依赖完成审核，再批准当前版本执行。';if(/ClassNotFoundException/i.test(message))return'配置指定的 Spider 类不在当前 JAR 中，请更换匹配的 spider JAR 或停用该来源。';if(/timeout|timed out/i.test(message))return'来源响应超时，可检查网络、UA/Referer 或降低该来源优先级。';if(/403|forbidden/i.test(message))return'来源拒绝访问，通常需要正确的 User-Agent、Referer、Cookie 或来源已失效。';if(/format|parse/i.test(message))return'返回格式与声明类型不匹配，请核对接口类型或规则。';return message;}
function compatibilityLabel(sourceId:string){return sourceCapabilities(healthMap.value.get(sourceId),liveSourceIds.value.has(sourceId)).label;}
function compatibilityClass(sourceId:string){const label=compatibilityLabel(sourceId);return{safe:label==='接口通过'||label==='列表已解析'||label==='伴侣可用',danger:label==='检查失败'||label==='不兼容',pending:label!=='接口通过'&&label!=='列表已解析'&&label!=='伴侣可用'&&label!=='检查失败'&&label!=='不兼容'};}
async function applyBulk(pointItems:SourceConfig[],liveItems:LiveSourceConfig[],enabled:boolean,label:string){bulkMenuOpen.value=false;bulkBusy.value=true;error.value='';try{const pointTargets=pointItems.filter(source=>source.enabled!==enabled),liveTargets=liveItems.filter(source=>source.enabled!==enabled);const result=await window.desktop.source.setEnabledBulk({vodSourceIds:pointTargets.map(item=>item.id),liveSourceIds:liveTargets.map(item=>item.id),enabled}),failedIds=new Set(result.failed.map(item=>item.sourceId));for(const source of pointTargets)if(!failedIds.has(source.id))source.enabled=enabled;for(const source of liveTargets)if(!failedIds.has(source.id))source.enabled=enabled;importMessage.value=label+'完成：修改 '+result.changed+' 个，未变化 '+result.unchanged+' 个，失败 '+result.failed.length+' 个。';if(result.failed.length)error.value=result.failed.slice(0,3).map(item=>item.sourceId+'：'+item.reason).join('；');await reload(false);}catch(value){error.value=value instanceof Error?value.message:String(value);}finally{bulkBusy.value=false;}}
async function setPointSources(items:SourceConfig[],enabled:boolean){await applyBulk(items,[],enabled,enabled?'启动本组':'停用本组');}
async function setLiveSources(enabled:boolean){await applyBulk([],liveSources.value,enabled,enabled?'启动全部直播来源':'停用全部直播来源');}
async function setAll(enabled:boolean){await applyBulk(sources.value,liveSources.value,enabled,enabled?'全部启动':'全部停用');}
async function setCompatibilitySources(compatible:boolean,enabled:boolean,label:string){const ids=new Set(health.value.filter(item=>item.ok===compatible).map(item=>item.sourceId));const point=sources.value.filter(item=>ids.has(item.id)),live=liveSources.value.filter(item=>ids.has(item.id));if(point.length+live.length===0){bulkMenuOpen.value=false;importMessage.value=compatible?'没有检查通过的来源可启用。':'没有检查失败的来源可停用。';return;}await applyBulk(point,live,enabled,label);}
</script>

<template>
  <section ref="sourcePage" class="page sources-page">
    <header class="src-head">
      <div>
        <h1>来源管理</h1>
        <p>点播配置与 IPTV 播放列表统一管理，按导入批次维护并保留接口原序。</p>
      </div>
      <div class="src-head-actions">
        <button class="primary-button" @click="focusImportBar">+ 导入配置 / 直播</button>
        <button class="secondary-button" :disabled="!bulkHealthBusy&&sources.length===0" @click="runBulkHealth">
          {{bulkHealthBusy?'停止检测':'健康检测'}}
        </button>
        <button class="secondary-button icon-btn" title="刷新来源列表" :disabled="bulkBusy" @click="reload()">
          <AppIcon name="action-refresh" :size="15"/>
        </button>
        <div class="bulk-dropdown">
          <button class="secondary-button" :disabled="bulkBusy" @click="bulkMenuOpen=!bulkMenuOpen">
            批量操作 ▾
          </button>
          <div v-if="bulkMenuOpen" class="bulk-menu" @mouseleave="bulkMenuOpen=false">
            <button :disabled="totalCount===0" @click="setAll(true)">全部启动</button>
            <button :disabled="totalCount===0" @click="setAll(false)">全部停用</button>
            <button :disabled="passedCount===0" @click="setCompatibilitySources(true,true,'启用检查通过来源')">仅启用通过来源</button>
            <button :disabled="unhealthyCount===0" @click="setCompatibilitySources(false,false,'停止检查失败来源')">停用检查失败来源</button>
            <hr/>
            <button @click="bulkMenuOpen=false;router.push({path:'/settings',query:{section:'companion'}})">
              {{companionConnected?'✓ Android 伴侣已连接':'配置 Android 伴侣'}}
            </button>
          </div>
        </div>
      </div>
    </header>

    <section class="kpi-strip">
      <article class="card kpi-card">
        <div class="kpi-top"><span>全部来源</span><span>点播 {{sources.length}} · 直播 {{liveSources.length}}</span></div>
        <div class="kpi-main"><strong>{{totalCount}}</strong><span>100%</span></div>
        <div class="kpi-bar"><i style="width:100%"/></div>
      </article>
      <article class="card kpi-card">
        <div class="kpi-top"><span>已启用</span><span>可用通道</span></div>
        <div class="kpi-main"><strong>{{enabledCount}}</strong><span>占比 {{enabledPercent}}%</span></div>
        <div class="kpi-bar"><i :style="{width:enabledPercent+'%'}"/></div>
      </article>
      <article class="card kpi-card">
        <div class="kpi-top"><span>检查通过</span><span>{{companionConnected?'伴侣在线':'桌面直连'}}</span></div>
        <div class="kpi-main"><strong>{{passedCount}}</strong><span>通过率 {{passedPercent}}%</span></div>
        <div class="kpi-bar"><i class="good" :style="{width:passedPercent+'%'}"/></div>
      </article>
      <article class="card kpi-card alert-card" role="button" tabindex="0" :class="{active:onlyUnhealthy}" @click="toggleAlertFilter" @keyup.enter="toggleAlertFilter">
        <div class="kpi-top"><span>待处理异常</span><span>{{onlyUnhealthy?'已筛选异常':'点击筛选'}}</span></div>
        <div class="kpi-main"><strong>{{alertCount}}</strong><span>失败 {{unhealthyCount}} · 待审 {{confirmCount}}</span></div>
        <div class="kpi-bar"><i class="warn" :style="{width:alertPercent+'%'}"/></div>
      </article>
    </section>

    <section class="card quick-import">
      <div class="segmented" role="tablist">
        <button :class="{active:importTab==='config'}" @click="importTab='config'">TVBox 配置</button>
        <button :class="{active:importTab==='local-live'}" @click="importTab='local-live'">本地直播</button>
        <button :class="{active:importTab==='remote-live'}" @click="importTab='remote-live'">网络直播</button>
      </div>
      <template v-if="importTab==='config'">
        <div class="qi-input-area">
          <textarea v-if="importExpanded" ref="importInputRef" v-model="importText" rows="3" placeholder="粘贴 TVBox / FongMi 配置 URL 或完整 JSON"/>
          <input v-else ref="importInputRef" v-model="importText" type="text" placeholder="输入 TVBox / FongMi 配置 URL，或直接粘贴 JSON" @keyup.enter="importText.trim()&&importConfig()"/>
        </div>
        <button class="primary-button" :disabled="!importText.trim()" @click="importConfig">立即导入</button>
        <span class="qi-divider"/>
        <button class="secondary-button" @click="importConfigFile">选择文件</button>
        <button class="secondary-button" @click="manualOpen=true">手工添加</button>
        <button class="text-link" @click="fillExample">示例</button>
      </template>
      <template v-else-if="importTab==='local-live'">
        <span class="qi-note">支持 M3U / M3U8 / TXT / JSON，文件会复制到托管目录作为独立直播来源。</span>
        <button class="primary-button" @click="importLiveFile">选择本地播放列表</button>
      </template>
      <template v-else>
        <input v-model="liveDraft.url" class="qi-flex" placeholder="https://example.com/playlist.m3u"/>
        <input v-model="liveDraft.name" class="qi-short" placeholder="名称（可选）"/>
        <input v-model="liveDraft.epg" class="qi-short" placeholder="EPG URL（可选）"/>
        <button class="primary-button" :disabled="!liveDraft.url.trim()" @click="importLiveUrl">导入网络列表</button>
      </template>
    </section>

    <div v-if="importMessage||bulkHealthProgress||error" class="src-feedback">
      <p v-if="error" class="error-banner">{{error}}</p>
      <p v-else class="status-line">{{bulkHealthProgress||importMessage}}</p>
    </div>

    <div v-if="sourceStateBanner" class="panel source-state-banner" :data-state="sourceStateBanner.kind">
      <strong>{{sourceStateBanner.title}}</strong><span>{{sourceStateBanner.detail}}</span>
    </div>

    <section v-if="importGroups.length" class="batches-row">
      <div class="section-mini-head">
        <span>导入批次（{{importGroups.length}}）</span>
        <small>点击重检可按当前伴侣状态刷新全组兼容性；删除将级联清理关联数据</small>
      </div>
      <div class="batch-grid">
        <article v-for="group in importGroups" :key="group.id" class="batch-card">
          <div class="batch-info">
            <strong :title="group.label">{{group.label}}</strong>
            <small>{{group.importedAt?new Date(group.importedAt).toLocaleDateString():'时间未知'}} · 点播 {{group.pointSources.length}} · 直播 {{group.liveSources.length}}</small>
          </div>
          <div class="batch-right">
            <div class="batch-pills">
              <span class="mini-pill good">通 {{group.compatible}}</span>
              <span v-if="group.incompatible" class="mini-pill danger">败 {{group.incompatible}}</span>
              <span v-if="group.pending" class="mini-pill warn">待 {{group.pending}}</span>
            </div>
            <button class="op-btn icon-only" title="重新检查全组" :disabled="checkingGroups.has(group.id)||groupDeleteBusy.has(group.id)" @click="checkGroup(group)">
              <AppIcon name="action-refresh" :size="13"/>
            </button>
            <button class="op-btn icon-only danger-icon" title="一键删除导入批次" :disabled="checkingGroups.has(group.id)||groupDeleteBusy.has(group.id)" @click="requestRemoveGroup(group)">
              <AppIcon name="action-trash" :size="13"/>
            </button>
          </div>
        </article>
      </div>
    </section>

    <div class="sources-main-wrap">
      <section class="card sources-workspace-card">
        <div class="workspace-tabs-bar">
          <div class="view-tabs" role="tablist">
            <button class="view-tab" :class="{active:workspaceTab==='vod'}" @click="workspaceTab='vod'">
              点播来源 <span class="cnt">{{sources.length}}</span>
            </button>
            <button class="view-tab" :class="{active:workspaceTab==='live'}" @click="workspaceTab='live'">
              直播播放列表 <span class="cnt">{{liveSources.length}}</span>
            </button>
            <button class="view-tab" :class="{active:workspaceTab==='compat'}" @click="workspaceTab='compat'">
              兼容性明细 <span class="cnt">{{compatibilityRows.length}}</span>
            </button>
          </div>
          <div class="ws-right-actions">
            <button v-if="workspaceTab==='live'&&liveSources.length" class="op-btn" :disabled="bulkBusy" @click="setLiveSources(true)">启动全部直播</button>
            <button v-if="workspaceTab==='live'&&liveSources.length" class="op-btn" :disabled="bulkBusy" @click="setLiveSources(false)">停用全部直播</button>
          </div>
        </div>

        <div class="table-toolbar">
          <div class="input-wrap">
            <AppIcon name="nav-search" :size="14"/>
            <input v-model="sourceSearch" type="search" placeholder="筛选来源名称或地址…" aria-label="筛选来源名称或地址" data-search-input/>
          </div>
          <div v-if="workspaceTab==='compat'" class="filter-chips">
            <button class="fchip" :class="{active:compatibilityFilter==='all'}" @click="compatibilityFilter='all'">全部</button>
            <button class="fchip" :class="{active:compatibilityFilter==='compatible'}" @click="compatibilityFilter='compatible'">通过</button>
            <button class="fchip" :class="{active:compatibilityFilter==='incompatible'}" @click="compatibilityFilter='incompatible'">失败</button>
            <button class="fchip" :class="{active:compatibilityFilter==='pending'}" @click="compatibilityFilter='pending'">待验证</button>
            <button class="fchip" :class="{active:compatibilityFilter==='partial'}" @click="compatibilityFilter='partial'">部分兼容</button>
            <button class="fchip" :class="{active:compatibilityFilter==='runtime'}" @click="compatibilityFilter='runtime'">需运行时</button>
          </div>
          <div class="toolbar-right">
            <label class="toggle-inline">
              <button type="button" class="switch" role="switch" :aria-checked="onlyUnhealthy" aria-label="仅看异常来源" :class="{on:onlyUnhealthy}" @click="onlyUnhealthy=!onlyUnhealthy"><i/></button>
              <span>仅看异常</span>
            </label>
          </div>
        </div>

        <template v-if="workspaceTab==='vod'">
          <h2 id="vod-sources-heading" ref="vodSourcesHeading" tabindex="-1" class="sr-only">点播来源列表</h2>
          <div v-if="loading&&sources.length===0" class="loading-panel">正在读取来源…</div>
          <div v-else-if="sources.length===0" class="compact-empty">尚未添加点播来源。可在上方输入 TVBox 配置地址导入。</div>
          <div v-else class="table-scroll">
            <table class="clean-table">
              <thead>
                <tr>
                  <th style="width:27%">来源名称</th>
                  <th style="width:15%">策略 / 信任</th>
                  <th style="width:29%">兼容性与评分</th>
                  <th v-if="!audit" style="width:12%">最后检查</th>
                  <th style="width:7%">启用</th>
                  <th style="width:16%;text-align:right">操作</th>
                </tr>
              </thead>
              <template v-for="group in sourceGroups" :key="group.key">
                <tbody>
                  <tr class="group-row">
                    <td :colspan="audit?5:6">
                      <div class="group-bar">
                        <div class="group-bar-left">
                          <strong>{{group.label}}</strong>
                          <small>{{group.description}} · {{group.items.length}} 个</small>
                          <SourcePager :label="group.label" :total="visibleItems(group.items).length" :page="pageFor('vod:'+group.key,visibleItems(group.items).length)" @change="setSourcePage('vod:'+group.key,$event)"/>
                        </div>
                        <div class="group-bar-actions">
                          <button :disabled="bulkBusy" @click="setPointSources(group.items,true)">启动本组</button>
                          <button :disabled="bulkBusy" @click="setPointSources(group.items,false)">停用本组</button>
                        </div>
                      </div>
                    </td>
                  </tr>
                  <tr v-for="source in renderedItems(group.items,'vod:'+group.key)" :key="source.id" class="data-row" :class="{selected:audit?.sourceId===source.id}" @dragover.prevent @drop.prevent.stop="moveSource(source.id)">
                    <td>
                      <div class="src-cell">
                        <span class="drag-dots" draggable="true" title="拖拽同组排序" @dragstart="startSourceDrag(source,$event)" @dragend="draggedSourceId=''">⋮⋮</span>
                        <div class="src-meta">
                          <div class="src-title-line">
                            <strong :title="source.name">{{source.name}}</strong>
                            <span class="kind-tag">{{source.kind}}</span>
                          </div>
                          <span class="src-sub">{{source.searchable===false?'不参与搜索':'可搜索'}} · {{source.sourceLabel||source.id}}</span>
                        </div>
                      </div>
                    </td>
                    <td>
                      <div class="src-meta">
                        <span v-if="executableStateMap.get(source.id)?.required" class="trust-badge" :class="executableStateMap.get(source.id)?.approved?'safe':'warn'">
                          {{executableStateMap.get(source.id)?.approved?'已授权':'待审核'}}
                        </span>
                        <span v-else class="trust-badge safe">内置接口</span>
                        <span class="src-sub">{{source.configShell??'plain'}} · {{source.playUrl?'Parser':'Resolver'}}</span>
                      </div>
                    </td>
                    <td>
                      <div class="compat-cell">
                        <div class="compat-top">
                          <span class="compat-badge" :class="compatibilityClass(source.id)">{{compatibilityLabel(source.id)}}</span>
                          <span v-if="healthMap.get(source.id)" class="score-track"><i :class="{warn:(healthMap.get(source.id)?.score??0)<80&&(healthMap.get(source.id)?.score??0)>=50,danger:(healthMap.get(source.id)?.score??0)<50}" :style="{width:(healthMap.get(source.id)?.score??0)+'%'}"/></span>
                          <span v-if="healthMap.get(source.id)" class="src-sub tnum">{{healthMap.get(source.id)?.score??0}}分</span>
                        </div>
                        <span v-if="healthMap.get(source.id)?.failureReason" class="compat-note err" :title="compatibilityTip(healthMap.get(source.id)?.failureReason)">{{compatibilityTip(healthMap.get(source.id)?.failureReason)}}</span>
                        <span v-else-if="healthMap.get(source.id)?.message" class="compat-note" :title="healthMap.get(source.id)?.message">{{healthMap.get(source.id)?.message}}</span>
                      </div>
                    </td>
                    <td v-if="!audit" class="src-sub tnum">
                      {{healthMap.get(source.id)?.checkedAt?new Date(healthMap.get(source.id)!.checkedAt).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'}):'—'}}
                    </td>
                    <td>
                      <button type="button" class="switch" role="switch" :aria-checked="source.enabled" :aria-label="'启用状态：'+source.name" :class="{on:source.enabled}" @click="toggle(source)"><i/></button>
                    </td>
                    <td>
                      <div class="row-ops">
                        <button class="op-btn primary-tint" :disabled="!source.enabled||auditing.has(source.id)" @click="runAudit(source)">{{auditing.has(source.id)?'…':'审计'}}</button>
                        <button class="op-btn" @click="openEdit(source)">编辑</button>
                        <details class="row-more">
                          <summary class="op-btn icon-only" aria-label="更多操作">⋯</summary>
                          <div class="row-more-pop">
                            <button :disabled="sourceOrderBusy||group.items[0]?.id===source.id" @click="stepSource(source,-1)">上移一位</button>
                            <button :disabled="sourceOrderBusy||group.items[group.items.length-1]?.id===source.id" @click="stepSource(source,1)">下移一位</button>
                            <button @click="copySource(source)">复制地址</button>
                            <button @click="exportAudit(source.id)">导出审计</button>
                            <button v-if="executableStateMap.get(source.id)?.required" :disabled="executableBusy.has(source.id)" @click="executableAction(source,'review')">导出代码审核</button>
                            <button v-if="executableStateMap.get(source.id)?.reviewReady" :disabled="executableBusy.has(source.id)" @click="executableAction(source,'approve')">批准已审核版本</button>
                            <button v-if="executableStateMap.get(source.id)?.approved" :disabled="executableBusy.has(source.id)" @click="executableAction(source,'revoke')">撤销执行授权</button>
                            <button class="danger-link" @click="requestRemove(source)">删除来源</button>
                          </div>
                        </details>
                      </div>
                    </td>
                  </tr>
                </tbody>
              </template>
            </table>
          </div>
        </template>

        <template v-else-if="workspaceTab==='live'">
          <h2 id="live-sources-heading" ref="liveSourcesHeading" tabindex="-1" class="sr-only">直播播放列表</h2>
          <div v-if="!loading&&liveSources.length===0" class="compact-empty">当前没有直播播放列表，可在上方切换「本地直播 / 网络直播」导入。</div>
          <div v-else class="table-scroll">
            <table class="clean-table">
              <thead>
                <tr>
                  <th style="width:24%">直播来源</th>
                  <th style="width:26%">地址 / 文件</th>
                  <th style="width:22%">兼容性</th>
                  <th style="width:10%">EPG</th>
                  <th style="width:7%">启用</th>
                  <th style="width:11%;text-align:right">操作</th>
                </tr>
              </thead>
              <template v-for="group in liveGroups" :key="group.key">
                <tbody>
                  <tr class="group-row">
                    <td colspan="6">
                      <div class="group-bar">
                        <div class="group-bar-left">
                          <strong>{{group.label}}</strong>
                          <small>{{group.items.length}} 个来源</small>
                          <SourcePager :label="group.label" :total="visibleItems(group.items).length" :page="pageFor('live:'+group.key,visibleItems(group.items).length)" @change="setSourcePage('live:'+group.key,$event)"/>
                        </div>
                      </div>
                    </td>
                  </tr>
                  <tr v-for="source in renderedItems(group.items,'live:'+group.key)" :key="source.id" class="data-row">
                    <td>
                      <div class="src-meta">
                        <strong>{{source.name}}</strong>
                        <span class="kind-tag">{{originLabel(source)}}</span>
                      </div>
                    </td>
                    <td><span class="src-sub" :title="source.sourceLabel||source.endpoint">{{source.sourceLabel||source.endpoint}}</span></td>
                    <td>
                      <div class="compat-cell">
                        <span class="compat-badge" :class="compatibilityClass(source.id)">{{compatibilityLabel(source.id)}}</span>
                        <span v-if="healthMap.get(source.id)?.failureReason" class="compat-note err">{{compatibilityTip(healthMap.get(source.id)?.failureReason)}}</span>
                      </div>
                    </td>
                    <td class="src-sub">{{source.epg?'已配置':'—'}}</td>
                    <td><button type="button" class="switch" role="switch" :aria-checked="source.enabled" :aria-label="'启用状态：'+source.name" :class="{on:source.enabled}" @click="toggleLive(source)"><i/></button></td>
                    <td>
                      <div class="row-ops">
                        <button class="op-btn" @click="openEditLive(source)">编辑</button>
                        <details class="row-more">
                          <summary class="op-btn icon-only" aria-label="更多操作">⋯</summary>
                          <div class="row-more-pop">
                            <button v-if="!source.endpoint.startsWith('fnd-local://')||source.sourceLabel" @click="copySource(source)">复制地址</button>
                            <button class="danger-link" @click="requestRemoveLive(source)">删除整个来源</button>
                          </div>
                        </details>
                      </div>
                    </td>
                  </tr>
                </tbody>
              </template>
            </table>
          </div>
        </template>

        <template v-else>
          <div class="compat-pager-bar">
            <SourcePager label="兼容性明细" :total="filteredCompatibilityRows.length" :page="pageFor('compatibility',filteredCompatibilityRows.length)" @change="setSourcePage('compatibility',$event)"/>
          </div>
          <div class="table-scroll">
            <table class="clean-table">
              <thead>
                <tr>
                  <th style="width:22%">来源</th>
                  <th style="width:8%">类型</th>
                  <th style="width:16%">所属批次</th>
                  <th style="width:12%">结果</th>
                  <th style="width:12%">阶段 / 耗时</th>
                  <th style="width:30%">原因与处理建议</th>
                </tr>
              </thead>
              <tbody>
                <tr v-if="filteredCompatibilityRows.length===0"><td colspan="6" class="compact-empty">当前筛选下没有来源。</td></tr>
                <tr v-for="row in renderedCompatibilityRows" :key="row.type+row.source.id" class="data-row">
                  <td><div class="src-meta"><strong>{{row.source.name}}</strong><span class="src-sub">{{row.source.id}}</span></div></td>
                  <td class="src-sub">{{row.type}}</td>
                  <td><span class="src-sub" :title="row.group">{{row.group}}</span></td>
                  <td><span class="compat-badge" :class="compatibilityClass(row.source.id)">{{compatibilityLabel(row.source.id)}}</span></td>
                  <td class="src-sub tnum">{{row.health?.compatibilityStage??'—'}}<br/>{{row.health?`${row.health.latencyMs}ms`:''}}</td>
                  <td><span class="compat-note" :title="compatibilityTip(row.health?.failureReason??row.health?.message)">{{compatibilityTip(row.health?.failureReason??row.health?.message)||'尚未执行兼容性检查'}}</span></td>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
      </section>

      <aside v-if="audit" class="card audit-drawer">
        <div class="audit-drawer-head">
          <div>
            <small>来源接口审计</small>
            <h3>{{sources.find(s=>s.id===audit?.sourceId)?.name??audit.sourceId}}</h3>
          </div>
          <button class="op-btn icon-only" title="关闭审计抽屉" @click="audit=null">
            <AppIcon name="action-close" :size="14"/>
          </button>
        </div>
        <div class="audit-drawer-body">
          <div class="audit-meta-row">
            <span class="compat-badge" :class="audit.ok?'safe':'pending'">{{audit.ok?'审计通过':'需进一步检查'}}</span>
            <small class="tnum">{{new Date(audit.checkedAt).toLocaleTimeString()}}</small>
          </div>
          <div v-if="audit.notice" class="audit-tip-box">{{audit.notice}}</div>
          <div class="audit-stage-list">
            <div v-for="stage in audit.stages" :key="stage.stage" class="audit-stage">
              <strong>{{stage.stage}}</strong>
              <span class="compat-badge" :class="stage.ok?'safe':'danger'">
                {{stage.message?.startsWith('SKIPPED:')?'不适用':stage.message?.startsWith('NOT_RUN:')?'未执行':stage.ok?'通过':'失败'}}
                · {{stage.durationMs}}ms
              </span>
              <small v-if="stage.message">{{stage.message}}</small>
            </div>
          </div>
        </div>
        <div class="audit-drawer-foot">
          <button class="secondary-button" @click="exportAudit(audit.sourceId)">导出报告</button>
          <button class="primary-button" @click="audit=null">完成</button>
        </div>
      </aside>
    </div>

    <dialog :ref="element=>syncDialog(element,manualOpen)" @cancel.prevent="manualOpen=false" class="source-dialog">
      <article v-if="manualOpen">
        <h3>手工添加点播来源</h3>
        <label>名称<input v-model="draft.name" placeholder="来源名称"/></label>
        <label>类型
          <select v-model="draft.kind">
            <option value="T1_JSON">CMS JSON</option>
            <option value="T0_XML">CMS XML</option>
            <option value="T4_EXT">Type4</option>
            <option value="T3_JS">JS Spider / Drpy</option>
            <option value="T3_XYQ">XYQ</option>
            <option value="T3_XBPQ">XBPQ</option>
            <option value="DRIVE_ALIST">Alist</option>
            <option value="T3_JAR">Java JAR</option>
            <option value="T3_PY">Python Spider</option>
            <option value="PLUGIN">本地插件</option>
          </select>
        </label>
        <label>API / Endpoint<input v-model="draft.endpoint" placeholder="https://... 或 csp_ClassName"/></label>
        <label>Ext / 规则（可选）<input v-model="draft.ext" placeholder="规则路径或参数"/></label>
        <label v-if="draft.kind==='T3_JAR'">JAR 地址（可选）<input v-model="draft.jar" placeholder="JAR URL 或本地路径"/></label>
        <div class="row-actions">
          <button class="primary-button" :disabled="!draft.name.trim()||!draft.endpoint.trim()" @click="addSource">添加</button>
          <button class="secondary-button" @click="manualOpen=false">取消</button>
        </div>
      </article>
    </dialog>

    <dialog :ref="element=>syncDialog(element,editOpen)" @cancel.prevent="editOpen=false" class="source-dialog">
      <article v-if="editOpen">
        <h3>编辑点播来源</h3>
        <label>名称<input v-model="editDraft.name" maxlength="80"/></label>
        <label>接口地址<input v-model="editDraft.endpoint"/></label>
        <label>Ext / 规则<input v-model="editDraft.ext"/></label>
        <label>JAR<input v-model="editDraft.jar"/></label>
        <div class="row-actions">
          <button class="primary-button" :disabled="!editDraft.name.trim()||!editDraft.endpoint.trim()" @click="saveEdit">保存</button>
          <button class="secondary-button" @click="editOpen=false">取消</button>
        </div>
      </article>
    </dialog>

    <dialog :ref="element=>syncDialog(element,editLiveOpen)" @cancel.prevent="editLiveOpen=false" class="source-dialog">
      <article v-if="editLiveOpen">
        <h3>编辑直播来源</h3>
        <label>名称<input v-model="editLiveDraft.name"/></label>
        <label>EPG 地址<input v-model="editLiveDraft.epg" placeholder="XMLTV EPG URL（可留空）"/></label>
        <label>User-Agent<input v-model="editLiveDraft.userAgent" placeholder="可留空"/></label>
        <div class="row-actions">
          <button class="primary-button" :disabled="!editLiveDraft.name.trim()" @click="saveEditLive">保存</button>
          <button class="secondary-button" @click="editLiveOpen=false">取消</button>
        </div>
      </article>
    </dialog>

    <dialog :ref="element=>syncDialog(element,Boolean(deleteDraft))" @cancel.prevent="deleteDraft=null" class="source-dialog danger-dialog">
      <article v-if="deleteDraft">
        <h3>删除{{deleteDraft.kind==='group'?'导入源':deleteDraft.kind==='vod'?'点播来源':'直播来源'}}「{{deleteDraft.name}}」</h3>
        <p class="danger-note">此操作不可恢复，将清理全部关联数据：</p>
        <ul class="cascade-list"><li v-for="item in deleteDraft.counts" :key="item.label"><span>{{item.label}}</span><b>{{item.count??'未能读取'}}</b></li></ul>
        <label>输入来源名称以确认：<input v-model="deleteDraft.confirmText" :placeholder="deleteDraft.name"/></label>
        <div class="row-actions">
          <button class="secondary-button" @click="deleteDraft=null">取消</button>
          <button class="danger-button" :disabled="!deleteReady()" @click="confirmDelete">确认删除</button>
        </div>
      </article>
    </dialog>
  </section>
</template>

<style scoped>
.sources-page{display:flex;flex-direction:column;gap:10px}
.src-head{display:flex;align-items:center;justify-content:space-between;gap:14px}
.src-head h1{margin:0;font-size:23px;line-height:1.2}
.src-head p{margin:3px 0 0;font-size:12px;color:var(--muted)}
.src-head-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.icon-btn{width:34px;padding:0;display:inline-grid;place-items:center}
.bulk-dropdown{position:relative}
.bulk-menu{position:absolute;right:0;top:calc(100% + 6px);z-index:40;min-width:176px;padding:6px;border-radius:10px;border:1px solid var(--line);background:var(--surface);box-shadow:var(--shadow-md);display:grid;gap:3px}
.bulk-menu button{height:30px;padding:0 10px;border:0;border-radius:7px;background:transparent;text-align:left;font-size:12px;color:var(--text)}
.bulk-menu button:hover:not(:disabled){background:var(--surface-2)}
.bulk-menu hr{border:0;border-top:1px solid var(--line-soft);margin:3px 0}

.card{background:var(--surface);border:1px solid var(--line);border-radius:var(--radius-l);box-shadow:var(--shadow)}
.kpi-strip{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:10px}
.kpi-card{padding:10px 13px;display:flex;flex-direction:column;gap:3px}
.kpi-top{display:flex;align-items:center;justify-content:space-between;font-size:11.5px;color:var(--muted)}
.kpi-main{display:flex;align-items:baseline;gap:8px}
.kpi-main strong{font-family:var(--heading-font);font-size:21px;font-weight:700;line-height:1.1;font-variant-numeric:tabular-nums}
.kpi-main span{font-size:11.5px;color:var(--muted)}
.kpi-bar{height:3px;border-radius:99px;background:var(--line-soft);margin-top:2px;overflow:hidden}
.kpi-bar i{display:block;height:100%;border-radius:99px;background:var(--accent)}
.kpi-bar i.good{background:var(--good)}
.kpi-bar i.warn{background:var(--warn)}
.kpi-card.alert-card{cursor:pointer;border-color:color-mix(in srgb,var(--warn) 38%,var(--line))}
.kpi-card.alert-card.active{background:color-mix(in srgb,var(--warn) 10%,var(--surface))}

.quick-import{padding:9px 13px;display:flex;align-items:center;gap:9px;flex-wrap:wrap;background:color-mix(in srgb,var(--surface) 92%,var(--accent-soft))}
.segmented{display:inline-flex;padding:2px;border-radius:var(--radius-s);background:var(--surface-2);border:1px solid var(--line-soft);gap:2px}
.segmented button{height:27px;padding:0 11px;border:0;border-radius:6px;background:transparent;color:var(--muted);font-size:12px;font-weight:500;white-space:nowrap}
.segmented button.active{background:var(--surface);color:var(--accent-strong);font-weight:650;box-shadow:0 1px 2px rgba(0,0,0,.08)}
.qi-input-area{flex:1;min-width:240px}
.qi-input-area input,.qi-input-area textarea{width:100%;box-sizing:border-box}
.qi-flex{flex:1;min-width:200px}
.qi-short{width:148px}
.qi-note{flex:1;font-size:12px;color:var(--muted)}
.qi-divider{width:1px;height:20px;background:var(--line-soft)}
.src-feedback p{margin:0}

.batches-row{display:flex;flex-direction:column;gap:6px}
.section-mini-head{display:flex;align-items:center;justify-content:space-between;padding:0 2px}
.section-mini-head span{font-size:12px;font-weight:650;color:var(--muted)}
.section-mini-head small{font-size:11px;color:var(--muted)}
.batch-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:10px}
.batch-card{padding:8px 11px;display:flex;align-items:center;justify-content:space-between;gap:8px;border-radius:var(--radius-m);background:var(--surface);border:1px solid var(--line-soft)}
.batch-info{min-width:0;display:flex;flex-direction:column;gap:2px}
.batch-info strong{font-size:12.5px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.batch-info small{font-size:11px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.batch-right{display:flex;align-items:center;gap:5px;flex:none}
.batch-pills{display:flex;gap:4px}
.mini-pill{padding:1px 6px;border-radius:999px;font-size:10.5px;font-weight:600;white-space:nowrap}
.mini-pill.good{background:color-mix(in srgb,var(--good) 12%,var(--surface));color:var(--good)}
.mini-pill.danger{background:color-mix(in srgb,var(--danger) 12%,var(--surface));color:var(--danger)}
.mini-pill.warn{background:color-mix(in srgb,var(--warn) 14%,var(--surface));color:var(--warn)}

.sources-main-wrap{display:flex;gap:12px;align-items:flex-start}
.sources-workspace-card{flex:1;min-width:0;overflow:visible}
.workspace-tabs-bar{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:8px 13px;border-bottom:1px solid var(--line-soft)}
.view-tabs{display:flex;align-items:center;gap:4px}
.view-tab{height:29px;padding:0 11px;border:0;border-radius:7px;background:transparent;color:var(--muted);font-size:12.5px;font-weight:500;display:inline-flex;align-items:center;gap:6px}
.view-tab .cnt{font-size:11px;padding:1px 6px;border-radius:999px;background:var(--surface-2);color:var(--muted)}
.view-tab.active{background:var(--accent-soft);color:var(--accent-strong);font-weight:650}
.view-tab.active .cnt{background:color-mix(in srgb,var(--accent) 18%,transparent);color:var(--accent-strong)}
.ws-right-actions{display:flex;gap:6px}

.table-toolbar{display:flex;align-items:center;gap:9px;flex-wrap:wrap;padding:8px 13px;border-bottom:1px solid var(--line-soft);background:color-mix(in srgb,var(--surface-2) 45%,var(--surface))}
.input-wrap{height:30px;width:220px;display:flex;align-items:center;gap:7px;padding:0 10px;border-radius:var(--radius-s);border:1px solid var(--line);background:var(--surface)}
.input-wrap input{border:0;background:transparent;outline:none;width:100%;min-width:0;font-size:12px;padding:0;min-height:0}
.filter-chips{display:flex;align-items:center;gap:5px;flex-wrap:wrap}
.fchip{height:26px;padding:0 9px;border-radius:999px;border:1px solid var(--line-soft);background:var(--surface);color:var(--muted);font-size:11.5px;font-weight:500}
.fchip.active{background:var(--accent-soft);border-color:color-mix(in srgb,var(--accent) 45%,transparent);color:var(--accent-strong);font-weight:600}
.toolbar-right{margin-left:auto;display:flex;align-items:center;gap:10px}
.toggle-inline{display:inline-flex;align-items:center;gap:7px;font-size:12px;color:var(--muted);cursor:pointer}
.compat-pager-bar{padding:6px 13px;border-bottom:1px solid var(--line-soft)}

.table-scroll{overflow-x:auto}
table.clean-table{width:100%;border-collapse:collapse;font-size:12px;table-layout:fixed}
table.clean-table thead th{text-align:left;font-size:11.5px;font-weight:600;color:var(--muted);padding:8px 10px;border-bottom:1px solid var(--line);background:var(--surface);white-space:nowrap}
table.clean-table tbody tr.group-row td{padding:6px 10px;background:color-mix(in srgb,var(--surface-2) 70%,var(--surface));border-bottom:1px solid var(--line-soft)}
.group-bar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap}
.group-bar-left{display:flex;align-items:center;gap:8px;min-width:0;flex-wrap:wrap}
.group-bar-left strong{font-size:12px}
.group-bar-left small{font-size:11px;color:var(--muted)}
.group-bar-actions{display:flex;gap:6px}
.group-bar-actions button{height:23px;padding:0 8px;border-radius:6px;border:1px solid var(--line);background:var(--surface);font-size:11px;color:var(--muted)}

table.clean-table tbody tr.data-row td{padding:8px 10px;border-bottom:1px solid var(--line-soft);vertical-align:middle}
table.clean-table tbody tr.data-row.selected{background:color-mix(in srgb,var(--accent-soft) 52%,var(--surface))}
.src-cell{display:flex;align-items:center;gap:7px;min-width:0}
.drag-dots{color:color-mix(in srgb,var(--muted) 48%,transparent);cursor:grab;user-select:none;flex:none}
.src-meta{min-width:0;display:flex;flex-direction:column;align-items:flex-start;gap:2px}
.src-title-line{display:flex;align-items:center;gap:6px;max-width:100%}
.src-title-line strong{font-size:12.5px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.kind-tag{font-size:10px;padding:1px 5px;border-radius:4px;font-weight:600;background:var(--surface-2);color:var(--muted);border:1px solid var(--line-soft);flex:none}
.src-sub{font-size:11px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%}
.tnum{font-variant-numeric:tabular-nums}
.compat-cell{display:flex;flex-direction:column;align-items:flex-start;gap:3px;min-width:0}
.compat-top{display:flex;align-items:center;gap:6px}
.score-track{width:56px;height:4px;border-radius:99px;background:var(--line-soft);overflow:hidden;display:inline-block;flex:none}
.score-track i{display:block;height:100%;border-radius:99px;background:var(--good)}
.score-track i.warn{background:var(--warn)}
.score-track i.danger{background:var(--danger)}
.compat-note{font-size:11px;color:var(--muted);max-width:100%;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;display:block}
.compat-note.err{color:var(--danger)}
.compat-badge{display:inline-flex;align-items:center;padding:2px 7px;border:1px solid var(--line-soft);border-radius:6px;background:var(--surface-2);color:var(--muted);font-size:10.5px;font-weight:650;white-space:nowrap}
.compat-badge.safe{border-color:color-mix(in srgb,var(--good) 36%,var(--line-soft));background:color-mix(in srgb,var(--good) 12%,var(--surface));color:var(--good)}
.compat-badge.danger{border-color:color-mix(in srgb,var(--danger) 36%,var(--line-soft));background:color-mix(in srgb,var(--danger) 12%,var(--surface));color:var(--danger)}
.compat-badge.pending{background:var(--accent-soft);color:var(--accent-strong);border-color:color-mix(in srgb,var(--accent) 28%,transparent)}

.row-ops{display:flex;align-items:center;gap:5px;justify-content:flex-end}
.op-btn{height:26px;padding:0 9px;border-radius:6px;border:1px solid var(--line);background:var(--surface);color:var(--text);font-size:11.5px;font-weight:500;white-space:nowrap;display:inline-flex;align-items:center;justify-content:center}
.op-btn.primary-tint{border-color:color-mix(in srgb,var(--accent) 44%,transparent);background:var(--accent-soft);color:var(--accent-strong);font-weight:650}
.op-btn.icon-only{width:26px;padding:0;color:var(--muted)}
.op-btn.danger-icon:hover:not(:disabled){color:var(--danger);border-color:color-mix(in srgb,var(--danger) 40%,var(--line))}
.row-more{position:relative}
.row-more summary{list-style:none;cursor:pointer}
.row-more summary::-webkit-details-marker{display:none}
.row-more-pop{position:absolute;right:0;top:calc(100% + 4px);z-index:30;min-width:136px;padding:5px;border-radius:9px;border:1px solid var(--line);background:var(--surface);box-shadow:var(--shadow-md);display:grid;gap:2px}
.row-more-pop button{height:28px;padding:0 9px;border:0;border-radius:6px;background:transparent;text-align:left;font-size:11.5px;color:var(--text)}
.row-more-pop button:hover:not(:disabled){background:var(--surface-2)}

.audit-drawer{width:304px;flex:none;display:flex;flex-direction:column;position:sticky;top:12px}
.audit-drawer-head{padding:11px 13px;border-bottom:1px solid var(--line-soft);display:flex;align-items:flex-start;justify-content:space-between;gap:8px}
.audit-drawer-head small{font-size:11px;color:var(--muted);display:block}
.audit-drawer-head h3{margin:2px 0 0;font-size:14.5px}
.audit-drawer-body{padding:10px 13px;display:flex;flex-direction:column;gap:8px}
.audit-meta-row{display:flex;align-items:center;justify-content:space-between;font-size:11px;color:var(--muted)}
.audit-tip-box{padding:7px 9px;border-radius:8px;font-size:11px;line-height:1.45;background:var(--accent-soft);color:var(--accent-strong);border:1px solid color-mix(in srgb,var(--accent) 22%,transparent)}
.audit-stage-list{display:flex;flex-direction:column;gap:6px}
.audit-stage{padding:7px 9px;border-radius:8px;border:1px solid var(--line-soft);background:var(--surface-2);display:grid;grid-template-columns:1fr auto;gap:3px 8px;align-items:center}
.audit-stage strong{font-size:11.5px}
.audit-stage small{font-size:10.5px;color:var(--muted);grid-column:1/-1;word-break:break-word}
.audit-drawer-foot{padding:9px 13px;border-top:1px solid var(--line-soft);display:flex;gap:8px}
.audit-drawer-foot button{flex:1}

.source-dialog{position:fixed;inset:0;margin:auto;max-height:calc(100dvh - 48px);overflow:auto;width:min(460px,calc(100vw - 48px));border:1px solid var(--line);border-radius:12px;background:var(--surface);color:var(--text)}
.source-dialog::backdrop{background:rgb(0 0 0 / 35%)}
.source-dialog article{display:grid;gap:10px;padding:18px}
.source-dialog label{display:grid;gap:4px;font-size:12px;color:var(--muted)}
.danger-dialog{border-color:var(--danger)}
.danger-note{margin:0;color:var(--danger);font-size:12px}
.cascade-list{margin:0;padding:0;list-style:none;max-height:180px;overflow:auto}
.cascade-list li{display:flex;justify-content:space-between;gap:10px;padding:6px 0;border-top:1px solid var(--line-soft);font-size:12px}
.danger-button{background:var(--danger);border-color:var(--danger);color:#fff}
@media(max-width:1100px){.kpi-strip{grid-template-columns:repeat(2,1fr)}.batch-grid{grid-template-columns:1fr}.sources-main-wrap{flex-direction:column}.audit-drawer{width:100%;position:static}}
</style>
