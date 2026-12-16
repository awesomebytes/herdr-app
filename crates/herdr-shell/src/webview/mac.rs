//! Main-thread bridge. GPUI retains the container independently of its delegate.
use super::*;
use async_channel::Sender;
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::NonNull,
};

type Listener = unsafe extern "C" fn(*const c_void, *const c_char, *const c_char);
unsafe extern "C" {
    fn herdr_wk_create(
        profile: *const c_char,
        context: *const c_void,
        listener: Listener,
    ) -> *mut c_void;
    fn herdr_wk_view(controller: *mut c_void) -> *mut c_void;
    fn herdr_wk_command(controller: *mut c_void, command: *const c_char);
    fn herdr_wk_destroy(controller: *mut c_void);
}
struct Controller {
    raw: NonNull<c_void>,
    _events: Box<Sender<Event>>,
}
impl Drop for Controller {
    fn drop(&mut self) {
        // Synchronously clears the listener before the event sender is dropped.
        unsafe { herdr_wk_destroy(self.raw.as_ptr()) }
    }
}
struct WebKit {
    controller: Controller,
    view: NativeView,
}
impl Backend for WebKit {
    fn send(&self, command: Value) {
        let encoded = CString::new(command.to_string()).unwrap();
        unsafe { herdr_wk_command(self.controller.raw.as_ptr(), encoded.as_ptr()) }
    }
    fn native(&self) -> Option<NativeView> {
        Some(self.view.clone())
    }
}
unsafe extern "C" fn receive(context: *const c_void, kind: *const c_char, text: *const c_char) {
    // Synchronous WK delegate callback. Strings are valid until it returns.
    unsafe {
        let decode = |s| CStr::from_ptr(s).to_string_lossy().into_owned();
        let _ =
            (*context.cast::<Sender<Event>>()).try_send(Event::Info(decode(kind), decode(text)));
    }
}
pub(super) fn start(
    options: &Options,
    url: &str,
    events: Sender<Event>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Box<dyn Backend>> {
    let profile = if options.profile.is_empty() {
        String::new()
    } else {
        let mut hash = Sha256::new();
        hash.update(options.data.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(&options.profile);
        uuid::Uuid::from_slice(&hash.finalize()[..16])?.to_string()
    };
    let id = CString::new(profile)?;
    let events = Box::new(events);
    // Controller owns an unattached NSView. NativeView attaches and retains it.
    let raw = NonNull::new(unsafe {
        herdr_wk_create(
            id.as_ptr(),
            std::ptr::from_ref(events.as_ref()).cast(),
            receive,
        )
    })
    .ok_or_else(|| anyhow::anyhow!("Named profiles require macOS 14 or later"))?;
    let controller = Controller {
        raw,
        _events: events,
    };
    let container = NonNull::new(unsafe { herdr_wk_view(raw.as_ptr()) })
        .ok_or_else(|| anyhow::anyhow!("Cannot create WebKit view"))?;
    let view = unsafe { NativeView::new(container, window, cx) }?;
    let page = WebKit { controller, view };
    page.send(json!(["navigate", url]));
    Ok(Box::new(page))
}
