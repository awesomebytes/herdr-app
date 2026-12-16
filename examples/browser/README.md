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
