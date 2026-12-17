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
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod cef;
mod input;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod install;
mod local;
#[cfg(target_os = "macos")]
mod mac;

trait Backend {
    fn send(&self, command: Value);
    fn native(&self) -> Option<NativeView> {
        None
    }
}
#[derive(Default)]
struct Frame {
    image: DynamicImage,
    queued: bool,
}
type SharedFrame = Arc<Mutex<Frame>>;

enum Event {
    Info(String, String),
    Paint(SharedFrame),
    Popup(Point<Pixels>, Size<DevicePixels>, SharedFrame),
}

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
        move |args, window, cx| {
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
            Ok(Box::new(cx.new(|cx| Page::new(options, window, cx))))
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
                if page.backend.is_none() {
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
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    size: Option<(i32, i32, f32)>,
    refresh: u32,
    #[cfg(target_os = "linux")]
    ticks: u8,
    status: String,
    failed: bool,
    image: Option<SharedFrame>,
    popup: Option<(Point<Pixels>, Size<DevicePixels>, SharedFrame)>,
    menu: Option<(Point<Pixels>, String)>,
    mouse: Point<Pixels>,
    wheel: input::Wheel,
    cursor: CursorStyle,
    marked: String,
    generation: u64,
    zoom: Option<f64>,
}
impl Page {
    fn new(options: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The Wayland display must outlive wgpu, including textures still
        // held by hidden pages. Entity teardown can follow platform shutdown.
        #[cfg(target_os = "linux")]
        cx.on_app_quit(|page, _| {
            page.backend = None;
            page.image = None;
            page.popup = None;
            std::future::ready(())
        })
        .detach();
        cx.observe_window_visibility(window, |page, visibility, _, cx| {
            if !visibility.is_visible() && page.size.take().is_some() {
                page.send(json!(["hide"]));
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_display(window, |_, _, cx| cx.notify())
            .detach();
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, |s, _, _| s.send(json!(["focus", true])))
            .detach();
        cx.on_blur(&focus, window, |s, _, _| {
            s.marked.clear();
            s.send(json!(["focus", false]));
        })
        .detach();
        Self {
            options,
            focus,
            local: None,
            backend: None,
            pending: vec![],
            callback: None,
            nav: Navigation::default(),
            bounds: Bounds::default(),
            size: None,
            refresh: 0,
            #[cfg(target_os = "linux")]
            ticks: 0,
            status: "Starting browser…".into(),
            failed: false,
            image: None,
            popup: None,
            menu: None,
            mouse: Point::default(),
            wheel: input::Wheel::default(),
            cursor: CursorStyle::Arrow,
            marked: String::new(),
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
        let (tx, rx) = if cfg!(target_os = "macos")
            && std::env::var("HERDR_WEBVIEW_ENGINE").as_deref() != Ok("cef")
        {
            async_channel::unbounded()
        } else {
            async_channel::bounded(5)
        };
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

    // Keep the frame source armed across a few late paints. Stop after
    // the last change so a static browser does not redraw the terminal.
    fn animate(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if self.size.is_some() {
            if self.ticks == 0 {
                self.tick(_window, _cx);
            }
            self.ticks = 8;
        }
    }

    #[cfg(target_os = "linux")]
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = this.update(cx, |page, cx| {
                if page.size.is_none()
                    || page.backend.is_none()
                    || !window.visibility().is_visible()
                {
                    page.ticks = 0;
                    return;
                }
                page.send(json!(["tick"]));
                page.ticks -= 1;
                if page.ticks > 0 {
                    if let Some(frame) = &page.image {
                        window.present_dynamic_image(&frame.lock().unwrap().image);
                    }
                    page.tick(window, cx);
                }
            });
        });
    }

    fn event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Paint(frame) => {
                self.animate(window, cx);
                let mut state = frame.lock().unwrap();
                state.queued = false;
                #[cfg(target_os = "linux")]
                if self.image.is_some()
                    && self.size.is_some()
                    && window.present_dynamic_image(&state.image)
                {
                    return;
                }
                drop(state);
                self.image = Some(frame);
                self.status.clear();
            }
            Event::Popup(position, size, frame) => {
                self.popup = Some((position, size, frame));
            }
            Event::Info(kind, text) => {
                let mut report = true;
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
                        self.image = None;
                        self.popup = None;
                        self.menu = None;
                        self.marked.clear();
                        self.nav.loading = false;
                    }
                    "status" => {
                        self.status = text;
                        report = false;
                    }
                    "cursor" => {
                        let cursor = input::cursor(&text);
                        if self.cursor == cursor {
                            return;
                        }
                        self.cursor = cursor;
                        report = false;
                    }
                    "menu" => {
                        self.menu = Some((self.mouse, text));
                        report = false;
                    }
                    "dismiss" => {
                        self.popup = None;
                        report = false;
                    }
                    _ => return,
                }
                if report && let Some(callback) = self.callback.clone() {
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
            }
        }
        cx.notify()
    }
}
fn open(
    options: &Options,
    url: &str,
    events: async_channel::Sender<Event>,
    _window: &mut Window,
    _cx: &mut App,
) -> Result<Box<dyn Backend>> {
    #[cfg(target_os = "macos")]
    if std::env::var("HERDR_WEBVIEW_ENGINE").as_deref() != Ok("cef") {
        return mac::start(options, url, events, _window, _cx);
    }
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    return Ok(Box::new(cef::Cef::start(
        options.data.clone(),
        &options.profile,
        url,
        events,
        _window,
        _cx,
    )));
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (options, url, events);
        anyhow::bail!("Web views require Linux, macOS or Windows x64")
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.failed
            && self.backend.is_none()
            && let Err(e) = self.start(window, cx)
        {
            self.failed = true;
            self.status = e.to_string();
        }
        let mut panel = div().size_full().relative().overflow_hidden();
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
                            s.size = None;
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
        if let Some(native) = self.backend.as_ref().and_then(|b| b.native()) {
            return panel.child(native).into_any_element();
        }
        // GPUI retains element state through cached paints and releases it
        // when the element leaves the scene. Tab switches therefore suspend
        // CEF without a recurring timer on every open web view.
        let page = cx.weak_entity();
        window.use_state(cx, |window, state: &mut Context<()>| {
            state
                .on_release_in(window, move |_, window, cx| {
                    let _ = page.update(cx, |page, _| {
                        if page.size.is_some() && !page.focus.is_rendered(window) {
                            page.size = None;
                            page.send(json!(["hide"]));
                        }
                    });
                })
                .detach();
        });
        let surface = |frame: SharedFrame| {
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if let Err(error) =
                        window.paint_dynamic_image(bounds, &mut frame.lock().unwrap().image)
                    {
                        tracing::warn!("web view texture: {error}");
                    }
                },
            )
        };
        if let Some(frame) = &self.image {
            panel = panel.child(surface(frame.clone()).size_full())
        } else {
            panel = panel.child(self.status.clone())
        }
        if let Some((pos, size, frame)) = &self.popup {
            panel = panel.child(
                surface(frame.clone())
                    .absolute()
                    .left(pos.x)
                    .top(pos.y)
                    .w(px(size.width.0 as f32 / window.scale_factor()))
                    .h(px(size.height.0 as f32 / window.scale_factor())),
            );
        }
        self.interactive(panel, cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::address;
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
