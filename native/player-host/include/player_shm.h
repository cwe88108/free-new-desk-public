#pragma once
#include <windows.h>
#include <sddl.h>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

constexpr std::uint32_t FND_PLAYER_SHM_MAGIC = 0x464E4453u; // "FNDS"
constexpr std::uint32_t FND_PLAYER_SHM_VERSION = 1u;

struct alignas(64) PlayerSharedState {
  std::uint32_t magic;
  std::uint32_t version;
  std::atomic<std::uint64_t> seq; // even = stable, odd = writer active (SeqLock)
  std::uint32_t hostPid;
  std::uint32_t flags; // bit0=paused bit1=muted bit2=pausedForCache bit3=fullscreen bit4=pip bit5=sampleValid bit6=samplePositionStable
  std::uint64_t sampleSeq;
  std::uint64_t updatedTickMs;
  double position;
  double duration;
  double volume;
  double speed;
  double cacheDuration;
  double width;
  double height;
  double fps;
  double videoBitrate;
  double audioBitrate;
  std::int64_t cacheBytes;
  std::int64_t cacheTotalBytes;
  char loadId[96];
  char loadStatus[24];
  char hwdec[32];
  char videoFormat[32];
  char audioFormat[32];
};

static_assert(sizeof(PlayerSharedState) <= 4096, "PlayerSharedState must fit in one 4 KiB page");

class PlayerSharedMemory {
 public:
  PlayerSharedMemory() = default;
  ~PlayerSharedMemory() { close(); }
  PlayerSharedMemory(const PlayerSharedMemory&) = delete;
  PlayerSharedMemory& operator=(const PlayerSharedMemory&) = delete;

  bool openForPipe(const std::wstring& pipeName) {
    close();
    std::wstring leaf = pipeName;
    const auto slash = leaf.find_last_of(L"\\/");
    if (slash != std::wstring::npos) leaf = leaf.substr(slash + 1);
    std::wstring safeLeaf;
    safeLeaf.reserve(leaf.size());
    for (wchar_t ch : leaf) {
      if ((ch >= L'a' && ch <= L'z') || (ch >= L'A' && ch <= L'Z') || (ch >= L'0' && ch <= L'9') || ch == L'-' || ch == L'_') {
        safeLeaf.push_back(ch);
      }
    }
    if (safeLeaf.empty()) safeLeaf = std::to_wstring(GetCurrentProcessId());
    name_ = L"Local\\fnd-player-shm-" + safeLeaf;

    PSECURITY_DESCRIPTOR descriptor = currentUserSecurity();
    if (!descriptor) return false;
    SECURITY_ATTRIBUTES sa{sizeof(SECURITY_ATTRIBUTES), descriptor, FALSE};
    SetLastError(ERROR_SUCCESS);
    mapping_ = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, 4096, name_.c_str());
    const DWORD createErr = GetLastError();
    LocalFree(descriptor);
    if (!mapping_) return false;
    if (createErr == ERROR_ALREADY_EXISTS) {
      CloseHandle(mapping_);
      mapping_ = nullptr;
      return false;
    }

    view_ = static_cast<PlayerSharedState*>(MapViewOfFile(mapping_, FILE_MAP_ALL_ACCESS, 0, 0, 4096));
    if (!view_) {
      CloseHandle(mapping_);
      mapping_ = nullptr;
      return false;
    }
    std::memset(static_cast<void*>(view_), 0, sizeof(PlayerSharedState));
    view_->magic = FND_PLAYER_SHM_MAGIC;
    view_->version = FND_PLAYER_SHM_VERSION;
    view_->hostPid = GetCurrentProcessId();
    view_->seq.store(0, std::memory_order_release);
    return true;
  }

  void publish(
      std::uint64_t sampleSeq,
      double position,
      double duration,
      double volume,
      double speed,
      double cacheDuration,
      std::int64_t cacheBytes,
      std::int64_t cacheTotalBytes,
      double width,
      double height,
      double fps,
      double videoBitrate,
      double audioBitrate,
      std::uint32_t flags,
      const std::string& loadId,
      const std::string& loadStatus,
      const std::string& hwdec,
      const std::string& videoFormat,
      const std::string& audioFormat) {
    if (!view_) return;
    const std::uint64_t current = view_->seq.load(std::memory_order_relaxed);
    view_->seq.store(current + 1, std::memory_order_relaxed);
    std::atomic_thread_fence(std::memory_order_release);
    view_->flags = flags;
    view_->sampleSeq = sampleSeq;
    view_->updatedTickMs = GetTickCount64();
    view_->position = position;
    view_->duration = duration;
    view_->volume = volume;
    view_->speed = speed;
    view_->cacheDuration = cacheDuration;
    view_->cacheBytes = cacheBytes;
    view_->cacheTotalBytes = cacheTotalBytes;
    view_->width = width;
    view_->height = height;
    view_->fps = fps;
    view_->videoBitrate = videoBitrate;
    view_->audioBitrate = audioBitrate;
    copyString(view_->loadId, sizeof(view_->loadId), loadId);
    copyString(view_->loadStatus, sizeof(view_->loadStatus), loadStatus);
    copyString(view_->hwdec, sizeof(view_->hwdec), hwdec);
    copyString(view_->videoFormat, sizeof(view_->videoFormat), videoFormat);
    copyString(view_->audioFormat, sizeof(view_->audioFormat), audioFormat);
    view_->seq.store(current + 2, std::memory_order_release);
  }

  void close() {
    if (view_) {
      UnmapViewOfFile(view_);
      view_ = nullptr;
    }
    if (mapping_) {
      CloseHandle(mapping_);
      mapping_ = nullptr;
    }
  }

 private:
  static void copyString(char* dst, std::size_t cap, const std::string& src) {
    if (cap == 0) return;
    const std::size_t n = src.size() < cap - 1 ? src.size() : cap - 1;
    if (n > 0) std::memcpy(dst, src.data(), n);
    dst[n] = '\0';
  }

  static PSECURITY_DESCRIPTOR currentUserSecurity() {
    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return nullptr;
    DWORD size = 0;
    GetTokenInformation(token, TokenUser, nullptr, 0, &size);
    std::vector<unsigned char> user(size);
    const BOOL found = GetTokenInformation(token, TokenUser, user.data(), size, &size);
    CloseHandle(token);
    if (!found) return nullptr;
    LPWSTR sid = nullptr;
    if (!ConvertSidToStringSidW(reinterpret_cast<TOKEN_USER*>(user.data())->User.Sid, &sid)) return nullptr;
    const std::wstring dacl = L"D:P(A;;GA;;;" + std::wstring(sid) + L")S:(ML;;NW;;;ME)";
    LocalFree(sid);
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(dacl.c_str(), SDDL_REVISION_1, &descriptor, nullptr)) return nullptr;
    return descriptor;
  }

  std::wstring name_;
  HANDLE mapping_ = nullptr;
  PlayerSharedState* view_ = nullptr;
};
