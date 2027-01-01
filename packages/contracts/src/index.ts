import { z } from 'zod';

export const SourceKindSchema=z.enum(['T0_XML','T1_JSON','T4_EXT','T3_JS','T3_XYQ','T3_XBPQ','T4_CATVOD','DRIVE_ALIST','T3_JAR','T3_PY','PLUGIN']);
export type SourceKind=z.infer<typeof SourceKindSchema>;
export const SourceConfigSchema=z.object({id:z.string().min(1),name:z.string().min(1).max(80),kind:SourceKindSchema,endpoint:z.string().min(1),enabled:z.boolean(),trust:z.enum(['A','B']),ext:z.string().optional(),jar:z.string().optional(),headers:z.record(z.string(),z.string()).optional(),searchable:z.boolean().optional(),categories:z.array(z.string()).optional(),playUrl:z.string().optional(),playerType:z.number().int().optional(),configShell:z.string().optional(),configRevision:z.string().optional(),type4Dialect:z.string().optional(),importGroupId:z.string().optional(),sourceLabel:z.string().optional(),importedAt:z.string().optional(),sortOrder:z.number().int().optional()});
export type SourceConfig=z.infer<typeof SourceConfigSchema>;
export const SourceSummarySchema=SourceConfigSchema.pick({id:true,name:true,kind:true,enabled:true,trust:true,searchable:true});
export type SourceSummary=z.infer<typeof SourceSummarySchema>;

export const VideoCardSchema=z.object({id:z.string(),name:z.string(),poster:z.string().optional(),remark:z.string().optional(),rating:z.string().optional(),action:z.string().optional()});
export type VideoCard=z.infer<typeof VideoCardSchema>;
export interface CompanionDialogItem{nodeId:string;title:string;subtitle?:string;enabled?:boolean;}
export interface CompanionDialogInput{nodeId:string;hint?:string;text:string;multiline?:boolean;password?:boolean;}
export interface CompanionDialogToggle{nodeId:string;label:string;checked:boolean;enabled?:boolean;}
export interface CompanionDialogButton{nodeId:string;text:string;role:'positive'|'negative'|'neutral'|'normal';enabled?:boolean;}
export interface CompanionDialogImage{dataUrl:string;width?:number;height?:number;}
export interface CompanionDialogSnapshot{open:boolean;title:string;subtitle?:string;texts:string[];items:CompanionDialogItem[];inputs:CompanionDialogInput[];toggles:CompanionDialogToggle[];buttons:CompanionDialogButton[];images?:CompanionDialogImage[];}
export interface SourceActionResult{data:string;dialog?:CompanionDialogSnapshot;needsForeground?:boolean;}
export interface SourceCategory{id:string;name:string;parentId?:string;}
export interface SourceFilterOption{label:string;value:string;}
export interface SourceFilter{key:string;name:string;options:SourceFilterOption[];}
export interface HomeResult{items:VideoCard[];categories?:SourceCategory[];filters?:Record<string,SourceFilter[]>;}
export interface CategoryResult{page:number;hasMore:boolean;items:VideoCard[];totalPages?:number;totalItems?:number;}
export interface SearchResult{page:number;items:VideoCard[];}
export const EpisodeSchema=z.object({flag:z.string(),id:z.string().min(1),name:z.string()});
export type Episode=z.infer<typeof EpisodeSchema>;
export interface DetailResult{id:string;name:string;poster?:string|undefined;remark?:string|undefined;description?:string|undefined;rating?:string|undefined;year?:string|undefined;area?:string|undefined;type?:string|undefined;director?:string|undefined;actors?:string[]|undefined;episodes:Episode[];}

export interface SubtitleTrack{url:string;name?:string;language?:string;}
export interface DanmakuSource{url:string;name?:string;}
export interface DRMInfo{type:string;licenseUrl?:string;headers?:Record<string,string>;}
export interface PlayResult{url:string;parse:boolean;headers?:Record<string,string>;userAgent?:string;referer?:string;subtitles?:SubtitleTrack[];danmaku?:DanmakuSource[];drm?:DRMInfo;}

