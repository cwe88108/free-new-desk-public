// Length-prefixed UTF-8 stdin. Credentials are never command-line arguments.
#include <windows.h>
#include <winnetwk.h>
#include <iostream>
#include <string>
#include <vector>
#include <cstdint>
#include <algorithm>
#include <cwctype>
#include <fcntl.h>
#include <io.h>

struct SecretWiper {
  std::wstring& value;
  ~SecretWiper() {
    if (!value.empty()) SecureZeroMemory(value.data(), value.size() * sizeof(wchar_t));
  }
};
struct ByteWiper {
  std::string& value;
  ~ByteWiper() {
    if (!value.empty()) SecureZeroMemory(value.data(), value.size());
  }
};

static std::wstring readField() {
  std::uint32_t n = 0;
  std::cin.read(reinterpret_cast<char*>(&n), 4);
  if (!std::cin || n > 16384) throw 1;
  if (n == 0) return L"";
  std::string bytes(n, '\0');
  ByteWiper wipeBytes{bytes};
  std::cin.read(bytes.data(), n);
  if (!std::cin) throw 1;
  int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), static_cast<int>(n), nullptr, 0);
  if (count <= 0) throw 1;
  std::wstring value(count, L'\0');
  MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), static_cast<int>(n), value.data(), count);
  if (value.find(L'\0') != std::wstring::npos) throw 1;
  return value;
}

static std::wstring toLowerW(std::wstring s) {
  for (auto& ch : s) ch = static_cast<wchar_t>(std::towlower(ch));
  return s;
}

// Strict UNC validation: \\<host>\<share>[\subpath], rejecting \\?\ , \\.\ , '..', empty segments, control chars.
static bool parseStrictUncHost(const std::wstring& share, std::wstring& outHostLower) {
  if (share.size() < 5 || share[0] != L'\\' || share[1] != L'\\') return false;
  for (wchar_t ch : share) {
    if (ch < 0x20 || ch == L'/') return false;
  }
  const size_t sep = share.find(L'\\', 2);
  if (sep == std::wstring::npos || sep == 2) return false;
  const std::wstring host = share.substr(2, sep - 2);
  if (host.empty() || host == L"." || host == L"?" || host == L".." || host.find(L':') != std::wstring::npos) {
    return false;
  }
  const std::wstring rest = share.substr(sep + 1);
  if (rest.empty()) return false;
  size_t pos = 0;
  while (pos < rest.size()) {
    size_t next = rest.find(L'\\', pos);
    const std::wstring seg = (next == std::wstring::npos) ? rest.substr(pos) : rest.substr(pos, next - pos);
    if (seg.empty() || seg == L"." || seg == L"..") return false;
    if (next == std::wstring::npos) break;
    pos = next + 1;
  }
  outHostLower = toLowerW(host);
  return true;
}

static std::string escaped(const std::wstring& value) {
  if (value.empty()) return "";
  int n = WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), nullptr, 0, nullptr, nullptr);
  if (n <= 0) return "";
  std::string bytes(n, '\0'), out;
  WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), bytes.data(), n, nullptr, nullptr);
  for (unsigned char c : bytes) {
    if (c == '\\' || c == '"') out += '\\';
    if (c < 32) out += ' ';
    else out += static_cast<char>(c);
  }
  return out;
}

static std::vector<std::wstring> connections(DWORD& error, const std::wstring& targetHostLower, bool& complete) {
  HANDLE handle = nullptr;
  std::vector<std::wstring> result;
  complete = false;
  error = WNetOpenEnumW(RESOURCE_CONNECTED, RESOURCETYPE_DISK, 0, nullptr, &handle);
  if (error != NO_ERROR) return result;
  std::vector<BYTE> buffer(65536);
  for (;;) {
    DWORD count = 0xffffffff;
    DWORD size = static_cast<DWORD>(buffer.size());
    DWORD code = WNetEnumResourceW(handle, &count, buffer.data(), &size);
    if (code == ERROR_NO_MORE_ITEMS) {
      complete = true;
      break;
    }
    if (code == ERROR_MORE_DATA && size <= 1024 * 1024) {
      buffer.resize(size);
      continue;
    }
    if (code != NO_ERROR) {
      error = code;
      break;
    }
    auto rows = reinterpret_cast<NETRESOURCEW*>(buffer.data());
    for (DWORD i = 0; i < count; ++i) {
      if (!rows[i].lpRemoteName) continue;
      std::wstring name = rows[i].lpRemoteName;
      std::wstring rowHost;
      if (!parseStrictUncHost(name, rowHost)) continue;
      if (!targetHostLower.empty() && rowHost != targetHostLower) continue;
      if (std::find(result.begin(), result.end(), name) == result.end()) result.push_back(name);
    }
  }
  WNetCloseEnum(handle);
  return result;
}

int main() {
  _setmode(_fileno(stdin), _O_BINARY);
  try {
    auto action = readField(), share = readField(), username = readField(), password = readField();
    SecretWiper wipePassword{password};
    SecretWiper wipeUsername{username};
    DWORD code = ERROR_INVALID_PARAMETER;
    std::wstring targetHostLower;
    if (!parseStrictUncHost(share, targetHostLower)) throw 1;
    if (action == L"list") {
      DWORD enumerationError = 0;
      bool complete = false;
      const auto rows = connections(enumerationError, targetHostLower, complete);
      std::cout << "{\"errorCode\":" << enumerationError << ",\"shares\":[";
      for (size_t i = 0; i < rows.size(); ++i) {
        if (i) std::cout << ',';
        std::cout << '"' << escaped(rows[i]) << '"';
      }
      std::cout << "],\"complete\":" << (complete ? "true" : "false") << "}";
      return 0;
    }
    if (action == L"disconnect") code = WNetCancelConnection2W(share.c_str(), 0, FALSE);
    if (action == L"connect") {
      NETRESOURCEW resource{};
      resource.dwType = RESOURCETYPE_DISK;
      resource.lpRemoteName = share.data();
      code = WNetAddConnection2W(&resource, username.empty() ? nullptr : password.c_str(),
                                 username.empty() ? nullptr : username.c_str(), 0);
    }
    std::cout << "{\"errorCode\":" << code << "}";
    return 0;
  } catch (...) {
    std::cout << "{\"errorCode\":87}";
    return 1;
  }
}
