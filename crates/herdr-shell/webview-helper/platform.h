#pragma once
#include <filesystem>
#include "include/cef_app.h"
#include "include/cef_auth_callback.h"

int run_browser(const CefMainArgs& args, void* sandbox);
#ifdef _WIN32
std::filesystem::path downloads();
#else
void prepare_platform(int argc, char** argv);
inline std::filesystem::path downloads() {
  return std::filesystem::path(getenv("HOME")) / "Downloads";
}
#endif
void configure_platform(CefSettings& settings);
void request_credentials(const std::string& host,
                         CefRefPtr<CefAuthCallback> callback);