export interface PlaybackCandidateV2{id:string;label?:string;target:{kind:'media';url:string;mimeHint?:string}|{kind:'web-page';url:string}|{kind:'parser-input';value:string;parserIds:string[]}|{kind:'runtime-proxy';callbackHandle:string}|{kind:'external-bridge';resourceHandle:string};requestContextRef?:string;expiresAtMs?:number;seekability:'unknown'|'seekable'|'unseekable';headers?:Record<string,string>;}
export interface PlaybackDescriptorV2{schemaVersion:2;sourceId:string;configRevision:string;originProfileId:string;rawHints:{parse?:unknown;jx?:unknown;flag?:string;playUrl?:string};resolutionIntent:'direct'|'sniff'|'parser'|'runtime-proxy'|'unknown';candidates:PlaybackCandidateV2[];subtitles?:{url:string;contextRef?:string;name?:string}[];drmStatus?:'none'|'declared-unsupported';requestId?:string;runtimeLeaseId?:string;}

export interface SourceContext{sourceId:string;proxyBaseUrl?:string;proxyToken?:string;requestHeaders?:Record<string,string>;configRevision?:string;accountProfile?:string;requestContextRef?:string;engineStoreDir?:string;executableTrustStoreDir?:string;}
export interface ExecutableArtifact{location:string;sha256:string;size:number;role:'manifest'|'entry'|'dependency'|'rule';encoding:'utf8'|'base64';content:string;relativePath?:string;}
export interface ExecutableReview{sourceId:string;name:string;kind:SourceKind;revision:string;configDigest:string;digest:string;artifacts:ExecutableArtifact[];preparedAt:string;}
export interface ExecutableApproval{schema:1;sourceId:string;revision:string;configDigest:string;digest:string;approvedAt:string;}
export interface ExecutableTrustStatus{sourceId:string;required:boolean;approved:boolean;approvedAt?:string;digest?:string;reviewReady?:boolean;}
export interface SourceAdapter{init(ctx:SourceContext,signal?:AbortSignal):Promise<void>;getHome(signal?:AbortSignal):Promise<HomeResult>;getCategory(categoryId:string,page:number,filters?:Record<string,string>,signal?:AbortSignal):Promise<CategoryResult>;getDetail(ids:string[],signal?:AbortSignal):Promise<DetailResult>;search(keyword:string,page?:number,signal?:AbortSignal):Promise<SearchResult>;getPlay(flag:string,id:string,signal?:AbortSignal):Promise<PlayResult>;getPlayV2?(flag:string,id:string,signal?:AbortSignal):Promise<PlaybackDescriptorV2>;runAction?(action:string,signal?:AbortSignal):Promise<SourceActionResult>;destroy():Promise<void>;}
export type SourceFailureStage='import'|'runtime'|'request'|'detail'|'resolve'|'proxy'|'player'|'invoke';
export type SourceFailureCategory='compatibility'|'network'|'auth'|'upstream'|'cancelled'|'resource'|'player';
export type SourceSuggestedAction='retry'|'login'|'change-line'|'select-profile'|'replay'|'open-diagnostics';
export interface AppError{code:string;message:string;recoverable:boolean;source?:string;detail?:string;traceId?:string;stage?:SourceFailureStage;category?:SourceFailureCategory;suggestedAction?:SourceSuggestedAction;}

