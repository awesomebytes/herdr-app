#include <string_view>
#include "include/cef_application_mac.h"
#include "include/cef_sandbox_mac.h"
#include "include/wrapper/cef_library_loader.h"
#include "platform.h"

@interface WebApplication : NSApplication <CefAppProtocol>
@property(nonatomic, assign, getter=isHandlingSendEvent) BOOL handlingSendEvent;
@end
@implementation WebApplication
- (void)sendEvent:(NSEvent *)event {
  CefScopedSendingEvent sending;
  [super sendEvent:event];
}
@end

void prepare_platform(int argc, char **argv) {
  static CefScopedSandboxContext sandbox;
  static CefScopedLibraryLoader library;
  for (int i = 1; i < argc; ++i) {
    if (std::string_view(argv[i]).starts_with("--type=")) {
      if (!sandbox.Initialize(argc, argv) || !library.LoadInHelper())
        exit(1);
      return;
    }
  }
  if (!library.LoadInMain())
    exit(1);
  [WebApplication sharedApplication];
}

void configure_platform(CefSettings &settings) {
  CefString(&settings.browser_subprocess_path) = getenv("HERDR_CEF_CHILD");
}

void request_credentials(const std::string &host,
                         CefRefPtr<CefAuthCallback> callback) {
  NSAlert *prompt = [NSAlert new];
  prompt.messageText = [NSString stringWithUTF8String:host.c_str()];
  [prompt addButtonWithTitle:@"Sign in"];
  [prompt addButtonWithTitle:@"Cancel"];
  NSTextField *user =
      [[NSTextField alloc] initWithFrame:NSMakeRect(0, 30, 260, 24)];
  NSSecureTextField *pass =
      [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0, 0, 260, 24)];
  NSView *fields = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 260, 54)];
  [fields addSubview:user];
  [fields addSubview:pass];
  prompt.accessoryView = fields;
  if ([prompt runModal] == NSAlertFirstButtonReturn)
    callback->Continue(user.stringValue.UTF8String,
                       pass.stringValue.UTF8String);
  else
    callback->Cancel();
}
