import http,{type IncomingMessage,type ServerResponse} from 'node:http';
import {once} from 'node:events';
import {randomBytes,timingSafeEqual} from 'node:crypto';
import {isIP} from 'node:net';
import {readTextBody} from './text-body.js';

export interface ProxyDescriptor{baseUrl:string;token:string;}
export interface ProxyServiceOptions{blockPrivateAddresses?:boolean;}

const forbiddenProxyHeaders=new Set(['host','content-length','connection','transfer-encoding','proxy-connection','upgrade','te','trailer']);
function privateIpv4(address:string):boolean{const p=address.split('.').map(Number);if(p.length!==4||p.some(v=>!Number.isInteger(v)||v<0||v>255))return true;const[a,b]=p as[number,number,number,number];return a===0||a===10||a===127||a>=224||(a===100&&b>=64&&b<=127)||(a===169&&b===254)||(a===172&&b>=16&&b<=31)||(a===192&&b===168)||(a===198&&(b===18||b===19));}
function ipv4Hex(hi:number,lo:number):string{return`${(hi>>8)&0xff}.${hi&0xff}.${(lo>>8)&0xff}.${lo&0xff}`;}
function isPrivateIp(address:string):boolean{const v=address.toLowerCase().split('%')[0]??'';if(isIP(v)===4)return privateIpv4(v);if(isIP(v)!==6)return false;if(v==='::'||v==='::1'||v.startsWith('fc')||v.startsWith('fd')||/^fe[89ab]/.test(v)||v.startsWith('ff')||v.startsWith('2002:'))return true;const d=/^::ffff:(\d+\.\d+\.\d+\.\d+)$/.exec(v);if(d?.[1])return privateIpv4(d[1]);const h=/^(?:0*:)*0*ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(v);if(h?.[1]&&h[2])return privateIpv4(ipv4Hex(parseInt(h[1],16),parseInt(h[2],16)));return false;}
function isMetadataHost(host:string):boolean{const h=host.toLowerCase().replace(/^\[|\]$/g,'');return h==='metadata.google.internal'||h==='169.254.169.254'||h==='::ffff:169.254.169.254'||h==='::ffff:a9fe:a9fe';}
function tokenMatches(actual:string|undefined,expected:string):boolean{if(!actual||!expected)return false;const a=Buffer.from(actual,'utf8'),b=Buffer.from(expected,'utf8');return a.length===b.length&&timingSafeEqual(a,b);}

function mediaPlaylist(type:string,url:string):boolean{return/mpegurl/i.test(type)||/\.m3u8(?:\?|$)/i.test(url);}
const enc=(value:string)=>Buffer.from(value,'utf8').toString('base64url');
const dec=(value:string)=>Buffer.from(value,'base64url').toString('utf8');
const HLS_MAX_BYTES=8*1024*1024,SUBTITLE_MAX_BYTES=16*1024*1024,HLS_REWRITE_MAX_BYTES=32*1024*1024;
const crossOriginHeaders=new Set(['user-agent','accept','accept-language','range','if-range','if-none-match','if-modified-since']);
function scopedHeaders(headers:Record<string,string>,from:string,to:string):Record<string,string>{
  if(new URL(from).origin===new URL(to).origin)return{...headers};
  return Object.fromEntries(Object.entries(headers).filter(([name])=>crossOriginHeaders.has(name.toLowerCase())));
}