export const LiveSourceConfigSchema=z.object({id:z.string().min(1),name:z.string().min(1),endpoint:z.string().min(1),enabled:z.boolean(),epg:z.string().optional(),logo:z.string().optional(),headers:z.record(z.string(),z.string()).optional(),origin:z.enum(['tvbox','remote-playlist','local-file','manual']).optional(),sourceLabel:z.string().optional(),importedAt:z.string().optional(),importGroupId:z.string().optional()});
export type LiveSourceConfig=z.infer<typeof LiveSourceConfigSchema>;
export interface LiveChannel{id:string;name:string;url:string;urls?:string[];group:string;logo?:string;tvgId?:string;headers?:Record<string,string>;}
export interface LiveGroup{name:string;channels:LiveChannel[];}
export interface LiveRouteSpeed{index:number;ok:boolean;latencyMs:number;bytes:number;kbps:number;message?:string;}
export interface LiveFavorite{liveSourceId:string;channelId:string;channelName:string;group:string;url:string;urls:string[];logo?:string;tvgId?:string;createdAt:string;}
export interface EpgProgram{channelId:string;title:string;start:string;stop:string;description?:string;}
export type CompatibilityStage='preflight'|'boot'|'load'|'init'|'invoke'|'network'|'normalize';
export interface SourceCompatibilityResult{sourceId:string;sourceName:string;sourceType:'vod'|'live';compatible:boolean;stage:CompatibilityStage;retryable:boolean;checkedAt:string;durationMs:number;reason?:string;}
export interface ImportGroupRemovalResult{importGroupId:string;pointSources:number;liveSources:number;history:number;health:number;liveFavorites:number;epgPrograms:number;reservations:number;managedFiles:number;managedFileFailures?:Array<{sourceId:string;message:string}>;}
export interface TVBoxImportResult{sources:SourceConfig[];liveSources:LiveSourceConfig[];warnings:string[];importGroupId?:string;sourceLabel?:string;importedAt?:string;compatibility?:SourceCompatibilityResult[];}

export interface PlaybackHistoryEntry{id:string;sourceId:string;sourceName:string;videoId:string;videoName:string;episodeName:string;url:string;playedAt:string;flag?:string;episodeId?:string;poster?:string;episodes?:Episode[];position?:number;duration?:number;}
export interface SourceHealth{sourceId:string;ok:boolean;latencyMs:number;checkedAt:string;score:number;message?:string;successCount?:number;failureCount?:number;successRate?:number;lastSuccess?:string;lastFailure?:string;failureReason?:string;compatibilityStage?:CompatibilityStage;retryable?:boolean;audit?:SourceAuditResult;}
export interface SourceAuditStage{stage:string;ok:boolean;durationMs:number;message?:string;}
export interface SourceAuditResult{sourceId:string;ok:boolean;stages:SourceAuditStage[];checkedAt:string;scope?:'source-interface'|'playback-e2e';notice?:string;}
export interface ProgramReservation{id:string;liveSourceId:string;channelId:string;channelName:string;programTitle:string;start:string;createdAt:string;}
export interface AppSetting{key:string;value:string;}

export type PlaybackDomain='vod'|'live'|'music';
export type PlaybackSessionStatus='idle'|'requested'|'loading'|'playing'|'paused'|'stopped'|'failed'|'ended'|'superseded';
export type PlaybackInitiator='user'|'auto-next'|'auto-route'|'retry'|'history'|'restore';
export interface PlaybackSessionSnapshot{
  generation:number;sessionId:string;requestId:string;loadId?:string;hostEpoch?:string;historyId?:string;domain:PlaybackDomain|null;status:PlaybackSessionStatus;initiator?:PlaybackInitiator;
  sourceId?:string;channelId?:string;routeIndex?:number;routeCount?:number;videoId?:string;episodeId?:string;trackId?:string;queueItemId?:string;ownerWindowId?:number;
  startedAt?:number;updatedAt:number;controlRevision?:number;desiredPaused?:boolean;endReason?:'eof'|'stop'|'replaced'|'failed'|'unknown';error?:string;
}

