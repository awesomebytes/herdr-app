//! The controller is retained by a mod copy. Building an element never
//! navigates or allocates a browser, even during a headless mod check.
use crate::{
    ArgumentDescriptor as Arg, ArgumentSchema as Schema, ComponentArgument as Input,
    ComponentCallback, ComponentCallbackArgument as Out, ComponentDataValue as Data,
    ComponentDescriptor, ComponentMaterializer, ComponentPayload, ComponentRegistry,
    ConstructorDescriptor, FrozenComponentRegistry, MaterializeRequest, StateDescriptor,
    StateMethodDescriptor,
};
use anyhow::{Result, ensure};
use gpui::{prelude::*, *};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

mod local;
#[cfg(target_os = "macos")]
mod mac;

trait Backend {
    fn send(&self, command: Value);
    fn native(&self) -> NativeView;
}
struct Event(String, String);

struct Options {
    data: PathBuf,
    profile: String,
    root: Option<PathBuf>,
    initial: String,
}
fn address(input: &str) -> Result<String> {
    let url = url::Url::parse(input)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Expected an HTTP(S) address without credentials"
    );
    Ok(url.into())
}
fn string(arg: &Input) -> String {
    match arg {
        Input::String(s) => s.clone(),
        Input::Optional(Some(v)) => string(v),
        _ => String::new(),
    }
}

/// Catalog shared by the host, CLI checker and API lock.
pub fn registry(data: PathBuf) -> FrozenComponentRegistry {
    let mut registry = ComponentRegistry::new(
        crate::COMPONENT_REGISTRY_API_VERSION,
        crate::DEFAULT_COMPONENT_MODULE,
    )
    .unwrap();
    let state = StateDescriptor::new(
        "WebViewState",
        "WebViewState",
        vec![
            Arg::new("url", Schema::String),
            Arg::new("profile", Schema::Optional(Box::new(Schema::String))),
            Arg::new("root", Schema::Optional(Box::new(Schema::String))),
        ],
        move |args, _, cx| {
            let initial = string(&args[0]);
            let profile = args.get(1).map(string).unwrap_or_default();
            let root = args
                .get(2)
                .map(string)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            if profile.len() > 64
                || !profile
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("Use up to 64 letters, digits, - or _ for the browser profile".into());
            }
            if root.is_none() {
                address(&initial).map_err(|e| e.to_string())?;
            }
            let options = Options {
                initial,
                profile,
                root,
                data: data.clone(),
            };
            Ok(Box::new(cx.new(|_| Page::new(options))))
        },
    );
    let state = state.with_documentation(
        "Retain in init(). Omit profile for private browsing. With a root, url is a relative path (empty opens index.html).",
    );
    let methods = [
        ("navigate", "(url: string): void"),
        ("back", "(): void"),
        ("forward", "(): void"),
        ("reload", "(): void"),
        ("stop", "(): void"),
        ("zoom", "(factor: number): void"),
        ("find", "(text: string, forward?: boolean): void"),
        ("closePopup", "(): void"),
    ]
    .into_iter()
    .map(|(op, sig)| {
        StateMethodDescriptor::new::<Entity<Page>>(op, sig, move |page, args, _, cx| {
            page.update(cx, |page, _| -> Result<()> {
                let cmd = match (op, args) {
                    ("navigate", [Data::String(url)]) => json!([op, page.resolve(url)?]),
                    ("zoom", [Data::Number(scale)]) if (0.25..=5.).contains(scale) => {
                        page.zoom = Some(*scale);
                        json!([op, scale])
                    }
                    ("find", [Data::String(query)]) => json!([op, query, true]),
                    ("find", [Data::String(query), Data::Boolean(forward)]) => {
                        json!([op, query, forward])
                    }
                    ("navigate" | "zoom" | "find", _) => anyhow::bail!("Invalid webview arguments"),
                    (_, []) => json!([op]),
                    _ => anyhow::bail!("Unexpected webview argument"),
                };
                if !cfg!(target_os = "macos") {
                    return Ok(());
                } else if page.backend.is_none() {
                    page.pending.push(cmd)
                } else {
                    page.send(cmd)
                }
                Ok(())
            })?;
            Ok(Data::Null)
        })
    })
    .collect();
    let state = state.with_methods(methods);
    registry.register_state(state).unwrap();
    let callback = Schema::Callback(
        "(url: string, title: string, loading: boolean, canGoBack: boolean, canGoForward: boolean, error: string, popup: boolean, cx: Context) => void",
    );
    let widget = ComponentDescriptor::new("WebView", Arc::new(Widget))
        .with_documentation("A live browser. Create once per controller per window. Receives navigation, title, history, loading, error and popup changes.");
    let constructor = ConstructorDescriptor::new(
        "webview",
        vec![
            Arg::new("state", Schema::Entity("WebViewState")),
            Arg::new("onChange", Schema::Optional(Box::new(callback))),
        ],
        |args| Ok(ComponentPayload::new(args.to_vec())),
    );
    registry
        .register(widget.with_constructors(vec![constructor]))
        .unwrap();
    registry.freeze().unwrap()
}

struct Widget;
impl ComponentMaterializer for Widget {
    fn materialize(&self, mut request: MaterializeRequest<'_>) -> Result<AnyElement> {
        let args = request.payload().downcast_ref::<Vec<Input>>().unwrap();
        let page = request.with_state::<Entity<Page>, _>(&args[0], Clone::clone)?;
        let callback = match args.get(1) {
            Some(Input::Optional(Some(arg))) => Some(request.resolve_callback(arg)?),
            _ => None,
        };
        request.with_window_app(|_, cx| {
            page.update(cx, |s, _| s.callback = callback);
            Ok(())
        })?;
        request.finish(div().size_full().overflow_hidden().child(page))
    }
}