function headersFrom(url:URL):Record<string,string>{
  const raw=url.searchParams.get('h');if(!raw)return{};
  try{const value=JSON.parse(dec(raw)) as Record<string,unknown>;return Object.fromEntries(Object.entries(value).filter(([k,v])=>typeof v==='string'&&!forbiddenProxyHeaders.has(k.toLowerCase())&&!/[\r\n]/.test(k)&&!/[\r\n]/.test(v)) as Array<[string,string]>);}catch{return{};}
}
function requestHeaders(request:IncomingMessage):Record<string,string>{
  const output:Record<string,string>={};
  for(const name of ['range','if-range','if-none-match','if-modified-since','accept'] as const){const value=request.headers[name];if(typeof value==='string'&&value)output[name]=value;}
  return output;
}
function srtToVtt(value:string):string{return`WEBVTT\n\n${value.replace(/^\uFEFF/,'').replace(/(\d{2}:\d{2}:\d{2}),([0-9]{3})/g,'$1.$2')}`;}
function responseHeaders(upstream:Response,type:string,includeLength=true):Record<string,string>{
  const output:Record<string,string>={'content-type':type,'cache-control':'no-store'};
  for(const name of ['content-range','accept-ranges','etag','last-modified'] as const){const value=upstream.headers.get(name);if(value)output[name]=value;}
  const length=includeLength?upstream.headers.get('content-length'):null;if(length)output['content-length']=length;
  return output;
}
export class ProxyService{
  #server:http.Server|undefined;#token='';#baseUrl='';readonly #blockPrivate:boolean;
  constructor(options:ProxyServiceOptions={}){this.#blockPrivate=options.blockPrivateAddresses===true;}
  async start():Promise<ProxyDescriptor>{
    if(this.#server)return{baseUrl:this.#baseUrl,token:this.#token};
    this.#token=randomBytes(32).toString('base64url');this.#server=http.createServer((request,response)=>{void this.#handle(request,response);});
    await new Promise<void>((resolve,reject)=>{this.#server?.once('error',reject);this.#server?.listen(0,'127.0.0.1',()=>resolve());});
    const address=this.#server.address();if(!address||typeof address==='string')throw new Error('Proxy failed to bind TCP port');
    this.#baseUrl=`http://127.0.0.1:${address.port}`;return{baseUrl:this.#baseUrl,token:this.#token};
  }
  url(target:string,headers:Record<string,string>={}):string{
    if(!this.#baseUrl)throw new Error('Proxy is not running');const h=Object.keys(headers).length?`&h=${encodeURIComponent(enc(JSON.stringify(headers)))}`:'';
    return`${this.#baseUrl}/proxy?u=${encodeURIComponent(target)}${h}`;
  }
  subtitleUrl(target:string,headers:Record<string,string>={}):string{
    if(!this.#baseUrl)throw new Error('Proxy is not running');const h=Object.keys(headers).length?`&h=${encodeURIComponent(enc(JSON.stringify(headers)))}`:'';
    return`${this.#baseUrl}/subtitle?u=${encodeURIComponent(target)}${h}`;
  }
  stop():Promise<void>{const server=this.#server;this.#server=undefined;this.#baseUrl='';this.#token='';if(!server)return Promise.resolve();server.closeAllConnections?.();return new Promise(resolve=>server.close(()=>resolve()));}
  #rewriteManifest(body:string,target:string,headers:Record<string,string>):string{
    const base=new URL(target);let bytes=0;
    const childUrl=(uri:string)=>{const child=new URL(uri,base).toString();return this.url(child,scopedHeaders(headers,target,child));};
    return body.split(/\r?\n/).map((line,index)=>{
      let rewritten=line;
      if(line.trim()){
        if(line.startsWith('#'))rewritten=line.replace(/URI="([^"]+)"/g,(_all,uri:string)=>{try{return`URI="${childUrl(uri)}"`;}catch{return`URI="${uri}"`;}});
        else try{rewritten=childUrl(line.trim());}catch{}
      }
      bytes+=Buffer.byteLength(rewritten)+(index?1:0);
      if(bytes>HLS_REWRITE_MAX_BYTES)throw new Error('Proxy rewritten HLS exceeds byte safety limit');
      return rewritten;
    }).join('\n');
  }
  #assertAllowedTarget(value:string):void{
    const parsed=new URL(value);
    if(parsed.protocol!=='http:'&&parsed.protocol!=='https:')throw new Error('Proxy redirect protocol is not supported');
    if(this.#baseUrl&&parsed.origin===this.#baseUrl)throw new Error('Proxy recursive self-target is forbidden');
    const host=parsed.hostname.toLowerCase().replace(/^\[|\]$/g,'');
    if(isMetadataHost(host))throw new Error('Proxy metadata target is blocked');
    if(this.#blockPrivate&&(host==='localhost'||host.endsWith('.localhost')||(isIP(host)>0&&isPrivateIp(host))))throw new Error('Proxy private target is blocked');
  }
  async #fetch(target:string,headers:Record<string,string>,method:string,signal:AbortSignal):Promise<{response:Response;url:string;headers:Record<string,string>}>{
    let url=target;
    const initial=new Headers(headers);
    if(!initial.has('user-agent'))initial.set('user-agent','FreeNewDesk/1.7.0');
    let forwarded:Record<string,string>=Object.fromEntries(initial);
    for(let redirects=0;redirects<=8;redirects+=1){
      this.#assertAllowedTarget(url);
      const response=await fetch(url,{redirect:'manual',signal,method,headers:forwarded});
      if(![301,302,303,307,308].includes(response.status))return{response,url:response.url||url,headers:forwarded};
      const location=response.headers.get('location');
      if(!location)return{response,url:response.url||url,headers:forwarded};
      await response.body?.cancel();
      if(redirects===8)throw new Error('Proxy redirect limit exceeded');
      const next=new URL(location,url).toString();
      forwarded=scopedHeaders(forwarded,url,next);url=next;
    }
    throw new Error('Proxy redirect limit exceeded');
  }
  async #handle(request:IncomingMessage,response:ServerResponse):Promise<void>{
    const method=(request.method??'GET').toUpperCase();
    if(method!=='GET'&&method!=='HEAD'){response.writeHead(405,{allow:'GET, HEAD'});response.end();return;}
    const controller=new AbortController();let completed=false,upstreamTimer:NodeJS.Timeout|undefined;
    const abort=()=>{if(!completed&&!controller.signal.aborted)controller.abort(new DOMException('Proxy client disconnected','AbortError'));};
    request.once('aborted',abort);response.once('close',()=>{if(!response.writableEnded)abort();});
    try{
      if(!tokenMatches(request.headers.authorization,`Bearer ${this.#token}`)){response.writeHead(401,{'content-type':'text/plain'});response.end('Unauthorized');return;}
      const incoming=new URL(request.url??'/',this.#baseUrl||'http://127.0.0.1');
      if(incoming.pathname!=='/proxy'&&incoming.pathname!=='/subtitle'){response.writeHead(404);response.end();return;}
      const target=incoming.searchParams.get('u');if(!target||!/^https?:\/\//i.test(target)){response.writeHead(400);response.end('Invalid target');return;}
      const forwarded={...headersFrom(incoming),...requestHeaders(request)};
      upstreamTimer=setTimeout(()=>controller.abort(new DOMException('Proxy upstream request timeout','TimeoutError')),20_000);
      const fetched=await this.#fetch(target,forwarded,method,controller.signal),upstream=fetched.response;
      const type=upstream.headers.get('content-type')??'application/octet-stream';
      if(method==='HEAD'){await upstream.body?.cancel();response.writeHead(upstream.status,responseHeaders(upstream,type,true));response.end();completed=true;return;}
      if(incoming.pathname==='/subtitle'){
        const text=await readTextBody(upstream,controller.signal,SUBTITLE_MAX_BYTES);const body=/\.srt(?:\?|$)/i.test(fetched.url)||/subrip/i.test(type)?srtToVtt(text):text;
        response.writeHead(upstream.status,{'content-type':body.startsWith('WEBVTT')?'text/vtt; charset=utf-8':type,'cache-control':'no-store'});response.end(body);completed=true;return;
      }
      if(mediaPlaylist(type,fetched.url)){
        const body=this.#rewriteManifest(await readTextBody(upstream,controller.signal,HLS_MAX_BYTES),fetched.url,fetched.headers);
        response.writeHead(upstream.status,responseHeaders(upstream,type,false));response.end(body);completed=true;return;
      }
      clearTimeout(upstreamTimer);upstreamTimer=undefined;
      response.writeHead(upstream.status,responseHeaders(upstream,type,true));
      if(upstream.body){
        const idle=()=>setTimeout(()=>controller.abort(new DOMException('Proxy upstream body stalled','TimeoutError')),30_000);let idleTimer=idle();
        try{for await(const chunk of upstream.body as AsyncIterable<Uint8Array>){clearTimeout(idleTimer);if(!response.write(chunk))await once(response,'drain',{signal:controller.signal});idleTimer=idle();}}finally{clearTimeout(idleTimer);}
      }
      response.end();completed=true;
    }catch(error){
      if(response.destroyed||controller.signal.aborted&&request.destroyed)return;
      const message=error instanceof Error?error.message:String(error);
      if(response.headersSent){response.destroy(error instanceof Error?error:new Error(message));return;}
      response.writeHead(502,{'content-type':'application/json'});response.end(JSON.stringify({error:message}));
    }finally{clearTimeout(upstreamTimer);completed=true;request.removeListener('aborted',abort);}
  }
}
