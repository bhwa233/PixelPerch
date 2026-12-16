#pragma once
#include <memory>
#include <algorithm>
#include <climits>
#include <string>
#include <string_view>
#include <vector>
#include <shellscalingapi.h>
#pragma comment(lib,"shcore.lib")

inline unsigned pressDpi(POINT point){
 // 沿用托管 UnderCursor 的显示器有效 DPI，不采用目标进程自己的 DPI 感知值。
 UINT x=96,y=96;
 if(FAILED(GetDpiForMonitor(MonitorFromPoint(point,MONITOR_DEFAULTTONEAREST),MDT_EFFECTIVE_DPI,&x,&y))||!x)return 96;
 return x;
}

// 配置由服务线程构造后一次发布；按下只读取完整快照，不回调或等待托管服务。
struct PressRule {std::wstring path,windowClass;bool hasClass{},disabled{},super{},byName{};};
struct PressPolicy {
 int enabled=1,timeout=0,superButton=4,hold=400;
 bool paused=false,fullscreen=true,superFullscreen=true;
 std::vector<PressRule> rules;
};
struct PressIdentity {std::wstring path,windowClass;bool higherIntegrity=false,integrityKnown=false;};
inline PressIdentity pressIdentity(const PolicyGeometry& g,bool needPath){
 PressIdentity result;wchar_t cls[256]{};
 if(GetClassNameW(g.window,cls,256))result.windowClass=cls;
 if(needPath){
  HANDLE process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,FALSE,g.pid);
  if(process){wchar_t path[32768]{};DWORD size=32768;
   if(QueryFullProcessImageNameW(process,0,path,&size))result.path.assign(path,size);
   CloseHandle(process);
  }
 }
 return result;
}
inline bool samePrefix(const std::wstring& a,const std::wstring& b,size_t length){
 return length<=a.size()&&length<=b.size()&&
  CompareStringOrdinal(a.data(),static_cast<int>(length),b.data(),static_cast<int>(length),TRUE)==CSTR_EQUAL;
}
inline std::wstring normalizeProgramPath(std::wstring path){
 if(path.find_first_not_of(L" \t\r\n")==std::wstring::npos)return {};
 std::replace(path.begin(),path.end(),L'/',L'\\');
 if(samePrefix(path,L"\\\\?\\UNC\\",8))path=L"\\\\"+path.substr(8);
 else if(path.size()>6&&path.compare(0,4,L"\\\\?\\")==0&&path[5]==L':')path.erase(0,4);
 DWORD capacity=GetFullPathNameW(path.c_str(),0,nullptr,nullptr);
 if(!capacity)return {};
 std::wstring full(capacity,L'\0');
 DWORD length=GetFullPathNameW(path.c_str(),capacity,full.data(),nullptr);
 if(!length||length>=capacity)return {};
 full.resize(length);
 while(!full.empty()&&full.back()==L'\\')full.pop_back();
 return full;
}
inline int programMatchRank(const std::wstring& rule,const std::wstring& target){
 if(rule.empty()||target.empty())return 0;
 if(rule.size()==target.size()&&samePrefix(rule,target,rule.size()))return INT_MAX;
 auto end=rule.rfind(L'\\');
 if(end==std::wstring::npos||end==0||(end==2&&rule[1]==L':'))return 0;
 static const std::wstring windows=[]{
  wchar_t path[MAX_PATH+1]{};
  UINT length=GetWindowsDirectoryW(path,MAX_PATH+1);
  return length&&length<=MAX_PATH?normalizeProgramPath(path):std::wstring{};
 }();
 if(windows.empty()||(windows.size()<=end&&rule[windows.size()]==L'\\'&&samePrefix(rule,windows,windows.size())))return 0;
 // 同时命中的文件夹都在目标路径上，前缀越长，层级越深。
 return target.size()>end&&target[end]==L'\\'&&samePrefix(rule,target,end)?static_cast<int>(end):0;
}
inline bool pressFullscreen(const PolicyGeometry& g,const wchar_t* name){
 return g.valid&&!g.maximized&&wcscmp(name,L"Progman")!=0&&wcscmp(name,L"WorkerW")!=0
  &&g.rect.left<=g.monitor.left&&g.rect.top<=g.monitor.top&&g.rect.right>=g.monitor.right&&g.rect.bottom>=g.monitor.bottom;
}
inline bool matchesProcessName(const PressRule& rule,std::wstring_view name){
 auto equal=[](std::wstring_view a,std::wstring_view b){
  return a.size()==b.size()&&CompareStringOrdinal(a.data(),static_cast<int>(a.size()),b.data(),static_cast<int>(b.size()),TRUE)==CSTR_EQUAL;
 };
 return equal(rule.path,name)||(rule.super&&name.size()>4&&equal(name.substr(name.size()-4),L".exe")
  &&equal(rule.path,name.substr(0,name.size()-4)));
}
struct PressDecision {int enabled,superButton;};
struct PressMatches {const PressRule* gesture{};bool superDisabled{};};
inline PressMatches matchPressRules(const PressPolicy& policy,const PressIdentity& identity){
 PressMatches matches;
 int bestRank=0;
 auto name=std::wstring_view(identity.path);
 auto separator=name.find_last_of(L"\\/");
 if(separator!=std::wstring_view::npos)name.remove_prefix(separator+1);
 std::wstring target;
 bool pathReady=false;
 for(const auto& rule:policy.rules){
  if(!rule.byName&&!pathReady){target=normalizeProgramPath(identity.path);pathReady=true;}
  int rank=rule.byName?(matchesProcessName(rule,name)?1:0):programMatchRank(rule.path,target);
  if(!rank)continue;
  if(rule.super){matches.superDisabled=true;continue;}
  if(rule.hasClass&&rule.windowClass!=identity.windowClass)continue;
  if(rank>bestRank||(rank==bestRank&&rule.hasClass&&!matches.gesture->hasClass)){matches.gesture=&rule;bestRank=rank;}
 }
 return matches;
}
inline PressDecision decidePress(const PressPolicy& policy,const PolicyGeometry& g,const PressIdentity& identity){
 bool full=pressFullscreen(g,identity.windowClass.c_str());
 auto matches=matchPressRules(policy,identity);
 bool disabled=matches.gesture&&matches.gesture->disabled;
 return {policy.paused||disabled||(policy.fullscreen&&full)?0:policy.enabled,
  policy.paused||matches.superDisabled||(policy.superFullscreen&&full)?0:policy.superButton};
}
