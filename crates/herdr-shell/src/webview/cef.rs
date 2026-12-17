//! Portable offscreen transport. The reader drains Chromium independently
//! of GPUI. A view has at most one outstanding paint notification.
use super::{Backend, Event, install};
use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender};
use gpui::{Bounds, DevicePixels as D, Size, point, px, size};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicI32, Ordering},
    },
    thread,
};

#[cfg(target_os = "linux")]
#[path = "dma_buf.rs"]
mod dma_buf;

type Routes = Arc<Mutex<HashMap<i32, Route>>>;

#[derive(Clone)]
struct Route {
    events: Sender<Event>,
    frame: super::SharedFrame,
    #[cfg(target_os = "linux")]
    device: Option<Arc<dyn gpui::ImageDevice>>,
}

enum Packet {
    Patch {
        size: Size<D>,
        region: Bounds<D>,
        popup: Option<(i32, i32)>,
        pixels: Vec<u8>,
    },
    Event(Event),
}

impl Route {
    fn notify(&self, frame: super::SharedFrame, size: Size<D>, popup: Option<(i32, i32)>) {
        let event = if let Some((x, y)) = popup {
            Event::Popup(point(px(x as f32), px(y as f32)), size, frame)
        } else {
            let mut state = frame.lock().unwrap();
            if state.queued {
                return;
            }
            state.queued = true;
            drop(state);
            Event::Paint(frame)
        };
        let _ = self.events.send_blocking(event);
    }

    fn target(&self, popup: Option<(i32, i32)>) -> super::SharedFrame {
        if popup.is_some() {
            Default::default()
        } else {
            self.frame.clone()
        }
    }

    fn deliver(&self, packet: Packet) -> Result<()> {
        match packet {
            Packet::Event(event) => {
                let _ = self.events.send_blocking(event);
            }
            Packet::Patch {
                size,
                region,
                popup,
                pixels,
            } => {
                // Never skip a delta. Merge on the worker, outside the event
                // queue, and only tell GPUI when there is new work.
                let frame = self.target(popup);
                #[cfg(target_os = "linux")]
                if let Some(device) = self.device.as_ref() {
                    let texture = frame.lock().unwrap().image.texture(device.as_ref(), size)?;
                    texture.write(region, &pixels)?;
                    self.notify(frame, size, popup);
                    return Ok(());
                }
                frame.lock().unwrap().image.update(size, region, pixels)?;
                self.notify(frame, size, popup);
            }
        }
        Ok(())
    }
}

struct Process {
    tx: Sender<Vec<u8>>,
    routes: Routes,
}
thread_local! {
    static PROCESSES: RefCell<HashMap<PathBuf, Weak<Process>>> = RefCell::default();
}

// GPUI can exit before a detached reader has reaped Chromium and dropped
// its temporary runtime. Give all readers the same bounded GPUI quit window.
// The final sender drops when the last reader returns, even after a tab closed.
struct Workers(Sender<()>);
impl gpui::Global for Workers {}

fn track_worker(cx: &mut gpui::App) -> Sender<()> {
    if !cx.has_global::<Workers>() {
        let (tx, rx) = async_channel::bounded(1);
        cx.set_global(Workers(tx));
        cx.on_app_quit(move |cx| {
            cx.remove_global::<Workers>();
            PROCESSES.with_borrow(|processes| {
                for process in processes.values().filter_map(Weak::upgrade) {
                    process.tx.close();
                    for sink in process.routes.lock().unwrap().values() {
                        sink.events.close();
                    }
                }
            });
            let rx = rx.clone();
            async move {
                let _ = rx.recv().await;
            }
        })
        .detach();
    }
    cx.global::<Workers>().0.clone()
}

pub(super) struct Cef {
    id: i32,
    process: Arc<Process>,
}

