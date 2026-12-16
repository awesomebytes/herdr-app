#include "platform.h"
#include <fcntl.h>
#include <io.h>
#include <shlobj.h>
#include <wincred.h>
#include "include/cef_sandbox_win.h"

// CEF's console bootstrap supplies the sandbox for both the browser and
// subprocesses. The frame protocol requires byte-exact pipes on Windows.
CEF_BOOTSTRAP_EXPORT int RunConsoleMain(int argc,
                                        char* argv[],
                                        void* sandbox_info,
                                        cef_version_info_t*) {
  if (!sandbox_info)
    return 1;
  _setmode(_fileno(stdin), _O_BINARY);
  _setmode(_fileno(stdout), _O_BINARY);
  return run_browser(CefMainArgs(GetModuleHandleW(nullptr)), sandbox_info);
}

void configure_platform(CefSettings& settings) {
  CefString(&settings.root_cache_path) = _wgetenv(L"HERDR_CEF_PROFILE");
}

std::filesystem::path downloads() {
  PWSTR path = nullptr;
  std::filesystem::path result;
  if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_Downloads, KF_FLAG_CREATE,
                                    nullptr, &path)))
    result = path;
  CoTaskMemFree(path);
  return result;
}

void request_credentials(const std::string& host,
                         CefRefPtr<CefAuthCallback> callback) {
  auto target = CefString(host).ToWString();
  CREDUI_INFOW prompt{sizeof(prompt)};
  prompt.pszCaptionText = L"HTTP authentication";
  prompt.pszMessageText = target.c_str();
  wchar_t user[CREDUI_MAX_USERNAME_LENGTH + 1] = {};
  wchar_t password[CREDUI_MAX_PASSWORD_LENGTH + 1] = {};
  BOOL save = FALSE;
  auto result = CredUIPromptForCredentialsW(
      &prompt, target.c_str(), nullptr, 0, user, _countof(user), password,
      _countof(password), &save, CREDUI_FLAGS_GENERIC_CREDENTIALS |
                                     CREDUI_FLAGS_ALWAYS_SHOW_UI |
                                     CREDUI_FLAGS_DO_NOT_PERSIST);
  if (result == NO_ERROR)
    callback->Continue(CefString(user), CefString(password));
  else
    callback->Cancel();
  SecureZeroMemory(password, sizeof(password));
}
