#include "mpv_loader.h"
#include "named_pipe_server.h"
#include "player_shm.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <chrono>
#include <cstdint>
#include <filesystem>
#include <iostream>
#include <mutex>
#include <optional>
#include <sstream>
#include <string>
#include <vector>

namespace {
std::string escape_json(const std::string& value){
  std::string out;out.reserve(value.size());
  static constexpr char hex[]="0123456789abcdef";
  for(unsigned char c:value){
    switch(c){
      case'\\':out+="\\\\";break;case'"':out+="\\\"";break;case'\b':out+="\\b";break;case'\f':out+="\\f";break;case'\n':out+="\\n";break;case'\r':out+="\\r";break;case'\t':out+="\\t";break;
      default:
        if(c<0x20){out+="\\u00";out+=hex[(c>>4)&0xF];out+=hex[c&0xF];}
        else out+=static_cast<char>(c);
    }
  }
  return out;
}
std::optional<std::string> json_string(const std::string& json,const std::string& key){
  auto skipWs=[&](size_t i){while(i<json.size()&&(json[i]==' '||json[i]=='\t'||json[i]=='\r'||json[i]=='\n'))++i;return i;};
  auto decodeStr=[&](size_t& i,std::string& out)->bool{
    if(i>=json.size()||json[i]!='"')return false;
    ++i;out.clear();
    while(i<json.size()){
      const char c=json[i++];
      if(c=='"')return true;
      if(c=='\\'){
        if(i>=json.size())return false;
        const char e=json[i++];
        switch(e){
          case'"':out+='"';break;case'\\':out+='\\';break;case'/':out+='/';break;case'b':out+='\b';break;case'f':out+='\f';break;case'n':out+='\n';break;case'r':out+='\r';break;case't':out+='\t';break;
          case'u':{
            if(i+4>json.size())return false;
            unsigned cp=0;
            for(int k=0;k<4;++k){const char h=json[i++];cp<<=4;if(h>='0'&&h<='9')cp|=static_cast<unsigned>(h-'0');else if(h>='a'&&h<='f')cp|=static_cast<unsigned>(h-'a'+10);else if(h>='A'&&h<='F')cp|=static_cast<unsigned>(h-'A'+10);else return false;}
            if(cp<0x80)out+=static_cast<char>(cp);
            else if(cp<0x800){out+=static_cast<char>(0xC0|(cp>>6));out+=static_cast<char>(0x80|(cp&0x3F));}
            else{out+=static_cast<char>(0xE0|(cp>>12));out+=static_cast<char>(0x80|((cp>>6)&0x3F));out+=static_cast<char>(0x80|(cp&0x3F));}
            break;
          }
          default:out+=e;
        }
      }else out+=c;
    }
    return false;
  };
  for(size_t i=0;i<json.size();){
    if(json[i]=='"'){
      std::string k;size_t cur=i;
      if(!decodeStr(cur,k))return std::nullopt;
      size_t after=skipWs(cur);
      if(after<json.size()&&json[after]==':'){
        size_t valPos=skipWs(after+1);
        if(k==key){
          if(valPos>=json.size()||json[valPos]!='"')return std::nullopt;
          std::string val;
          return decodeStr(valPos,val)?std::optional<std::string>(std::move(val)):std::nullopt;
        }
        i=valPos;
        continue;
      }
      i=cur;
      continue;
    }
    ++i;
  }
  return std::nullopt;
}
std::optional<double> json_number(const std::string& json,const std::string& key){
  auto skipWs=[&](size_t i){while(i<json.size()&&(json[i]==' '||json[i]=='\t'||json[i]=='\r'||json[i]=='\n'))++i;return i;};
  auto skipStr=[&](size_t& i,std::string& out)->bool{
    if(i>=json.size()||json[i]!='"')return false;++i;out.clear();
    while(i<json.size()){const char c=json[i++];if(c=='"')return true;if(c=='\\'&&i<json.size()){out+=json[i++];continue;}out+=c;}
    return false;
  };
  for(size_t i=0;i<json.size();){
    if(json[i]=='"'){
      std::string k;size_t cur=i;
      if(!skipStr(cur,k))return std::nullopt;
      size_t after=skipWs(cur);
      if(after<json.size()&&json[after]==':'){
        size_t valPos=skipWs(after+1);
        if(k==key){
          if(valPos>=json.size()||(json[valPos]!='-'&&(json[valPos]<'0'||json[valPos]>'9')))return std::nullopt;
          size_t end=valPos;
          while(end<json.size()&&(std::string("-+0123456789.eE").find(json[end])!=std::string::npos))++end;
          try{const double v=std::stod(json.substr(valPos,end-valPos));return std::isfinite(v)?std::optional<double>(v):std::nullopt;}catch(...){return std::nullopt;}
        }
        i=valPos;continue;
      }
      i=cur;continue;
    }
    ++i;
  }
  return std::nullopt;
}
std::optional<bool> json_bool(const std::string& json,const std::string& key){
  auto skipWs=[&](size_t i){while(i<json.size()&&(json[i]==' '||json[i]=='\t'||json[i]=='\r'||json[i]=='\n'))++i;return i;};
  auto skipStr=[&](size_t& i,std::string& out)->bool{
    if(i>=json.size()||json[i]!='"')return false;++i;out.clear();
    while(i<json.size()){const char c=json[i++];if(c=='"')return true;if(c=='\\'&&i<json.size()){out+=json[i++];continue;}out+=c;}
    return false;
  };
  for(size_t i=0;i<json.size();){
    if(json[i]=='"'){
      std::string k;size_t cur=i;
      if(!skipStr(cur,k))return std::nullopt;
      size_t after=skipWs(cur);
      if(after<json.size()&&json[after]==':'){
        size_t valPos=skipWs(after+1);
        if(k==key){
          if(json.compare(valPos,4,"true")==0)return true;
          if(json.compare(valPos,5,"false")==0)return false;
          return std::nullopt;
        }
        i=valPos;continue;
      }
      i=cur;continue;
    }
    ++i;
  }
  return std::nullopt;
}
std::string ok(const std::string& id){return"{\"id\":\""+escape_json(id)+"\",\"result\":{\"ok\":true}}";}
std::string result(const std::string& id,const std::string& payload){return"{\"id\":\""+escape_json(id)+"\",\"result\":"+payload+"}";}
std::string fail(const std::string& id,const std::string& message){return"{\"id\":\""+escape_json(id)+"\",\"error\":{\"message\":\""+escape_json(message)+"\"}}";}
std::string number_string(double value){std::ostringstream out;out<<value;return out.str();}
std::string property(MpvLoader& mpv,const std::string& name,const std::string& fallback=""){std::string value,error;return mpv.getProperty(name,value,error)?value:fallback;}
double property_number(MpvLoader& mpv,const std::string& name,double fallback=0){try{return std::stod(property(mpv,name,number_string(fallback)));}catch(...){return fallback;}}
bool property_bool(MpvLoader& mpv,const std::string& name,bool fallback=false){const auto value=property(mpv,name,fallback?"yes":"no");return value=="yes"||value=="true"||value=="1";}

using SurfaceClock=std::chrono::steady_clock;
double surface_elapsed_ms(SurfaceClock::time_point started){return std::chrono::duration<double,std::milli>(SurfaceClock::now()-started).count();}
struct SurfaceTrace{SurfaceClock::time_point received;double commandLockMs=0,surfaceLockMs=0,applyMs=0;};
thread_local SurfaceTrace g_surfaceTrace;
std::string with_surface_trace(std::string response){
  std::ostringstream trace;
  trace<<",\"surfaceTiming\":{\"commandLockMs\":"<<g_surfaceTrace.commandLockMs<<",\"surfaceLockMs\":"<<g_surfaceTrace.surfaceLockMs<<",\"applyMs\":"<<g_surfaceTrace.applyMs<<",\"totalMs\":"<<surface_elapsed_ms(g_surfaceTrace.received)<<"}";
  response.insert(response.size()-1,trace.str());return response;
}

struct WindowSearch{DWORD pid;HWND window;bool visibleOnly;};
struct EmbeddedSurfaceState{bool valid=false;bool visible=false;double x=0;double y=0;double width=1;double height=1;double scale=1;};
HWND g_playerWindow=nullptr;HWND g_parentWindow=nullptr;DWORD g_parentPid=0;EmbeddedSurfaceState g_surface;bool g_fullscreen=false;bool g_pip=false;std::atomic<bool> g_liveProfile{false};std::uint64_t g_inputSequence=0;std::string g_inputKey;bool g_upWasDown=false;bool g_downWasDown=false;bool g_enterWasDown=false;std::mutex g_surfaceMutex;

// Caller holds g_surfaceMutex. Inspect cached handles only; diagnostics must not search, wait, or reparent.
std::string video_surface_json_locked(){
  const bool exists=g_playerWindow&&IsWindow(g_playerWindow),parentExists=g_parentWindow&&IsWindow(g_parentWindow);
  RECT client{},parentClient{},bounds{};
  const bool clientValid=exists&&GetClientRect(g_playerWindow,&client),parentValid=parentExists&&GetClientRect(g_parentWindow,&parentClient);
  bool withinParent=false;
  if(clientValid&&parentValid&&GetWindowRect(g_playerWindow,&bounds)){
    POINT topLeft{bounds.left,bounds.top},bottomRight{bounds.right,bounds.bottom};
    if(ScreenToClient(g_parentWindow,&topLeft)&&ScreenToClient(g_parentWindow,&bottomRight))withinParent=topLeft.x>=0&&topLeft.y>=0&&bottomRight.x<=parentClient.right&&bottomRight.y<=parentClient.bottom;
  }
  std::ostringstream out;
  out<<"{\"mode\":\""<<(g_fullscreen?"fullscreen":g_pip?"pip":"embedded")<<"\",\"requestedVisible\":"<<((g_fullscreen||g_pip||(g_surface.valid&&g_surface.visible))?"true":"false")
     <<",\"windowExists\":"<<(exists?"true":"false")<<",\"windowVisible\":"<<((exists&&IsWindowVisible(g_playerWindow))?"true":"false")
     <<",\"parentExists\":"<<(parentExists?"true":"false")<<",\"parentMatches\":"<<((exists&&parentExists&&GetParent(g_playerWindow)==g_parentWindow)?"true":"false")
     <<",\"parentVisible\":"<<((parentExists&&IsWindowVisible(g_parentWindow)&&!IsIconic(g_parentWindow))?"true":"false")
     <<",\"width\":"<<(clientValid?client.right-client.left:0)<<",\"height\":"<<(clientValid?client.bottom-client.top:0)
     <<",\"parentWidth\":"<<(parentValid?parentClient.right-parentClient.left:0)<<",\"parentHeight\":"<<(parentValid?parentClient.bottom-parentClient.top:0)
     <<",\"withinParent\":"<<(withinParent?"true":"false")<<"}";
  return out.str();
}

BOOL CALLBACK find_process_window(HWND window,LPARAM value){auto* search=reinterpret_cast<WindowSearch*>(value);DWORD pid=0;GetWindowThreadProcessId(window,&pid);if(pid!=search->pid)return TRUE;if(search->visibleOnly&&!IsWindowVisible(window))return TRUE;wchar_t className[128]{};GetClassNameW(window,className,128);if(std::wstring(className)==L"ConsoleWindowClass")return TRUE;search->window=window;return FALSE;}
HWND wait_for_process_window(DWORD pid,bool visibleOnly){for(int attempt=0;attempt<100;++attempt){WindowSearch search{pid,nullptr,visibleOnly};EnumWindows(find_process_window,reinterpret_cast<LPARAM>(&search));if(search.window)return search.window;Sleep(50);}return nullptr;}
HWND mpv_window(){if(g_playerWindow&&IsWindow(g_playerWindow))return g_playerWindow;g_playerWindow=wait_for_process_window(GetCurrentProcessId(),false);return g_playerWindow;}
HWND electron_window(){if(g_parentWindow&&IsWindow(g_parentWindow))return g_parentWindow;g_parentWindow=wait_for_process_window(g_parentPid,true);return g_parentWindow;}

void set_embedded_style(HWND window){LONG_PTR style=GetWindowLongPtrW(window,GWL_STYLE);style&=~static_cast<LONG_PTR>(WS_POPUP|WS_CAPTION|WS_THICKFRAME|WS_MINIMIZEBOX|WS_MAXIMIZEBOX|WS_SYSMENU);style|=WS_CHILD|WS_CLIPSIBLINGS|WS_CLIPCHILDREN;SetWindowLongPtrW(window,GWL_STYLE,style);LONG_PTR ex=GetWindowLongPtrW(window,GWL_EXSTYLE);ex&=~static_cast<LONG_PTR>(WS_EX_APPWINDOW|WS_EX_TOPMOST);ex|=WS_EX_NOACTIVATE;SetWindowLongPtrW(window,GWL_EXSTYLE,ex);}
void set_popup_style(HWND window,bool topmost=false){LONG_PTR style=GetWindowLongPtrW(window,GWL_STYLE);style&=~static_cast<LONG_PTR>(WS_CHILD|WS_CAPTION|WS_THICKFRAME|WS_MINIMIZEBOX|WS_MAXIMIZEBOX|WS_SYSMENU);style|=WS_POPUP;SetWindowLongPtrW(window,GWL_STYLE,style);LONG_PTR ex=GetWindowLongPtrW(window,GWL_EXSTYLE);ex|=WS_EX_APPWINDOW;if(topmost)ex|=WS_EX_TOPMOST|WS_EX_NOACTIVATE;else ex&=~static_cast<LONG_PTR>(WS_EX_TOPMOST|WS_EX_NOACTIVATE);SetWindowLongPtrW(window,GWL_EXSTYLE,ex);SetLastError(ERROR_SUCCESS);SetParent(window,nullptr);SetWindowPos(window,topmost?HWND_TOPMOST:HWND_TOP,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_FRAMECHANGED);}
bool attach_parent(HWND window,HWND parent,std::string& error){if(!parent){error="Could not locate Electron BrowserWindow";return false;}if(GetParent(window)==parent)return true;SetLastError(ERROR_SUCCESS);SetParent(window,parent);const DWORD setParentError=GetLastError();if(GetParent(window)==parent)return true;error=setParentError==ERROR_SUCCESS?"SetParent did not attach the native player to the Electron client window":"SetParent failed for embedded player (Win32 "+std::to_string(setParentError)+")";return false;}

bool apply_embedded_surface(std::string& error){const HWND window=mpv_window();if(!window){error="Could not locate mpv video window";return false;}const HWND parent=electron_window();if(!parent){error="Could not locate Electron BrowserWindow";return false;}set_embedded_style(window);if(!attach_parent(window,parent,error))return false;if(!g_surface.valid){SetWindowPos(window,HWND_TOP,0,0,1,1,SWP_NOACTIVATE|SWP_HIDEWINDOW|SWP_FRAMECHANGED);ShowWindow(window,SW_HIDE);return true;}const double scale=g_surface.scale>0&&g_surface.scale<=8?g_surface.scale:1.0;int px=static_cast<int>(std::lround(g_surface.x*scale)),py=static_cast<int>(std::lround(g_surface.y*scale)),pwidth=std::max(1,static_cast<int>(std::lround(g_surface.width*scale))),pheight=std::max(1,static_cast<int>(std::lround(g_surface.height*scale)));RECT parentClient{};if(GetClientRect(parent,&parentClient)){const int maxW=std::max(1,static_cast<int>(parentClient.right-parentClient.left));const int maxH=std::max(1,static_cast<int>(parentClient.bottom-parentClient.top));const int clampedLeft=std::clamp(px,0,maxW-1);const int clampedTop=std::clamp(py,0,maxH-1);const int clampedRight=std::clamp(px+pwidth,clampedLeft+1,maxW);const int clampedBottom=std::clamp(py+pheight,clampedTop+1,maxH);px=clampedLeft;py=clampedTop;pwidth=std::max(1,clampedRight-clampedLeft);pheight=std::max(1,clampedBottom-clampedTop);}const UINT flags=SWP_NOACTIVATE|SWP_FRAMECHANGED|(g_surface.visible?SWP_SHOWWINDOW:SWP_HIDEWINDOW);/* Restore before positioning: ShowWindow may restore the old minimized bounds. */ ShowWindow(window,g_surface.visible?SW_SHOWNOACTIVATE:SW_HIDE);if(!SetWindowPos(window,HWND_TOP,px,py,pwidth,pheight,flags)){error="SetWindowPos failed (Win32 "+std::to_string(GetLastError())+")";return false;}return true;}
void reconcile_video_window(){
  std::lock_guard<std::mutex> lock(g_surfaceMutex);
  if(g_fullscreen||g_pip)return;
  if(!g_playerWindow||!IsWindow(g_playerWindow)){
    WindowSearch search{GetCurrentProcessId(),nullptr,false};
    EnumWindows(find_process_window,reinterpret_cast<LPARAM>(&search));
    g_playerWindow=search.window;
  }
  if(!g_playerWindow)return;
  if(!g_surface.valid||!g_surface.visible||!g_parentWindow||!IsWindow(g_parentWindow)){
    ShowWindow(g_playerWindow,SW_HIDE);
    return;
  }
  std::string ignored;
  apply_embedded_surface(ignored);
}
void park_player_window(){std::lock_guard<std::mutex> lock(g_surfaceMutex);const HWND window=mpv_window();if(!window)return;std::string ignored;const HWND parent=electron_window();if(parent){set_embedded_style(window);attach_parent(window,parent,ignored);}SetWindowPos(window,HWND_TOP,0,0,1,1,SWP_NOACTIVATE|SWP_HIDEWINDOW|SWP_FRAMECHANGED);ShowWindow(window,SW_HIDE);}

void disable_live_fullscreen_keys(MpvLoader& mpv){std::string ignored;mpv.command({"disable-section","fnd-live-fullscreen"},ignored);}
void enable_live_fullscreen_keys(MpvLoader& mpv){if(!g_liveProfile.load())return;std::string ignored;mpv.command({"define-section","fnd-live-fullscreen","UP ignore\nDOWN ignore\nENTER ignore","force"},ignored);mpv.command({"enable-section","fnd-live-fullscreen"},ignored);}

// Hiding an embedded window must not resize, reparent, or rebuild its non-client
// frame. Those synchronous cross-thread operations can wait for mpv rendering.
// A missing window is already hidden; never wait for a window to appear to hide it.
bool hide_player_window(std::string& error){
  if(!g_playerWindow||!IsWindow(g_playerWindow)){
    WindowSearch search{GetCurrentProcessId(),nullptr,false};
    EnumWindows(find_process_window,reinterpret_cast<LPARAM>(&search));
    g_playerWindow=search.window;
  }
  const HWND window=g_playerWindow;
  // IsWindowVisible also reflects parent visibility. Clear the child visibility
  // bit even when its parent is minimized/hidden, so it cannot reappear later.
  if(!window||(GetWindowLongPtrW(window,GWL_STYLE)&WS_VISIBLE)==0)return true;
  if(!SetWindowPos(window,nullptr,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE|SWP_HIDEWINDOW)){
    error="Could not hide native player (Win32 "+std::to_string(GetLastError())+")";
    return false;
  }
  if((GetWindowLongPtrW(window,GWL_STYLE)&WS_VISIBLE)!=0){error="Native player remained visible after hide";return false;}
  return true;
}

bool sync_window(MpvLoader& mpv,const std::string& request,std::string& error){
  const auto x=json_number(request,"x"),y=json_number(request,"y"),width=json_number(request,"width"),height=json_number(request,"height");
  if(!x||!y||!width||!height||!std::isfinite(*x)||!std::isfinite(*y)||!std::isfinite(*width)||!std::isfinite(*height)||*x<-32768||*x>32768||*y<-32768||*y>32768||*width<0||*width>16384||*height<0||*height>16384){error="Invalid native player bounds";return false;}
  const auto lockStarted=SurfaceClock::now();
  std::lock_guard<std::mutex> lock(g_surfaceMutex);
  g_surfaceTrace.surfaceLockMs=surface_elapsed_ms(lockStarted);
  const auto applyStarted=SurfaceClock::now();
  struct ApplyTimer{SurfaceClock::time_point started;~ApplyTimer(){g_surfaceTrace.applyMs=surface_elapsed_ms(started);}} applyTimer{applyStarted};
  g_surface.valid=true;g_surface.x=*x;g_surface.y=*y;g_surface.width=*width;g_surface.height=*height;
  g_surface.visible=json_bool(request,"visible").value_or(true);
  if(!g_surface.visible){
    // Ordinary route release does not need to enter mpv's command queue at all.
    // Fullscreen/PiP exits still clear their mpv state before acknowledging hide.
    if(g_fullscreen){if(!mpv.setProperty("fullscreen","no",error))return false;disable_live_fullscreen_keys(mpv);g_fullscreen=false;}
    if(g_pip){if(!mpv.setProperty("ontop","no",error))return false;g_pip=false;}
    return hide_player_window(error);
  }
  const auto reportedScale=json_number(request,"scale");
  if(reportedScale&&*reportedScale>0&&*reportedScale<=8)g_surface.scale=*reportedScale;
  else{const HWND parent=electron_window();const UINT dpi=parent?GetDpiForWindow(parent):96;g_surface.scale=dpi>0?static_cast<double>(dpi)/96.0:1.0;}
  if(g_fullscreen||g_pip)return true;
  return apply_embedded_surface(error);
}
bool enter_fullscreen(MpvLoader& mpv,std::string& error){std::lock_guard<std::mutex> lock(g_surfaceMutex);const HWND window=mpv_window();if(!window){error="Could not locate mpv video window";return false;}if(g_pip){std::string ignored;mpv.setProperty("ontop","no",ignored);g_pip=false;}set_popup_style(window,false);if(!mpv.setProperty("fullscreen","yes",error)){g_fullscreen=false;return apply_embedded_surface(error);}g_fullscreen=true;enable_live_fullscreen_keys(mpv);ShowWindow(window,SW_SHOW);SetForegroundWindow(window);return true;}
bool exit_fullscreen(MpvLoader& mpv,std::string& error){std::lock_guard<std::mutex> lock(g_surfaceMutex);disable_live_fullscreen_keys(mpv);std::string propertyError;const bool propertyOk=mpv.setProperty("fullscreen","no",propertyError);g_fullscreen=false;const bool restored=apply_embedded_surface(error);if(!propertyOk&&restored)error=propertyError;return propertyOk&&restored;}
bool enter_pip(MpvLoader& mpv,std::string& error){std::lock_guard<std::mutex> lock(g_surfaceMutex);disable_live_fullscreen_keys(mpv);if(g_fullscreen){std::string ignored;mpv.setProperty("fullscreen","no",ignored);g_fullscreen=false;}const HWND window=mpv_window();if(!window){error="Could not locate mpv video window";return false;}set_popup_style(window,true);if(!mpv.setProperty("ontop","yes",error))return false;mpv.setProperty("geometry","30%x30%-20-20",error);g_pip=true;ShowWindow(window,SW_SHOWNOACTIVATE);return true;}
bool exit_pip(MpvLoader& mpv,std::string& error){std::lock_guard<std::mutex> lock(g_surfaceMutex);std::string ignored;mpv.setProperty("ontop","no",ignored);g_pip=false;return apply_embedded_surface(error);}
void reconcile_fullscreen(MpvLoader& mpv){std::lock_guard<std::mutex> lock(g_surfaceMutex);if(!g_fullscreen||property_bool(mpv,"fullscreen",true))return;disable_live_fullscreen_keys(mpv);g_fullscreen=false;std::string ignored;apply_embedded_surface(ignored);}
void poll_fullscreen_input_locked(){const bool up=(GetAsyncKeyState(VK_UP)&0x8000)!=0,down=(GetAsyncKeyState(VK_DOWN)&0x8000)!=0,enter=(GetAsyncKeyState(VK_RETURN)&0x8000)!=0;if(g_fullscreen&&g_liveProfile.load()){if(up&&!g_upWasDown){g_inputKey="ArrowUp";++g_inputSequence;}else if(down&&!g_downWasDown){g_inputKey="ArrowDown";++g_inputSequence;}else if(enter&&!g_enterWasDown){g_inputKey="Enter";++g_inputSequence;}}g_upWasDown=up;g_downWasDown=down;g_enterWasDown=enter;}

PlayerSharedMemory g_sharedState;
std::string g_hostEpoch=std::to_string(GetCurrentProcessId())+"-"+std::to_string(GetTickCount64());
std::uint64_t g_sampleSeq=0,g_seekRevision=0,g_authoritativeGeneration=0,g_loadGeneration=0,g_pauseRevision=0; bool g_authorityStopped=false,g_desiredPaused=false;
std::string stats_json(MpvLoader& mpv){
  const auto before=mpv.loadState();const bool readyBefore=mpv.sampleReady();reconcile_fullscreen(mpv);const bool seekingSnapshot=property_bool(mpv,"seeking");
  bool fullscreenSnapshot=false,pipSnapshot=false;std::uint64_t inputSequence=0;std::string inputKey,surfaceSnapshot;
  {std::lock_guard<std::mutex> lock(g_surfaceMutex);poll_fullscreen_input_locked();fullscreenSnapshot=g_fullscreen;pipSnapshot=g_pip;inputSequence=g_inputSequence;inputKey=g_inputKey;surfaceSnapshot=video_surface_json_locked();}
  const auto cache=mpv.cacheUsage();
  const double pos=property_number(mpv,"time-pos"),dur=property_number(mpv,"duration"),vol=property_number(mpv,"volume",100),spd=property_number(mpv,"speed",1),cacheDur=property_number(mpv,"demuxer-cache-duration");
  const bool pausedNow=property_bool(mpv,"pause"),mutedNow=property_bool(mpv,"mute"),pausedForCacheNow=property_bool(mpv,"paused-for-cache");
  const std::string hwdecStr=property(mpv,"hwdec-current"),videoFmt=property(mpv,"video-format"),audioFmt=property(mpv,"audio-codec-name"),containerFmt=property(mpv,"file-format"),pathStr=property(mpv,"path");
  const double w=property_number(mpv,"width"),h=property_number(mpv,"height"),fpsVal=property_number(mpv,"estimated-vf-fps"),vBitrate=property_number(mpv,"video-bitrate"),aBitrate=property_number(mpv,"audio-bitrate");
  const auto after=mpv.loadState();const bool valid=readyBefore&&mpv.sampleReady()&&before.loadId==after.loadId;
  const std::uint64_t seq=++g_sampleSeq;
  const std::uint32_t flags=(pausedNow?1u:0u)|(mutedNow?2u:0u)|(pausedForCacheNow?4u:0u)|(fullscreenSnapshot?8u:0u)|(pipSnapshot?16u:0u)|(valid?32u:0u)|(!seekingSnapshot?64u:0u);
  g_sharedState.publish(seq,pos,dur,vol,spd,cacheDur,cache.forwardBytes,cache.totalBytes,w,h,fpsVal,vBitrate,aBitrate,flags,before.loadId,before.status,hwdecStr,videoFmt,audioFmt);
  std::ostringstream out;
  out<<"{\"position\":"<<pos<<",\"duration\":"<<dur<<",\"paused\":"<<(pausedNow?"true":"false")<<",\"muted\":"<<(mutedNow?"true":"false")<<",\"volume\":"<<vol<<",\"speed\":"<<spd<<",\"cacheDuration\":"<<cacheDur<<",\"pausedForCache\":"<<(pausedForCacheNow?"true":"false")<<",\"cacheBytes\":"<<cache.forwardBytes<<",\"cacheTotalBytes\":"<<cache.totalBytes<<",\"cacheBackMaxBytes\":"<<mpv.getIntegerProperty("demuxer-max-back-bytes")<<",\"cacheBackUsesForward\":"<<(property_bool(mpv,"demuxer-donate-buffer")?"true":"false")<<",\"cacheMaxBytes\":"<<mpv.getIntegerProperty("demuxer-max-bytes")<<",\"hwdec\":\""<<escape_json(hwdecStr)<<"\""<<",\"videoFormat\":\""<<escape_json(videoFmt)<<"\""<<",\"audioFormat\":\""<<escape_json(audioFmt)<<"\""<<",\"containerFormat\":\""<<escape_json(containerFmt)<<"\""<<",\"width\":"<<w<<",\"height\":"<<h<<",\"fps\":"<<fpsVal<<",\"videoBitrate\":"<<vBitrate<<",\"audioBitrate\":"<<aBitrate<<",\"sampleRate\":"<<property_number(mpv,"audio-params/samplerate")<<",\"audioChannels\":"<<property_number(mpv,"audio-params/channel-count")<<",\"path\":\""<<escape_json(pathStr)<<"\""<<",\"fileSize\":"<<property_number(mpv,"file-size")<<",\"fullscreen\":"<<(fullscreenSnapshot?"true":"false")<<",\"pip\":"<<(pipSnapshot?"true":"false")<<",\"inputKey\":\""<<escape_json(inputKey)<<"\""<<",\"inputSequence\":"<<inputSequence<<",\"videoSurface\":"<<surfaceSnapshot
     <<",\"hostEpoch\":\""<<g_hostEpoch<<"\",\"loadId\":\""<<escape_json(before.loadId)<<"\",\"sampleSeq\":"<<seq<<",\"seekRevision\":"<<g_seekRevision<<",\"sampleValid\":"<<(valid?"true":"false")<<",\"samplePositionStable\":"<<(!seekingSnapshot?"true":"false")<<"}";
  return out.str();
}
std::string tracks_json(MpvLoader& mpv){const int count=static_cast<int>(property_number(mpv,"track-list/count",0));std::ostringstream out;out<<"[";for(int i=0;i<count;++i){if(i)out<<",";const auto base="track-list/"+std::to_string(i)+"/";out<<"{\"id\":\""<<escape_json(property(mpv,base+"id"))<<"\",\"type\":\""<<escape_json(property(mpv,base+"type"))<<"\",\"title\":\""<<escape_json(property(mpv,base+"title"))<<"\",\"language\":\""<<escape_json(property(mpv,base+"lang"))<<"\",\"selected\":"<<(property_bool(mpv,base+"selected")?"true":"false")<<"}";}out<<"]";return out.str();}

bool accept_generation(const std::string& request,bool loading,std::string& error){
  const auto generation=json_number(request,"sessionGeneration");if(!generation)return true;
  if(!std::isfinite(*generation)||*generation<0||*generation>9007199254740991.0||std::floor(*generation)!=*generation){error="Invalid session generation";return false;}
  const auto next=static_cast<std::uint64_t>(*generation);
  if(next<g_authoritativeGeneration||(loading&&next==g_authoritativeGeneration&&g_authorityStopped)){error="PLAYBACK_SUPERSEDED: native session changed or stopped";return false;}
  const auto loadGeneration=loading?json_number(request,"generation"):std::optional<double>{};
  if(loadGeneration&&(!std::isfinite(*loadGeneration)||*loadGeneration<0||*loadGeneration>9007199254740991.0||std::floor(*loadGeneration)!=*loadGeneration)){error="Invalid load generation";return false;}
  if(loading&&next==g_authoritativeGeneration&&loadGeneration&&*loadGeneration<static_cast<double>(g_loadGeneration)){error="PLAYBACK_SUPERSEDED: native load changed";return false;}
  if(next>g_authoritativeGeneration){g_authoritativeGeneration=next;g_loadGeneration=0;g_authorityStopped=false;g_desiredPaused=false;g_pauseRevision=0;}
  if(loadGeneration)g_loadGeneration=static_cast<std::uint64_t>(*loadGeneration);
  return true;
}
std::string handle_command(MpvLoader& mpv,const std::string& id,const std::string& request,std::string& error){const auto command=json_string(request,"command").value_or("");if(command=="pause"){const auto revision=json_number(request,"pauseRevision").value_or(static_cast<double>(g_pauseRevision+1));if(!std::isfinite(revision)||revision<static_cast<double>(g_pauseRevision)||revision>9007199254740991.0||std::floor(revision)!=revision)return fail(id,"PLAYBACK_SUPERSEDED: pause revision changed");const bool paused=json_bool(request,"value").value_or(true);if(!mpv.setProperty("pause",paused?"yes":"no",error))return fail(id,error);g_pauseRevision=static_cast<std::uint64_t>(revision);g_desiredPaused=paused;return ok(id);}if(command=="seek"){const auto expected=json_string(request,"loadId");if(!expected||*expected!=mpv.loadState().loadId)return fail(id,"PLAYBACK_SUPERSEDED: seek load changed");if(!mpv.command({"seek",number_string(json_number(request,"value").value_or(0)),json_bool(request,"absolute").value_or(false)?"absolute+exact":"relative+exact"},error))return fail(id,error);return result(id,"{\"ok\":true,\"seekRevision\":"+std::to_string(++g_seekRevision)+"}");}if(command=="volume")return mpv.setProperty("volume",number_string(json_number(request,"value").value_or(100)),error)?ok(id):fail(id,error);if(command=="mute")return mpv.setProperty("mute",json_bool(request,"value").value_or(true)?"yes":"no",error)?ok(id):fail(id,error);if(command=="speed")return mpv.setProperty("speed",number_string(json_number(request,"value").value_or(1)),error)?ok(id):fail(id,error);if(command=="hwdec")return mpv.setProperty("hwdec",json_string(request,"value").value_or("auto-safe"),error)?ok(id):fail(id,error);if(command=="stop"){if(!mpv.command({"stop"},error))return fail(id,error);g_authorityStopped=true;return ok(id);}if(command=="subtitle-add"){const auto value=json_string(request,"value");return value&&mpv.command({"sub-add",*value,"select"},error)?ok(id):fail(id,value?error:"Missing subtitle path");}if(command=="audio-track")return mpv.setProperty("aid",json_string(request,"value").value_or("auto"),error)?ok(id):fail(id,error);if(command=="subtitle-track")return mpv.setProperty("sid",json_string(request,"value").value_or("auto"),error)?ok(id):fail(id,error);if(command=="subtitle-delay")return mpv.setProperty("sub-delay",number_string(json_number(request,"value").value_or(0)),error)?ok(id):fail(id,error);if(command=="audio-delay")return mpv.setProperty("audio-delay",number_string(json_number(request,"value").value_or(0)),error)?ok(id):fail(id,error);if(command=="aspect-ratio")return mpv.setProperty("video-aspect-override",json_string(request,"value").value_or("no"),error)?ok(id):fail(id,error);if(command=="pip")return(json_bool(request,"value").value_or(false)?enter_pip(mpv,error):exit_pip(mpv,error))?ok(id):fail(id,error);if(command=="fullscreen")return(json_bool(request,"value").value_or(false)?enter_fullscreen(mpv,error):exit_fullscreen(mpv,error))?ok(id):fail(id,error);if(command=="screenshot"){const auto file=json_string(request,"value");return file&&mpv.command({"screenshot-to-file",*file,"subtitles"},error)?ok(id):fail(id,file?error:"Missing screenshot path");}if(command=="osd-text"){const auto text=json_string(request,"value");const double rawDur=json_number(request,"durationMs").value_or(2500.0);const int duration=std::max(250,std::min(10000,std::isfinite(rawDur)?static_cast<int>(std::lround(std::clamp(rawDur,250.0,10000.0))):2500));return text&&mpv.command({"show-text",*text,std::to_string(duration)},error)?ok(id):fail(id,text?error:"Missing OSD text");}if(command=="window-sync"){const bool synced=sync_window(mpv,request,error);return with_surface_trace(synced?ok(id):fail(id,error));}return fail(id,"Unsupported player command");}
} // namespace

