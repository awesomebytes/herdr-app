# Browser tab

Copy these three files (`main.js`, `link.js`, `mod.json`) to
`$HERDR_APP_HOME/mods/browser/`. Restart the app. Try

```sh
herdr-app do tab.new '{"mod":"browser","name":"Browser","props":{"url":"https://example.org/","profile":"docs"}}'
```

Set `profile` to an empty string for a private tab. HTTP(S) terminal links
use the named profile `browser`. A local HTML link opens privately with
the containing directory as its web root. Only open reports you trust with
access to files in that directory. Keep the tab open while using its local
URL in a system browser. Remote file paths and remote loopback links pass
through to other handlers. Press Enter in Find for the next match and
Shift+Enter for the previous match.

## Beside a terminal

From the terminal, choose **Open browser to the right** or **Open browser
below** in the command palette. Drag the divider to resize the page.

To route terminal links, add `"link_handlers": ["browser"]` to a personal
layout. Click **Links in tabs** in a browser toolbar to cycle through
**Links right**, **Links below** and back to tabs. The choice applies to all
browser panes and survives restart. In either split mode, Ctrl-click a link
(Cmd-click on macOS) to open it beside the terminal. Further links reuse a
browser in that tab and keep focus on the terminal. Switching between a
local report and the web starts a new page with the appropriate profile.
