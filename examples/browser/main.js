import { View, div } from "gpui-kit";
import { h_flex, v_flex, InputState, Input } from "gpui-base";
import { WebViewState, webview } from "gpui-component";
import { props } from "herdr";

export default class Browser extends View {
  init() {
    const { root, url = root ? "index.html" : "https://example.org/", profile = root ? "" : "browser" } = props() ?? {};
    this.profile = profile;
    this.page = root ? WebViewState(url, profile, root) : WebViewState(url, profile);
    this.address = InputState.new({ value: url });
    this.search = InputState.new({ placeholder: "Find" });
    this.address.on("submit", (_, cx) => this.go(cx));
    this.search.on("submit", e => this.page.find(this.search.value(), !e.shift));
    this.scale = 1;
    this.url = url;
    this.changed = (next, title, loading, back, forward, error, popup, cx) => {
      if (next && next !== this.url) {
        this.url = next;
        this.address.set_value(next);
      }
      Object.assign(this, { title, loading, back, forward, error, popup });
      cx.notify();
    };
  }

  go(cx) {
    const value = this.address.value().trim();
    if (!value) return;
    try {
      this.page.navigate(/^[a-z]+:/i.test(value) ? value : "https://" + value);
      this.error = "";
    } catch (e) {
      this.error = String(e);
    }
    cx.notify();
  }

  zoom(delta, cx) {
    this.scale = Math.min(5, Math.max(0.25, this.scale + delta));
    this.page.zoom(this.scale);
    cx.notify();
  }

  render() {
    const button = (label, action, enabled = true) => div().id(label).rounded(5).px(7).py(5)
      .opacity(enabled ? 1 : 0.45).cursor_pointer().hover(s => s.bg("#64748b44"))
      .child(label).on_click((_, cx) => { if (enabled) action(cx); });
    const input = state => Input.new(state).min_w(0).h(28).px(8).rounded(5)
      .items_center().bg("#64748b22").text_size(13);
    return v_flex().size_full().min_h(0).text_size(13)
      .child(h_flex().gap(4).p(6)
        .child(button("←", () => this.page.back(), this.back === true))
        .child(button("→", () => this.page.forward(), this.forward === true))
        .child(button(this.loading ? "Stop" : "Reload", () => this.loading ? this.page.stop() : this.page.reload()))
        .child(input(this.address).flex_1())
        .child(button("Go", cx => this.go(cx)))
        .child(button("Open in system browser", cx => cx.open_url(this.url), /^https?:\/\//i.test(this.url))))
      .child(h_flex().px(10).pb(5).gap(6)
        .child(div().font_medium().child(this.profile || "Private"))
        .child(div().flex_1().min_w(0).truncate().child(this.error || this.title || ""))
        .when(Boolean(this.popup), row => row.child(button("Close popup", () => this.page.closePopup())))
        .child(input(this.search).w(120))
        .child(button("−", cx => this.zoom(-0.25, cx)))
        .child(Math.round(this.scale * 100) + "%")
        .child(button("+", cx => this.zoom(0.25, cx))))
      .child(div().relative().flex_1().min_h(0).overflow_hidden()
        .child(new webview(this.page, this.changed).size_full()));
  }
}