int wmain(int argc,wchar_t** argv){SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);std::wstring pipeName;bool testNullAudio=false;for(int i=1;i+1<argc;++i){const std::wstring arg=argv[i];if(arg==L"--pipe")pipeName=argv[i+1];else if(arg==L"--parent-pid"){try{g_parentPid=static_cast<DWORD>(std::stoul(argv[i+1]));}catch(...){g_parentPid=0;}}else if(arg==L"--parent-hwnd"){try{const auto value=static_cast<std::uintptr_t>(std::stoull(argv[i+1]));g_parentWindow=reinterpret_cast<HWND>(value);}catch(...){g_parentWindow=nullptr;}}else if(arg==L"--test-audio-output")testNullAudio=std::wstring(argv[i+1])==L"null";}if(pipeName.empty()){std::wcerr<<L"Missing --pipe"<<std::endl;return 2;}const auto dllPath=std::filesystem::path(argv[0]).parent_path()/L"libmpv-2.dll";MpvLoader mpv(reconcile_video_window);std::string initError;const bool ready=mpv.initialize(dllPath,initError,testNullAudio);if(ready)park_player_window();std::mutex loadMutex;std::string activeProfile;const auto defaultCacheSecs=ready?property(mpv,"cache-secs","3600"):"3600";const auto defaultCacheDonation=ready?property(mpv,"demuxer-donate-buffer","yes"):"yes";g_sharedState.openForPipe(pipeName);NamedPipeServer server(pipeName,[&](const std::string& request){const std::string id=json_string(request,"id").value_or("unknown"),method=json_string(request,"method").value_or("");if(method=="player.ping")return ready?ok(id):fail(id,initError);if(!ready)return fail(id,initError);std::string error;g_surfaceTrace={SurfaceClock::now()};std::lock_guard<std::mutex> loadLock(loadMutex);g_surfaceTrace.commandLockMs=surface_elapsed_ms(g_surfaceTrace.received);if(method=="player.load"){if(!accept_generation(request,true,error))return fail(id,error);const auto revision=json_number(request,"pauseRevision").value_or(0);if(!std::isfinite(revision)||revision<0||revision>9007199254740991.0||std::floor(revision)!=revision)return fail(id,"Invalid pause revision");if(revision>=static_cast<double>(g_pauseRevision)){g_desiredPaused=json_bool(request,"paused").value_or(false);g_pauseRevision=static_cast<std::uint64_t>(revision);}if(!mpv.setProperty("pause",g_desiredPaused?"yes":"no",error))return fail(id,error);const auto url=json_string(request,"url");if(!url)return fail(id,"Missing playback URL");const auto profile=json_string(request,"profile").value_or("vod");if(profile!=activeProfile){const bool live=profile=="live";g_liveProfile.store(live);if(!live)disable_live_fullscreen_keys(mpv);if(!mpv.setProperty("keep-open","no",error)||!mpv.setProperty("demuxer-readahead-secs",live?"3":"20",error)||!mpv.setProperty("cache-secs",live?"12":defaultCacheSecs,error)||!mpv.setProperty("demuxer-donate-buffer",live?"no":defaultCacheDonation,error)||!mpv.setProperty("demuxer-max-bytes",live?"134217728":"536870912",error)||!mpv.setProperty("cache-pause",live?"no":"yes",error)||!mpv.setProperty("cache-pause-wait",live?"1":"2",error))return fail(id,error);activeProfile=profile;}std::string loadId;if(!mpv.startLoad(*url,json_string(request,"headerFields").value_or(""),loadId,error))return fail(id,error);g_sampleSeq=0;g_seekRevision=0;return result(id,"{\"ok\":true,\"accepted\":true,\"hostEpoch\":\""+g_hostEpoch+"\",\"loadId\":\""+escape_json(loadId)+"\"}");}if(method=="player.query"){const auto query=json_string(request,"query").value_or("");if(query=="load-status"){const auto state=mpv.loadState();std::ostringstream payload;payload<<"{\"loadId\":\""<<escape_json(state.loadId)<<"\",\"status\":\""<<escape_json(state.status)<<"\"";if(!state.error.empty())payload<<",\"error\":\""<<escape_json(state.error)<<"\"";payload<<"}";return result(id,payload.str());}if(query=="stats")return result(id,stats_json(mpv));if(query=="tracks")return result(id,tracks_json(mpv));return fail(id,"Unsupported player query");}if(method=="player.command"){const auto expected=json_string(request,"loadId");if(expected&&!expected->empty()&&*expected!=mpv.loadState().loadId)return fail(id,"PLAYBACK_SUPERSEDED: command load changed");if(!accept_generation(request,false,error))return fail(id,error);return handle_command(mpv,id,request,error);}return fail(id,"Unsupported player method");},g_parentPid);return server.run();}