impl Cef {
    pub fn start(
        data: PathBuf,
        profile: &str,
        url: &str,
        events: Sender<Event>,
        _window: &gpui::Window,
        cx: &mut gpui::App,
    ) -> Self {
        static NEXT: AtomicI32 = AtomicI32::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let persistent = !profile.is_empty();
        let path = data.join("profiles").join(if persistent {
            // Avoid case folding and DOS device names on Windows.
            #[cfg(windows)]
            {
                use sha2::{Digest, Sha256};
                format!("{:x}", Sha256::digest(profile.as_bytes()))
            }
            #[cfg(unix)]
            profile.to_owned()
        } else {
            uuid::Uuid::new_v4().to_string()
        });
        #[cfg(target_os = "linux")]
        let device = _window.image_device();
        #[cfg(target_os = "linux")]
        let accelerated =
            device.as_ref().is_some_and(|d| d.supports_dma_buf()) && use_shared_images();
        #[cfg(not(target_os = "linux"))]
        let accelerated = false;
        let route = Route {
            #[cfg(target_os = "linux")]
            device,
            events,
            frame: Default::default(),
        };
        let process = PROCESSES.with_borrow_mut(|processes| {
            processes.retain(|_, p| p.strong_count() > 0);
            if persistent
                && let Some(process) = processes.get(&path).and_then(Weak::upgrade)
                && !process.tx.is_closed()
            {
                process.routes.lock().unwrap().insert(id, route);
                return process;
            }
            let (tx, rx) = async_channel::bounded(1024);
            let routes = Arc::new(Mutex::new(HashMap::from([(id, route)])));
            let process = Arc::new(Process {
                tx,
                routes: routes.clone(),
            });
            processes.insert(path.clone(), Arc::downgrade(&process));
            let weak = Arc::downgrade(&process);
            let worker = track_worker(cx);
            thread::spawn(move || {
                let _worker = worker;
                let result = run(&data, &path, persistent, &routes, rx);
                if let Some(p) = weak.upgrade() {
                    p.tx.close();
                }
                let message = match result {
                    Err(e) => format!("{e:#}"),
                    Ok(()) => "Chromium exited".to_owned(),
                };
                let sinks = std::mem::take(&mut *routes.lock().unwrap());
                for (_, sink) in sinks {
                    let _ = sink
                        .events
                        .send_blocking(Event::Info("failure".into(), message.clone()));
                }
            });
            process
        });
        let cef = Self { id, process };
        cef.send(json!(["open", url, accelerated]));
        cef
    }
}

impl Backend for Cef {
    fn send(&self, mut cmd: Value) {
        let args = cmd.as_array_mut().expect("webview command");
        let transient = args.get(1) == Some(&json!("move"));
        args.insert(0, json!(self.id));
        let mut bytes = serde_json::to_vec(&cmd).unwrap();
        bytes.push(b'\n');
        if self.process.tx.try_send(bytes).is_err() && !transient {
            if let Some(sink) = self.process.routes.lock().unwrap().get(&self.id) {
                let _ = sink.events.try_send(Event::Info(
                    "failure".into(),
                    "Chromium is unavailable".into(),
                ));
            }
        }
    }
}
impl Drop for Cef {
    fn drop(&mut self) {
        self.send(json!(["close"]));
        self.process.routes.lock().unwrap().remove(&self.id);
    }
}

