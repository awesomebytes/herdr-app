#pragma once
#include "include/cef_app.h"
#include "include/cef_auth_callback.h"

void prepare_platform(int argc, char** argv);
void configure_platform(CefSettings& settings);
void request_credentials(const std::string& host,
                         CefRefPtr<CefAuthCallback> callback);
