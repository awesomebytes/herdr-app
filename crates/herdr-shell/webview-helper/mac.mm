#include "platform.h"
#include "include/cef_application_mac.h"
#include "include/wrapper/cef_library_loader.h"

@interface WebApplication : NSApplication <CefAppProtocol>
@property(nonatomic, assign, getter=isHandlingSendEvent) BOOL handlingSendEvent;
@end
@implementation WebApplication
- (void)sendEvent:(NSEvent*)event {
  CefScopedSendingEvent sending;
  [super sendEvent:event];
}
@end

void prepare_platform() {
  std::string framework = std::string(getenv("HERDR_CEF_ROOT")) +
      "/Release/Chromium Embedded Framework.framework/Chromium Embedded Framework";
  if (!cef_load_library(framework.c_str())) exit(1);
  [WebApplication sharedApplication];
}

void configure_platform(CefSettings& settings) {
  CefString(&settings.framework_dir_path) = std::string(getenv("HERDR_CEF_ROOT")) +
      "/Release/Chromium Embedded Framework.framework";
  CefString(&settings.browser_subprocess_path) =
      [[[NSBundle mainBundle] executablePath] fileSystemRepresentation];
}

void request_credentials(const std::string& host, CefRefPtr<CefAuthCallback> callback) {
  NSAlert* prompt = [NSAlert new];
  prompt.messageText = [NSString stringWithUTF8String:host.c_str()];
  [prompt addButtonWithTitle:@"Sign in"];
  [prompt addButtonWithTitle:@"Cancel"];
  NSTextField* user = [[NSTextField alloc] initWithFrame:NSMakeRect(0,30,260,24)];
  NSSecureTextField* pass = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0,0,260,24)];
  NSView* fields = [[NSView alloc] initWithFrame:NSMakeRect(0,0,260,54)];
  [fields addSubview:user];
  [fields addSubview:pass];
  prompt.accessoryView = fields;
  if ([prompt runModal] == NSAlertFirstButtonReturn)
    callback->Continue(user.stringValue.UTF8String, pass.stringValue.UTF8String);
  else
    callback->Cancel();
}