export type MusicSourceKind='local'|'webdav'|'smb';
export interface MusicSource{id:string;name:string;kind:MusicSourceKind;root:string;enabled:boolean;createdAt:string;updatedAt:string;credentialRef?:string;lastScannedAt?:string;scanState?:'idle'|'scanning'|'ready'|'error'|'awaiting_credentials';scanJob?:MusicScanJob;message?:string;}
export interface MusicScanCheckpoint{pendingDirectories:string[];sequence:number;discovered:number;processed:number;failed:number;}
export interface MusicScanJob{jobId:string;sourceId:string;generation:string;state:'queued'|'probing'|'discovering'|'extracting'|'committing'|'retry_wait'|'pausing'|'paused'|'canceling'|'completed'|'canceled'|'failed'|'interrupted'|'awaiting_credentials';processed:number;discovered:number;failed:number;updatedAt:string;startedAt?:string;heartbeatAt?:string;message?:string;sourceRevision?:string;sequence?:number;processInstanceId?:string;errorCategory?:'auth'|'offline'|'timeout'|'io'|'parse'|'canceled'|'unknown';cancelRequestedAt?:string;cancelCompletedAt?:string;checkpoint?:MusicScanCheckpoint;}
export interface MusicMetadata{albumArtist?:string;albumId?:string;trackNumber?:number;discNumber?:number;releaseDate?:string;albumVersion?:string;musicBrainzAlbumId?:string;metadataRevision?:number;metadataStatus?:'embedded'|'inferred'|'failed';}
export interface MusicTrack extends MusicMetadata{id:string;sourceId:string;path:string;relativePath:string;title:string;artist:string;album:string;duration?:number;format:string;size?:number;modifiedAt?:string;etag?:string;cover?:string;lyricsPath?:string;cueFile?:string;cueTrack?:number;cueStart?:number;cueEnd?:number;favorite:boolean;available:boolean;}
export type MusicLyricsKind='synced'|'plain'|'instrumental'|'not-found';
export interface MusicLyricsInfo{timeBase?:'track'|'file';text:string;kind:MusicLyricsKind;provider?:string;score?:number;}
export type MusicQueueMode='sequence'|'repeat-one'|'shuffle';
export const MusicPlayRequestSchema=z.object({trackId:z.string().min(1),initiator:z.enum(['user','auto-next','restore']).optional(),parentRequestId:z.string().optional(),expectedLoadId:z.string().optional(),expectedControlRevision:z.number().int().nonnegative().optional()});
export type MusicPlayRequest=z.infer<typeof MusicPlayRequestSchema>;
export const MusicNetworkSourceRequestSchema=z.object({kind:z.enum(['webdav','smb']),name:z.string().min(1).max(120),root:z.string().min(1).max(4096),username:z.string().max(512).optional(),password:z.string().max(2048).optional(),rememberCredential:z.boolean().optional(),disconnectConflicts:z.boolean().optional()});
export type MusicNetworkSourceRequest=z.infer<typeof MusicNetworkSourceRequestSchema>;

