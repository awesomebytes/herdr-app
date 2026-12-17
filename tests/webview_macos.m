// Exercise the delegate used by the mod, including delivery over the C bridge.
#import "../crates/herdr-shell/src/webview/webkit.m"
#include <stdio.h>
#include <string.h>

static bool receivedTitle;
static bool failed;

static void receive(const void *context, const char *kind, const char *value) {
  if (!strcmp(kind, "title") && !strcmp(value, "Herdr local page")) {
    printf("WKWebView title: %s\n", value);
    receivedTitle = true;
  } else if (!strcmp(kind, "error") || !strcmp(kind, "failure")) {
    fprintf(stderr, "WKWebView %s: %s\n", kind, value);
    failed = true;
  }
}

int main(void) {
  @autoreleasepool {
    [NSApplication sharedApplication];
    [NSApp finishLaunching];
    void *browser = herdr_wk_create("", NULL, receive);
    if (!browser || !herdr_wk_view(browser))
      return 1;
    herdr_wk_command(browser, "[\"navigate\",\"data:text/html,"
                              "%3Ctitle%3EHerdr%20local%20page%3C/title%3E\"]");
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:30];
    while (!receivedTitle && !failed && deadline.timeIntervalSinceNow > 0) {
      @autoreleasepool {
        [NSRunLoop.mainRunLoop
            runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
      }
    }
    herdr_wk_destroy(browser);
    if (!receivedTitle)
      fprintf(stderr, "Missing WKWebView title event\n");
    return receivedTitle && !failed ? 0 : 1;
  }
}
