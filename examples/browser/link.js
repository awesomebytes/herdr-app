import { run } from "herdr";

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
  run("tab.new", { mod: "browser", name: "Browser", props });
  return "handled";
}