export interface PlayerTrack{id:string;type:string;title?:string;language?:string;selected:boolean;codec?:string;channels?:number;sampleRate?:number;external?:boolean;default?:boolean;danmaku?:boolean;}
export interface PlayerObservation{sampleFresh?:boolean;sampleAgeMs?:number;sampleState?:'fresh'|'stale'|'pending'|'degraded';samplePositionStable?:boolean;hostEpoch?:string;loadId?:string;sampleSeq?:number;sampleValid?:boolean;seekRevision?:number;domain?:PlaybackDomain|null;requestId?:string;sessionGeneration?:number;sessionStatus?:PlaybackSessionStatus;sessionLoadId?:string;}
export interface NativeVideoSurfaceSnapshot{mode:'embedded'|'fullscreen'|'pip';requestedVisible:boolean;windowExists:boolean;windowVisible:boolean;parentExists:boolean;parentMatches:boolean;parentVisible:boolean;width:number;height:number;parentWidth:number;parentHeight:number;withinParent:boolean;}
export interface PlayerStats extends PlayerObservation{videoSurface?:NativeVideoSurfaceSnapshot;position:number;duration:number;paused:boolean;muted:boolean;volume:number;speed:number;cacheDuration:number;pausedForCache?:boolean;cacheBytes?:number;cacheMaxBytes?:number;cacheSpeed?:number;hwdec?:string;videoFormat?:string;audioFormat?:string;containerFormat?:string;width?:number;height?:number;fps?:number;videoBitrate?:number;audioBitrate?:number;sampleRate?:number;audioChannels?:number;path?:string;fileSize?:number;fullscreen?:boolean;pip?:boolean;inputKey?:string;inputSequence?:number;aspectMode?:string;nightAudio?:boolean;secondarySid?:string;danmakuTrackId?:string;}
export interface PlayerLoadStatus extends PlayerObservation{loadId:string;status:'idle'|'loading'|'loaded'|'failed'|'ended';error?:string;}
export type PlayerAspectMode='fit'|'fill'|'16:9'|'4:3'|'stretch'|'original';
export type PlayerToneMapping='auto'|'bt.2446a'|'hable'|'reinhard'|'clip';
const PlayerCommandBaseSchema=z.discriminatedUnion('command',[
  z.object({command:z.literal('pause'),value:z.boolean()}),
  z.object({command:z.literal('seek'),value:z.number(),absolute:z.boolean().optional(),loadId:z.string().optional(),requestId:z.string().optional()}),
  z.object({command:z.literal('volume'),value:z.number().min(0).max(150)}),
  z.object({command:z.literal('mute'),value:z.boolean()}),
  z.object({command:z.literal('speed'),value:z.number().min(0.25).max(4)}),
  z.object({command:z.literal('stop')}),
  z.object({command:z.literal('subtitle-add'),value:z.string().min(1)}),
  z.object({command:z.literal('subtitle-remove'),value:z.string().min(1)}),
  z.object({command:z.literal('audio-track'),value:z.string()}),
  z.object({command:z.literal('audio-lang'),value:z.string().max(64)}),
  z.object({command:z.literal('audio-filter'),nightMode:z.boolean()}),
  z.object({command:z.literal('subtitle-track'),value:z.string()}),
  z.object({command:z.literal('secondary-subtitle-track'),value:z.string()}),
  z.object({command:z.literal('subtitle-style'),scale:z.number().min(0.5).max(2.0).optional(),pos:z.number().min(50).max(100).optional(),color:z.string().max(16).optional(),backColor:z.string().max(16).optional(),borderSize:z.number().min(0).max(8).optional(),overrideAss:z.boolean().optional()}),
  z.object({command:z.literal('danmaku-overlay'),path:z.string().max(1024).nullable()}),
  z.object({command:z.literal('subtitle-delay'),value:z.number()}),
  z.object({command:z.literal('audio-delay'),value:z.number()}),
  z.object({command:z.literal('aspect-ratio'),value:z.string().min(1).max(32)}),
  z.object({command:z.literal('aspect-mode'),value:z.enum(['fit','fill','16:9','4:3','stretch','original'])}),
  z.object({command:z.literal('video-transform'),rotate:z.union([z.literal(0),z.literal(90),z.literal(180),z.literal(270)]).optional(),mirror:z.boolean().optional(),brightness:z.number().min(-50).max(50).optional(),contrast:z.number().min(-50).max(50).optional(),saturation:z.number().min(-50).max(50).optional()}),
  z.object({command:z.literal('tone-mapping'),value:z.enum(['auto','bt.2446a','hable','reinhard','clip'])}),
  z.object({command:z.literal('cache-preset'),value:z.enum(['fast','balanced','large'])}),
  z.object({command:z.literal('ab-loop'),action:z.enum(['setA','setB','clear']),value:z.number().min(0).optional()}),
  z.object({command:z.literal('hwdec'),value:z.enum(['auto-safe','no'])}),
  z.object({command:z.literal('pip'),value:z.boolean()}),
  z.object({command:z.literal('fullscreen'),value:z.boolean()}),
  z.object({command:z.literal('screenshot'),value:z.string().min(1)}),
  z.object({command:z.literal('osd-text'),value:z.string().min(1).max(2000),durationMs:z.number().int().min(250).max(10000).optional()}),
  z.object({command:z.literal('window-sync'),x:z.number(),y:z.number(),width:z.number().int().min(1),height:z.number().int().min(1),scale:z.number().positive().max(8).optional(),visible:z.boolean()})
]);
export const PlayerCommandSchema=PlayerCommandBaseSchema.and(z.object({requestId:z.string().optional(),loadId:z.string().optional()}));
export type PlayerCommand=z.infer<typeof PlayerCommandSchema>;
export type PlayerQuery='stats'|'tracks'|'load-status';