fn run(
    data: &Path,
    path: &Path,
    persistent: bool,
    routes: &Routes,
    rx: Receiver<Vec<u8>>,
) -> Result<()> {
    let helper = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "herdr-webview.dll"
    } else {
        "herdr-webview"
    });
    ensure!(
        helper.is_file(),
        "Missing herdr-webview helper. Install it beside herdr-app."
    );
    // Profiles contain authentication data. Keep the tree private even
    // with a permissive umask.
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(data)?;
    let engine = install::install(&data.join("engines"), |message| {
        for route in routes.lock().unwrap().values() {
            let _ = route
                .events
                .try_send(Event::Info("status".into(), message.to_owned()));
        }
    })?;
    if rx.is_closed() {
        return Ok(());
    }
    let scratch = tempfile::tempdir_in(data)?;
    let mut command = launch(&helper, &engine, scratch.path())?;
    if persistent {
        fs::create_dir_all(path)?;
        command
            .env("HERDR_CEF_PERSIST", "1")
            .env("HERDR_CEF_PROFILE", std::path::absolute(path)?);
    } else {
        command.env_remove("HERDR_CEF_PERSIST").env(
            "HERDR_CEF_PROFILE",
            std::path::absolute(scratch.path())?.join("private"),
        );
    }
    command
        .env("HERDR_CEF_ROOT", &engine)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(target_os = "linux")]
    let (socket, child_socket) = dma_buf::channel(&mut command)?;
    // A concurrent fork can briefly hold the copied helper open for
    // writing until exec closes its inherited descriptors.
    let mut delays = [5, 10, 20, 40, 80].into_iter();
    let mut child = loop {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                let Some(ms) = delays.next() else {
                    return Err(e.into());
                };
                thread::sleep(std::time::Duration::from_millis(ms));
            }
            result => break result.context("Starting Chromium helper")?,
        }
    };
    #[cfg(target_os = "linux")]
    drop(child_socket);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    thread::spawn(move || {
        while let Ok(line) = rx.recv_blocking() {
            if input.write_all(&line).is_err() {
                break;
            }
        }
    });
    let result = (|| -> Result<()> {
        #[cfg(target_os = "linux")]
        let mut software = dma_buf::Software::default();
        while let Some((id, event)) = read_event(&mut output)? {
            let sink = routes.lock().unwrap().get(&id).cloned();
            #[cfg(target_os = "linux")]
            if let Packet::Event(Event::Info(kind, payload)) = &event {
                match kind.as_str() {
                    "dma" => {
                        dma_buf::present(&socket, sink, payload)?;
                        continue;
                    }
                    "shm" => {
                        software.present(&socket, sink, payload)?;
                        continue;
                    }
                    _ => {}
                }
            }
            if let Some(sink) = sink {
                sink.deliver(event)?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    ensure!(
        status.success(),
        "Chromium stopped ({status}). Check sandbox and library availability."
    );
    Ok(())
}

fn read_event(reader: &mut impl BufRead) -> Result<Option<(i32, Packet)>> {
    let mut line = String::new();
    if reader.take(256).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let id = parts.next().context("Missing id")?.parse()?;
    let kind = parts.next().context("Missing event")?;
    let len: usize = parts.next().context("Missing length")?.parse()?;
    ensure!(
        line.ends_with('\n') && len <= 128 * 1024 * 1024,
        "Invalid helper packet"
    );
    let event = if matches!(kind, "patch" | "popup") {
        let mut number =
            || -> Result<i32> { Ok(parts.next().context("Missing geometry")?.parse()?) };
        let (width, height, x, y) = (number()?, number()?, number()?, number()?);
        let (w, h) = if kind == "patch" {
            (number()?, number()?)
        } else {
            (width, height)
        };
        ensure!(
            (1..=16384).contains(&width)
                && (1..=16384).contains(&height)
                && width as usize * height as usize * 4 <= 128 * 1024 * 1024
                && (1..=width).contains(&w)
                && (1..=height).contains(&h)
                && w as usize * h as usize * 4 == len
                && (kind == "popup"
                    || ((0..=width - w).contains(&x) && (0..=height - h).contains(&y)))
                && parts.next().is_none(),
            "Invalid frame dimensions"
        );
        let mut pixels = vec![0; len];
        reader.read_exact(&mut pixels)?;
        let popup = (kind == "popup").then_some((x, y));
        let origin = if popup.is_some() {
            Default::default()
        } else {
            point(D(x), D(y))
        };
        Packet::Patch {
            size: size(D(width), D(height)),
            region: Bounds::new(origin, size(D(w), D(h))),
            pixels,
            popup,
        }
    } else {
        ensure!(len <= 1024 * 1024, "Oversized event");
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes)?;
        Packet::Event(Event::Info(kind.to_owned(), String::from_utf8(bytes)?))
    };
    Ok(Some((id, event)))
}

#[cfg(windows)]
fn launch(helper: &Path, engine: &Path, run: &Path) -> Result<Command> {
    use std::os::windows::process::CommandExt;

    // CEF's console bootstrap loads a DLL with the same stem.
    // Stage its verified dependencies alongside it without symlink privileges.
    fn link_files(source: &Path, dest: &Path) -> Result<()> {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let path = dest.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                fs::create_dir(&path)?;
                link_files(&entry.path(), &path)?;
            } else {
                fs::hard_link(entry.path(), path)?;
            }
        }
        Ok(())
    }
    link_files(&engine.join("Release"), run)?;
    link_files(&engine.join("Resources"), run)?;
    fs::copy(helper, run.join("herdr-webview.dll"))?;
    let exe = run.join("herdr-webview.exe");
    fs::hard_link(run.join("bootstrapc.exe"), &exe)?;
    let mut command = Command::new(exe);
    command.current_dir(run).creation_flags(0x08000000); // CREATE_NO_WINDOW
    Ok(command)
}

// CEF 156 can advertise DMA-BUF on native Wayland and still fail the
// first capture. Use Xwayland for the offscreen helper when available.
// The GPUI window stays on its original display backend.
#[cfg(target_os = "linux")]
fn use_shared_images() -> bool {
    std::env::var_os("HERDR_WEBVIEW_SOFTWARE").is_none()
        && std::env::var("DISPLAY").is_ok_and(|s| s.starts_with(':'))
}

#[cfg(target_os = "linux")]
fn launch(helper: &Path, engine: &Path, run: &Path) -> Result<Command> {
    use std::os::unix::fs::{MetadataExt, symlink};
    // Chromium also discovers resources and the SUID sandbox relative to
    // the executable. Do not modify the shared, verified SDK on app updates.
    for folder in ["Release", "Resources"] {
        for item in fs::read_dir(engine.join(folder))? {
            let item = item?;
            if item.file_name() != "chrome-sandbox" {
                symlink(item.path().canonicalize()?, run.join(item.file_name()))?;
            }
        }
    }
    for path in [
        "/usr/lib/chromium/chrome-sandbox",
        "/opt/google/chrome/chrome-sandbox",
    ] {
        if let Ok(meta) = fs::metadata(path)
            && meta.uid() == 0
            && meta.mode() & 0o4777 == 0o4755
        {
            symlink(path, run.join("chrome-sandbox"))?;
            break;
        }
    }
    let exe = run.join("herdr-webview");
    fs::copy(helper, &exe)?;
    let mut cmd = Command::new(exe);
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty());
    let wayland = wayland && !use_shared_images();
    // External BeginFrames already bound the cadence. A second
    // Chromium limiter skips frames on slightly early ticks.
    cmd.arg("--disable-frame-rate-limit");
    if !use_shared_images() {
        // Avoid a synchronous full-surface readback before each CPU paint.
        cmd.arg("--disable-gpu-compositing");
    }
    if !wayland {
        cmd.env("GDK_BACKEND", "x11");
    }
    cmd.env("LD_LIBRARY_PATH", run.canonicalize()?)
        .arg("--gtk-version=3")
        .arg(if wayland {
            "--ozone-platform=wayland"
        } else {
            "--ozone-platform=x11"
        });
    Ok(cmd)
}

