# Layouts and mods

You can change the whole window, not just its colors. Layouts arrange it; mods draw the panels inside it.

Read the [layout and mod guide](../defaults/AGENTS.md). This is the same guide Herdr writes into your app home on every start, so people and agents work from one source of truth.
It covers layouts, settings, keys, overlays, mod code and the app API.

For live folder updates, `watchFolder(path)` returns an awaitable promise with
`cancel()`. Keep the promise and cancel it when the folder is no longer shown;
it resolves with `[]` and releases that call without stopping other mods' watches.

The generated `herdr.d.ts` and `gpui-kit.d.ts` beside your installed guide describe the full API for your version.

Start with Settings for fonts, colors and sounds.
For deeper changes, duplicate a shipped layout or mod from the command palette, then edit the copy.
Shipped files update on start; personal copies do not.
A mod can add its own entries to the command palette with a `palette` list in its `mod.json`.
Save to reload. Check for errors, even when the old screen still looks fine.

```sh
herdr-app check ~/.config/herdr-app/mods/my-panel
herdr-app status
```

The check loads a mod and renders it once. It does not replace looking at the result in the window.

Mods can run programs, read files and use the network. Only install code you trust.
See [security and privacy](security.md).

## Web pages

On macOS import `WebViewState` and `webview` from `gpui-component`.
Create the state in the mod's init method. Use one retained state per page.
Render `new webview(this.page, onChange)` in a block with a definite size.
The callback receives URL, title, loading, back and forward availability,
error text and whether a popup is open, in that order. Treat URLs and titles
as untrusted input. State methods include `navigate(url)`, `back()`,
`forward()`, `reload()`, `stop()`, `zoom(factor)` (0.25 to 5),
`find(text, forward?)` and `closePopup()`. A popup takes over the same
rectangle until it closes. It retains its opener.

Use `WebViewState("https://example.org/", "docs")` to share a named profile
across views and restarts. Names are case sensitive and allow 1 to 64 ASCII
letters, digits, hyphens or underscores. Only use trusted mods. Other mods
in this app can request the same profile. Empty or omitted names are private.
For local content use `WebViewState("index.html", "", "/absolute/report")`.
Each such view serves files under its root at a temporary loopback URL.
Keep the root small and free of secrets. Relative imports, styles and fetch
work. Avoid sharing the URL, which grants access until the view closes.

The native view uses WKWebView. Named profiles require macOS 14 or newer.
On Linux and Windows, the declarations are the same and the element displays
an unavailable message. No local server starts there. Offer a system browser
action for unsupported platforms and sites that restrict embedded sign-in.

[Back to Herdr](../README.md)
