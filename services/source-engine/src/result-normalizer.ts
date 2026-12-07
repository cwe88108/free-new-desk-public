import type { CategoryResult,DanmakuSource,DetailResult,DRMInfo,Episode,HomeResult,PlayResult,SearchResult,SourceCategory,SourceFilter,SubtitleTrack,VideoCard } from '@free-new-desk/contracts';
import { jsonDetail,parseCmsCategories,parseCmsFilters,type CmsJsonPayload } from '@free-new-desk/source-adapters';

type JsonRecord=Record<string,unknown>;
function parsed(value:unknown):unknown{if(typeof value!=='string')return value;const text=value.trim();if(!text)return{};try{return JSON.parse(text) as unknown;}catch{return text;}}
function record(value:unknown):JsonRecord{return value&&typeof value==='object'&&!Array.isArray(value)?value as JsonRecord:{};}
function stringValue(value:unknown):string{return typeof value==='string'||typeof value==='number'?String(value).trim():'';}
function numberValue(value:unknown,fallback:number):number{const parsed=Number(value);return Number.isFinite(parsed)?parsed:fallback;}
function boolValue(value:unknown):boolean{return value===true||value===1||value==='1'||value==='true'||value==='yes';}
function rows(value:unknown):JsonRecord[]{return Array.isArray(value)?value.filter((item):item is JsonRecord=>Boolean(item)&&typeof item==='object'&&!Array.isArray(item)):[];}
function cards(value:unknown):VideoCard[]{return rows(value).map(item=>{const id=stringValue(item.id??item.vod_id??item.path),name=stringValue(item.name??item.vod_name??item.title),poster=stringValue(item.poster??item.vod_pic??item.pic??item.thumb),remark=stringValue(item.remark??item.vod_remarks??item.remarks??item.note??item.type),action=stringValue(item.action);return{id,name,...(poster?{poster}:{}),...(remark?{remark}:{}),...(action?{action}:{})};}).filter(item=>item.id&&item.name);}
function categoryRows(value:unknown):SourceCategory[]{return rows(value).map(item=>({id:stringValue(item.id??item.type_id??item.tid),name:stringValue(item.name??item.type_name??item.title)})).filter(item=>item.id&&item.name);}
function itemList(raw:JsonRecord):unknown{return raw.items??raw.list??record(raw.data).list??record(raw.data).content;}
function categoryList(raw:JsonRecord):SourceCategory[]{const direct=categoryRows(raw.categories);if(direct.length)return direct;return parseCmsCategories(raw as CmsJsonPayload);}
function filterMap(raw:JsonRecord):Record<string,SourceFilter[]>{return parseCmsFilters(raw as CmsJsonPayload);}
function headers(value:unknown):Record<string,string>|undefined{const rawValue=typeof value==='string'&&value.trim().startsWith('{')?parsed(value):value;const input=record(rawValue);const pairs=Object.entries(input).filter(([,v])=>typeof v==='string'||typeof v==='number').map(([key,v])=>[key,String(v)] as [string,string]);const output=Object.fromEntries(pairs);return Object.keys(output).length?output:undefined;}
function episodes(value:unknown):Episode[]{return rows(value).map(item=>({flag:stringValue(item.flag),id:stringValue(item.id),name:stringValue(item.name)})).filter(item=>item.id&&item.name);}
function subtitleRows(value:unknown):SubtitleTrack[]{return rows(value).map(item=>{const url=stringValue(item.url),name=stringValue(item.name),language=stringValue(item.language??item.lang);return{url,...(name?{name}:{}),...(language?{language}:{})};}).filter(item=>item.url);}
function danmakuRows(value:unknown):DanmakuSource[]{return rows(value).map(item=>{const url=stringValue(item.url),name=stringValue(item.name);return{url,...(name?{name}:{})};}).filter(item=>item.url);}
function drmInfo(value:unknown):DRMInfo|undefined{const raw=record(value);const type=stringValue(raw.type);if(!type)return undefined;const licenseUrl=stringValue(raw.licenseUrl??raw.license),forwarded=headers(raw.headers??raw.header);return{type,...(licenseUrl?{licenseUrl}:{}),...(forwarded?{headers:forwarded}:{})};}