#[cfg(target_os = "macos")]
fn launch(helper: &Path, engine: &Path, run: &Path) -> Result<Command> {
    use std::os::unix::fs::symlink;
    // CEF's macOS loader locates both the framework and sandbox dylib
    // relative to the browser and nested helper bundle executables.
    let bundle = |dir: &Path, name: &str, id: &str| -> Result<PathBuf> {
        let contents = dir.join(format!("{name}.app/Contents"));
        fs::create_dir_all(contents.join("MacOS"))?;
        let exe = contents.join("MacOS").join(name);
        fs::copy(helper, &exe)?;
        fs::write(
            contents.join("Info.plist"),
            format!(
                r#"<?xml version="1.0"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.herdr.webview.{id}</string>
<key>CFBundleExecutable</key><string>{name}</string>
<key>CFBundleName</key><string>{name}</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>"#
            ),
        )?;
        Ok(exe)
    };
    let exe = bundle(run, "HerdrWeb", "browser")?;
    let frameworks = run.join("HerdrWeb.app/Contents/Frameworks");
    let child = bundle(&frameworks, "HerdrWeb Helper", "helper")?;
    let framework = "Chromium Embedded Framework.framework";
    symlink(
        engine.join("Release").join(framework).canonicalize()?,
        frameworks.join(framework),
    )?;
    let mut cmd = Command::new(exe);
    cmd.env("HERDR_CEF_CHILD", child.canonicalize()?);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_boundaries_do_not_depend_on_payload_bytes() -> Result<()> {
        let mut bytes = &b"2 popup 4 1 1 9 10\n\x00\xff\n 2 title 3\na\nb"[..];
        assert!(matches!(
            read_event(&mut bytes)?,
            Some((
                2,
                Packet::Patch {
                    popup: Some((9, 10)),
                    ..
                }
            ))
        ));
        assert!(
            matches!(read_event(&mut bytes)?,Some((2,Packet::Event(Event::Info(k,v)))) if k=="title" && v=="a\nb")
        );
        assert!(read_event(&mut bytes)?.is_none());
        Ok(())
    }
    #[test]
    fn coalesces_paints_but_preserves_control_events() -> Result<()> {
        let (events, rx) = async_channel::unbounded();
        let route = Route {
            #[cfg(target_os = "linux")]
            device: None,
            events,
            frame: Default::default(),
        };
        let mut bytes =
            &b"1 patch 8 2 1 0 0 2 1\nabcdefgh1 title 2\nok1 patch 4 2 1 1 0 1 1\nwxyz"[..];
        while let Some((_, packet)) = read_event(&mut bytes)? {
            route.deliver(packet)?;
        }
        let Event::Paint(frame) = rx.try_recv()? else {
            panic!("expected paint");
        };
        assert!(matches!(rx.try_recv()?, Event::Info(k,v) if k=="title" && v=="ok"));
        assert!(rx.is_empty());
        frame.lock().unwrap().queued = false;
        let (_, packet) = read_event(&mut &b"1 patch 4 2 1 0 0 1 1\nabcd"[..])?.unwrap();
        route.deliver(packet)?;
        assert!(matches!(rx.try_recv()?, Event::Paint(next) if Arc::ptr_eq(&frame,&next)));
        Ok(())
    }

    #[test]
    fn malformed_or_truncated_payloads_are_errors() {
        for packet in [
            "1 patch 4 0 1 0 0 1 1\n",
            "1 patch 4 1 1 0 0 1 1\na",
            "1 title 9999999999\n",
            "1 patch 8 1 1 0 0 1 1\n",
            "1 patch 4 1 1 1 0 1 1\nabcd",
            "1 patch 4 1 1 0 -1 1 1\nabcd",
            "1 patch 4 1 1 0 2147483647 1 1\nabcd",
            "1 patch 4 16384 16384 0 0 1 1\nabcd",
            "1 url 3\nxy",
            "1 url 0",
        ] {
            assert!(read_event(&mut packet.as_bytes()).is_err(), "{packet}");
        }
    }
}
