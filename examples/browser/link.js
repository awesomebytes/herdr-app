import { panes, run, shared } from "herdr";

export function handleLink({ link, source }) {
  let props;
  if (link.kind === "url" && /^https?:\/\//i.test(link.url)) {
    if (source.machine && /^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])([:/]|$)/i.test(link.url)) return "pass";
    props = { url: link.url };
  } else {
    const windows = /^[a-z]:[\\/]/i.test(link.path);
    const path = windows ? link.path.replaceAll("\\", "/") : link.path;
    if (source.machine || link.line || link.column || (!windows && !path?.startsWith("/")) ||
        !/\.html?$/i.test(path) || path.split("/").includes("..")) return "pass";
    const split = path.lastIndexOf("/");
    if (split < (windows ? 3 : 1)) return "pass";
    props = { root: path.slice(0, split), url: encodeURIComponent(path.slice(split + 1)) };
  }
  const direction = shared("browser.links");
  const tab = panes().filter(p => p.tab === source.tab);
  const terminal = tab.find(p => p.pane === source.pane && p.terminal);
  if (!terminal || (direction !== "right" && direction !== "down")) {
    run("tab.new", { mod: "browser", name: "Browser", props });
  } else {
    if (terminal.zoomed) run("pane.zoom", { pane: source.pane });
    const browsers = tab.filter(p => p.mod === "browser");
    if (browsers.length) {
      // Commands reach shown copies only. Keep URLs out of shared.json.
      const claim = browsers.length > 1 ? Math.random().toString(36) : null;
      run("browser.visit." + encodeURIComponent(JSON.stringify({ props, claim })));
    } else {
      run("pane.split", { pane: source.pane, direction, mod: "browser", props });
    }
    run("pane.focus", { pane: source.pane });
  }
  return "handled";
}