export function normalizeSpiderHome(value:unknown):HomeResult{const input=parsed(value);if(Array.isArray(input))return{items:cards(input)};const raw=record(input);const categories=categoryList(raw),filters=filterMap(raw),items=cards(itemList(raw));return{items,...(categories.length?{categories}:{}),...(Object.keys(filters).length?{filters}:{})};}
export function normalizeSpiderCategory(value:unknown,requestedPage=1):CategoryResult{const input=parsed(value);if(Array.isArray(input)){const list=cards(input);return{page:requestedPage,hasMore:list.length>0,items:list};}const raw=record(input),data=record(raw.data);const items=cards(itemList(raw));const page=Math.max(1,numberValue(raw.page??data.page,requestedPage));const rawPageCount=numberValue(raw.pagecount??raw.pageCount??raw.totalPages??data.pagecount??data.pageCount??data.totalPages,0);const sanePageCount=rawPageCount>0&&rawPageCount<1_000_000?Math.max(page,rawPageCount):undefined;const rawTotal=numberValue(raw.total??raw.totalItems??raw.recordcount??data.total??data.totalItems??data.recordcount,0);const saneTotal=rawTotal>0&&rawTotal<1_000_000?rawTotal:undefined;const explicit=typeof raw.hasMore==='boolean'?raw.hasMore:typeof data.hasMore==='boolean'?data.hasMore:undefined;const inferredHasMore=sanePageCount!==undefined?page<sanePageCount:items.length>0;return{page,hasMore:explicit??inferredHasMore,...(sanePageCount!==undefined?{totalPages:sanePageCount}:{}),...(saneTotal!==undefined?{totalItems:saneTotal}:{}),items};}
export function normalizeSpiderSearch(value:unknown,requestedPage=1):SearchResult{const input=parsed(value);if(Array.isArray(input))return{page:requestedPage,items:cards(input)};const raw=record(input);return{page:numberValue(raw.page,requestedPage),items:cards(itemList(raw))};}
export function extractSpiderPlayUrls(rawUrl:unknown):string[]{
  if(typeof rawUrl==='string'||typeof rawUrl==='number'){const v=String(rawUrl).trim();return v?[v]:[];}
  if(!Array.isArray(rawUrl))return[];
  const out:string[]=[];
  const looksLikeUrl=(s:string)=>/^(?:https?:\/\/|proxy:\/\/|rtmp:\/\/|rtsp:\/\/|\/)/i.test(s);
  if(rawUrl.length>=2&&rawUrl.every(x=>typeof x==='string'||typeof x==='number')){
    // TVBox multi-quality flat pair format: ["1440p", "http://...", "1080p", "http://..."]
    for(let i=0;i<rawUrl.length;i+=1){
      const cur=String(rawUrl[i]??'').trim();
      const next=i+1<rawUrl.length?String(rawUrl[i+1]??'').trim():'';
      if(next&&looksLikeUrl(next)&&!looksLikeUrl(cur)){out.push(next);i+=1;}
      else if(cur&&looksLikeUrl(cur)){out.push(cur);}
    }
    if(out.length)return out;
  }
  for(const entry of rawUrl){
    if(typeof entry==='string'){const v=entry.trim();if(v&&looksLikeUrl(v))out.push(v);}
    else if(entry&&typeof entry==='object'){const u=stringValue((entry as JsonRecord).url??(entry as JsonRecord).playUrl);if(u)out.push(u);}
  }
  return out;
}
export function normalizeSpiderDetail(value:unknown,fallbackId?:string):DetailResult{const input=parsed(value);const raw=record(input);if(stringValue(raw.id)&&stringValue(raw.name)&&Array.isArray(raw.episodes)){const poster=stringValue(raw.poster),remark=stringValue(raw.remark),description=stringValue(raw.description);return{id:stringValue(raw.id),name:stringValue(raw.name),episodes:episodes(raw.episodes),...(poster?{poster}:{}),...(remark?{remark}:{}),...(description?{description}:{})};}const item=rows(itemList(raw))[0]??(Object.keys(raw).some(key=>/^vod_|^(?:id|name|pic|content|play_)/i.test(key))?raw:undefined);if(!item){const pluginMsg=stringValue(raw.msg??raw.message??raw.error);throw new Error(pluginMsg||'Spider detail returned no video');}const result=jsonDetail(item);const id=result.id||stringValue(fallbackId);const name=result.name||result.remark||id;if(!id||!name)throw new Error('Spider detail is missing id or name');return{...result,id,name};}
export function normalizeSpiderPlay(value:unknown):PlayResult{const input=parsed(value);if(typeof input==='string'){if(!input)throw new Error('Spider play returned empty URL');return{url:input,parse:!/^https?:\/\//i.test(input)};}const raw=record(input);const candidates=extractSpiderPlayUrls(raw.url??raw.playUrl??raw.play_url);const url=candidates[0]??stringValue(raw.url??raw.playUrl??raw.play_url);if(!url){const pluginMsg=stringValue(raw.msg??raw.message??raw.error);throw new Error(pluginMsg||'Spider play returned no URL');}const forwarded=headers(raw.headers??raw.header);const userAgent=stringValue(raw.userAgent??raw.ua),referer=stringValue(raw.referer??raw.ref);const mergedHeaders:Record<string,string>={...(forwarded??{}),...(userAgent&&!forwarded?.['User-Agent']&&!forwarded?.['user-agent']?{'User-Agent':userAgent}:{}),...(referer&&!forwarded?.['Referer']&&!forwarded?.['referer']?{Referer:referer}:{})};const subtitles=subtitleRows(raw.subtitles??raw.subs),danmaku=danmakuRows(raw.danmaku),drm=drmInfo(raw.drm);const parse=boolValue(raw.parse)||boolValue(raw.jx);return{url,parse,...(Object.keys(mergedHeaders).length?{headers:mergedHeaders}:{}),...(userAgent?{userAgent}:{}),...(referer?{referer}:{}),...(subtitles.length?{subtitles}:{}),...(danmaku.length?{danmaku}:{}),...(drm?{drm}:{})};}