export const SourceIdRequestSchema=z.object({sourceId:z.string().min(1)});
export const SourceSearchRequestSchema=z.object({sourceId:z.string().min(1),keyword:z.string().min(1).max(100),page:z.number().int().positive().optional()});
export const SourceCategoryRequestSchema=z.object({sourceId:z.string().min(1),categoryId:z.string().min(1),page:z.number().int().positive().optional(),filters:z.record(z.string(),z.string()).optional()});
export const SourceDetailRequestSchema=z.object({sourceId:z.string().min(1),ids:z.array(z.string().min(1)).min(1).max(20)});
export const PlaybackEpisodeRequestSchema=z.object({sourceId:z.string().min(1),videoId:z.string().min(1),videoName:z.string().min(1),flag:z.string(),episodeId:z.string().min(1),episodeName:z.string().min(1),fromEpisodeId:z.string().min(1).optional(),poster:z.string().max(4096).optional(),episodeListJson:z.string().max(262144).optional(),initiator:z.enum(['user','auto-next','history','restore']).optional(),parentRequestId:z.string().optional(),expectedLoadId:z.string().optional(),expectedControlRevision:z.number().int().nonnegative().optional()});
export type PlaybackEpisodeRequest=z.infer<typeof PlaybackEpisodeRequestSchema>;
export const PlayRequestSchema=z.object({url:z.string().min(1),headers:z.record(z.string(),z.string()).optional(),headerFields:z.string().optional(),profile:z.enum(['vod','live','music']).optional(),startSeconds:z.number().min(0).optional(),endSeconds:z.number().positive().optional()}).refine(value=>value.endSeconds===undefined||value.startSeconds===undefined||value.endSeconds>value.startSeconds,{message:'endSeconds must be greater than startSeconds'});
export type PlayRequest=z.infer<typeof PlayRequestSchema>;

export type SourceEngineRequest={id:string;method:'source.ping'}|{id:string;method:'source.configure';params:{proxyBaseUrl?:string;proxyToken?:string;engineStoreDir?:string;executableTrustStoreDir?:string}}|{id:string;method:'source.replaceAll';params:{sources:SourceConfig[]}}|{id:string;method:'source.list'}|{id:string;method:'source.prepareExecutable';params:{config:SourceConfig}}|{id:string;method:'source.resetExecutable';params:{sourceId:string}}|{id:string;method:'source.home';params:{sourceId:string}}|{id:string;method:'source.category';params:{sourceId:string;categoryId:string;page?:number;filters?:Record<string,string>}}|{id:string;method:'source.search';params:{sourceId:string;keyword:string;page?:number}}|{id:string;method:'source.detail';params:{sourceId:string;ids:string[]}}|{id:string;method:'source.play';params:{sourceId:string;flag:string;episodeId:string}}|{id:string;method:'source.playV2';params:{sourceId:string;flag:string;episodeId:string}}|{id:string;method:'source.audit';params:{sourceId:string}}|{id:string;method:'source.cancel';params:{callId:string}}|{id:string;method:'source.releaseLease';params:{leaseId:string}};
export type SourceEngineResult={ok:true;version?:string}|SourceSummary[]|HomeResult|CategoryResult|SearchResult|DetailResult|PlayResult|PlaybackDescriptorV2|SourceAuditResult|ExecutableReview;
export type SourceEngineResponse={id:string;result:SourceEngineResult}|{id:string;error:AppError};

export { parseLrc,activeLyricIndex,type LrcLine } from './music-lyrics.js';


export {musicTrackPosition,musicTrackDuration,musicFilePosition,musicLyricPosition} from './music-timeline.js';
export {FavoriteIdentitySchema,VodFavoriteSchema,VodFavoritesSchema,LiveFavoriteSchema,FavoritesImportSchema,VodFavoriteMutationSchema,VOD_FAVORITES_KEY,VOD_FAVORITES_RECOVERY_KEY,FAVORITES_MAX_BYTES,favoriteIdentity} from './favorites.js';
export type {VodFavorite,VodFavoriteMutation,VodFavoriteState,VodFavoriteMutationResult} from './favorites.js';

export interface MusicLibraryQuery{sourceId?:string;query?:string;albumId?:string;artist?:string;favorite?:boolean;after?:string;limit?:number;}
export interface MusicAlbumSummary{key:string;title:string;artist:string;track:MusicTrack;count:number;}
export interface MusicCatalogPage{tracks:MusicTrack[];albums:MusicAlbumSummary[];artists:string[];total:number;albumCount:number;next:string;}

export {categoryGroup,categoryShortcutCandidates,categoryShortcutTarget,cmsCategoryCandidates,cmsCategoryTarget,visibleSourceCategories} from './source-categories.js';
