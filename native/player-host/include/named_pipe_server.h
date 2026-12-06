#pragma once
#include <functional>
#include <string>
class NamedPipeServer {
 public:
  using Handler=std::function<std::string(const std::string&)>;
  NamedPipeServer(std::wstring pipeName,Handler handler,unsigned long expectedParentPid=0);
  int run();
 private:
  std::wstring pipeName_;
  Handler handler_;
  unsigned long expectedParentPid_=0;
};