#[derive(Default)]
struct Navigation {
    url: String,
    title: String,
    loading: bool,
    back: bool,
    forward: bool,
    error: String,
    popup: bool,
}

struct Page {
    options: Options,
    local: Option<local::Local>,
    backend: Option<Box<dyn Backend>>,
    pending: Vec<Value>,
    callback: Option<ComponentCallback>,
    nav: Navigation,
    status: String,
    failed: bool,
    generation: u64,
    zoom: Option<f64>,
}
impl Page {
    fn new(options: Options) -> Self {
        Self {
            options,
            local: None,
            backend: None,
            pending: vec![],
            callback: None,
            nav: Navigation::default(),
            status: String::new(),
            failed: false,
            generation: 0,
            zoom: None,
        }
    }
    fn resolve(&self, url: &str) -> Result<String> {
        if let Some(root) = &self.local
            && !url.starts_with("https://")
            && !url.starts_with("http://")
        {
            return root.resolve(url);
        }
        address(url)
    }
    fn send(&self, cmd: Value) {
        if let Some(backend) = &self.backend {
            backend.send(cmd)
        }
    }
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        if let Some(root) = &self.options.root
            && self.local.is_none()
        {
            self.local = Some(local::Local::start(root)?);
        }
        let url = self.resolve(&self.options.initial)?;
        // WebKit delegates run on this thread and send metadata only.
        let (tx, rx) = async_channel::unbounded();
        self.backend = Some(open(&self.options, &url, tx, window, cx)?);
        for cmd in std::mem::take(&mut self.pending) {
            self.send(cmd);
        }
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let active = cx
                    .update(|window, cx| {
                        let Some(view) = this.upgrade() else {
                            return false;
                        };
                        view.update(cx, |page, cx| {
                            if page.generation != generation {
                                return false;
                            }
                            page.event(event, window, cx);
                            !page.failed
                        })
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    fn event(&mut self, Event(kind, text): Event, window: &mut Window, cx: &mut Context<Self>) {
        match kind.as_str() {
            "url" => self.nav.url = text,
            "title" => self.nav.title = text,
            "depth" => self.nav.popup = text != "0",
            "load" => {
                let flags = text.parse::<u8>().unwrap_or_default();
                self.nav.loading = flags & 1 != 0;
                self.nav.back = flags & 2 != 0;
                self.nav.forward = flags & 4 != 0;
                if self.nav.loading {
                    self.nav.error.clear();
                } else if let Some(scale) = self.zoom {
                    self.send(json!(["zoom", scale]));
                }
            }
            "error" => self.nav.error = text,
            "failure" => {
                self.failed = true;
                self.status = text.clone();
                self.nav.error = text;
                self.backend = None;
                self.nav.loading = false;
            }
            _ => return,
        }
        if let Some(callback) = self.callback.clone() {
            let nav = &self.nav;
            let args = [
                Out::String(nav.url.clone()),
                Out::String(nav.title.clone()),
                Out::Boolean(nav.loading),
                Out::Boolean(nav.back),
                Out::Boolean(nav.forward),
                Out::String(nav.error.clone()),
                Out::Boolean(nav.popup),
            ];
            window.defer(cx, move |window, cx| {
                callback.invoke_and_report_with("webview onChange", &args, window, cx);
            });
        }
        cx.notify()
    }
}

const UNAVAILABLE: &str =
    "Web views are not available on this platform. This build supports macOS only.";

fn open(
    options: &Options,
    url: &str,
    events: async_channel::Sender<Event>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Box<dyn Backend>> {
    #[cfg(target_os = "macos")]
    {
        mac::start(options, url, events, window, cx)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (&options.profile, &options.data, url, events, window, cx);
        anyhow::bail!(UNAVAILABLE)
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cfg!(target_os = "macos") {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(UNAVAILABLE)
                .into_any_element();
        }
        if !self.failed
            && self.backend.is_none()
            && let Err(e) = self.start(window, cx)
        {
            self.failed = true;
            self.status = e.to_string();
        }
        let panel = div().size_full().relative().overflow_hidden();
        if self.failed {
            return panel
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(self.status.clone())
                .child(
                    div()
                        .id("retry")
                        .cursor_pointer()
                        .p_2()
                        .bg(rgb(0x365490))
                        .text_color(white())
                        .child("Retry")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.failed = false;
                            s.generation += 1;
                            if !s.nav.popup
                                && let Ok(url) = address(&s.nav.url)
                            {
                                s.options.initial = url;
                            }
                            s.nav = Navigation::default();
                            s.status = "Starting browser…".into();
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        if let Some(backend) = &self.backend {
            return panel.child(backend.native()).into_any_element();
        }
        panel.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::address;
    #[cfg(not(target_os = "macos"))]
    use super::{Options, Page, TestAppContext, VisualTestContext};

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn unsupported_platform_does_not_start_a_local_server(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (page, cx) = cx.add_window_view(|_, _| {
            Page::new(Options {
                initial: "index.html".into(),
                profile: String::new(),
                data: root.path().into(),
                root: Some(root.path().into()),
            })
        });
        let cx: &mut VisualTestContext = cx;
        cx.update(|window, cx| {
            _ = window.draw(cx);
            let page = page.read(cx);
            assert!(page.local.is_none() && page.backend.is_none());
            assert!(!page.failed);
        });
    }

    #[test]
    fn restrict_navigation_to_web_origins() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            "https://user:pwd@example.org/",
            "../index.html",
        ] {
            assert!(address(url).is_err());
        }
        assert_eq!(
            address("http://localhost:3000").unwrap(),
            "http://localhost:3000/"
        );
    }
}
