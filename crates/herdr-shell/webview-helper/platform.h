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

#ifdef OS_LINUX
bool shared_images_available();
void disable_shared_images();
bool send_plane(int fd);
std::string read_patch(const CefAcceleratedPaintInfo&, const CefRect&);
bool share_patch(const char* pixels, size_t stride, size_t row, int height);
bool plane_copied();
#endif
