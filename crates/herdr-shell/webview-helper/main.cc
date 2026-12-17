// Private windowless browser process. All CEF objects live on the CEF UI
// thread. Only the stdin reader crosses threads, posting immutable commands.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <filesystem>
#include <iostream>
#include <map>
#include <sstream>
#include <thread>
#include "include/base/cef_bind.h"
#include "include/base/cef_callback.h"
#include "include/cef_browser.h"
#include "include/cef_client.h"
#include "include/cef_parser.h"
#include "include/wrapper/cef_closure_task.h"
#include "platform.h"

namespace {
using Browser = CefRefPtr<CefBrowser>;
using Args = CefRefPtr<CefListValue>;
class View;
std::map<int, CefRefPtr<View>> views;
bool stopping = false;
using Clock = std::chrono::steady_clock;
constexpr auto kIdleDelay = std::chrono::milliseconds(500);
constexpr int kBackgroundFps = 10;

// ASCII header followed by exactly n bytes, including for arbitrary UTF-8.
// The host drains the pipe independently of UI presentation.
void send(int id, const std::string& type, const std::string& value = {}) {
  std::cout << id << ' ' << type << ' ' << value.size() << '\n'
            << value << std::flush;
}

bool allowed(const std::string& url) {
  return url.starts_with("https://") || url.starts_with("http://") ||
         url == "about:blank" || url.starts_with("blob:");
}

// Use names at the process boundary so the host is independent of CEF's
// platform handles and the numeric values of the SDK's cursor enum.
const char* cursor_name(cef_cursor_type_t type) {
  switch (type) {
    case CT_CROSS:
    case CT_CELL:
      return "Crosshair";
    case CT_HAND:
      return "PointingHand";
    case CT_IBEAM:
      return "IBeam";
    case CT_VERTICALTEXT:
      return "IBeamCursorForVerticalLayout";
    case CT_EASTRESIZE:
      return "ResizeRight";
    case CT_WESTRESIZE:
      return "ResizeLeft";
    case CT_NORTHRESIZE:
      return "ResizeUp";
    case CT_SOUTHRESIZE:
      return "ResizeDown";
    case CT_NORTHSOUTHRESIZE:
      return "ResizeUpDown";
    case CT_EASTWESTRESIZE:
      return "ResizeLeftRight";
    case CT_NORTHEASTRESIZE:
    case CT_SOUTHWESTRESIZE:
    case CT_NORTHEASTSOUTHWESTRESIZE:
      return "ResizeUpRightDownLeft";
    case CT_NORTHWESTRESIZE:
    case CT_SOUTHEASTRESIZE:
    case CT_NORTHWESTSOUTHEASTRESIZE:
      return "ResizeUpLeftDownRight";
    case CT_COLUMNRESIZE:
      return "ResizeColumn";
    case CT_ROWRESIZE:
      return "ResizeRow";
    case CT_GRAB:
    case CT_MOVE:
      return "OpenHand";
    case CT_GRABBING:
      return "ClosedHand";
    case CT_NODROP:
    case CT_NOTALLOWED:
      return "OperationNotAllowed";
    case CT_COPY:
      return "DragCopy";
    case CT_ALIAS:
      return "DragLink";
    case CT_CONTEXTMENU:
      return "ContextualMenu";
    default:
      return "Arrow";
  }
}

class View final : public CefClient,
                   public CefRenderHandler,
                   public CefLifeSpanHandler,
                   public CefDisplayHandler,
                   public CefLoadHandler,
                   public CefRequestHandler,
                   public CefContextMenuHandler,
                   public CefDownloadHandler {
 public:
  View(int id, bool accelerated) : id_(id), accelerated_(accelerated) {}

  bool create(const CefString& url) {
    CefWindowInfo info;
    info.SetAsWindowless(kNullWindowHandle);
    info.shared_texture_enabled = accelerated_;
#ifdef OS_LINUX
    info.external_begin_frame_enabled = true;
#endif
    CefBrowserSettings settings;
    settings.windowless_frame_rate = refresh_;
    return CefBrowserHost::CreateBrowserSync(info, this, url, settings, nullptr,
                                             nullptr) != nullptr;
  }
  CefRefPtr<CefRenderHandler> GetRenderHandler() override { return this; }
  CefRefPtr<CefLifeSpanHandler> GetLifeSpanHandler() override { return this; }
  CefRefPtr<CefDisplayHandler> GetDisplayHandler() override { return this; }
  CefRefPtr<CefLoadHandler> GetLoadHandler() override { return this; }
  CefRefPtr<CefRequestHandler> GetRequestHandler() override { return this; }
  CefRefPtr<CefContextMenuHandler> GetContextMenuHandler() override {
    return this;
  }
  CefRefPtr<CefDownloadHandler> GetDownloadHandler() override { return this; }

  void GetViewRect(Browser, CefRect& rect) override { rect = bounds_; }
  bool GetScreenInfo(Browser, CefScreenInfo& info) override {
    info.device_scale_factor = scale_;
    info.rect = info.available_rect = bounds_;
    return true;
  }
  void OnPopupSize(Browser, const CefRect& rect) override { popup_ = rect; }
  void OnPopupShow(Browser browser, bool show) override {
    if (!show && active(browser))
      send(id_, "dismiss");
  }
#ifdef OS_LINUX
  void OnAcceleratedPaint(Browser browser,
                          PaintElementType type,
                          const RectList& damage,
                          const CefAcceleratedPaintInfo& info) override {
    if (!accelerated_ || hidden_ || !active(browser))
      return;
    activity();
    bool packed = info.format == CEF_COLOR_TYPE_BGRA_8888 ||
                  info.format == CEF_COLOR_TYPE_RGBA_8888;
    const auto& size = info.extra.coded_size;
    // A new surface, popup or fragmented update needs the complete plane.
    const auto* rect = type == PET_VIEW && painted_.width == size.width &&
                               painted_.height == size.height &&
                               damage.size() == 1
                           ? &damage.front()
                           : nullptr;
    if (packed && info.plane_count == 1 && rect) {
      auto bytes = read_patch(info, *rect);
      if (!bytes.empty()) {
        std::cout << id_ << " patch " << bytes.size() << ' ' << size.width
                  << ' ' << size.height << ' ' << rect->x << ' ' << rect->y
                  << ' ' << rect->width << ' ' << rect->height << '\n'
                  << bytes << std::flush;
        return;
      }
    }
    if (packed && info.plane_count == 1 && send_plane(info.planes[0].fd)) {
      const auto& plane = info.planes[0];
      std::ostringstream out;
      out << '[' << size.width << ',' << size.height << ',' << plane.stride
          << ',' << plane.offset << ',' << info.modifier << ','
          << std::boolalpha << (info.format == CEF_COLOR_TYPE_BGRA_8888) << ',';
      if (type == PET_POPUP)
        out << '[' << popup_.x << ',' << popup_.y << ']';
      else
        out << "null";
      if (rect) {
        out << ",[" << rect->x << ',' << rect->y << ',' << rect->width << ','
            << rect->height << ']';
      } else {
        out << ",null";
      }
      out << ']';
      send(id_, "dma", out.str());
      // CEF may recycle the plane immediately after we return.
      if (plane_copied()) {
        if (type == PET_VIEW)
          painted_ = CefRect(0, 0, size.width, size.height);
        received_ = true;
        return;
      }
    }
    fallback(browser);
  }

  void fallback(Browser browser) {
    if (!accelerated_ || closing_ || !active(browser))
      return;
    accelerated_ = false;
    disable_shared_images();
    CefPostTask(TID_UI,
                base::BindOnce(
                    [](CefRefPtr<View> view, Browser old) {
                      if (!view->active(old) || view->closing_)
                        return;
                      std::cerr << "web view: falling back to software paint"
                                << std::endl;
                      if (!view->create(old->GetMainFrame()->GetURL())) {
                        send(view->id_, "failure",
                             "Could not start software painting");
                        return;
                      }
                      old->GetHost()->CloseBrowser(true);
                    },
                    CefRefPtr<View>(this), browser));
  }

  void check_first_frame(Browser browser) {
    if (!accelerated_ || received_)
      return;
    // A compositor may advertise DMA-BUF but never allocate a frame.
    CefPostDelayedTask(TID_UI,
                       base::BindOnce(
                           [](CefRefPtr<View> view, Browser browser) {
                             if (!view->hidden_ && !view->received_)
                               view->fallback(browser);
                           },
                           CefRefPtr<View>(this), browser),
                       1500);
  }
#endif

  void OnPaint(Browser browser,
               PaintElementType type,
               const RectList& dirty,
               const void* data,
               int width,
               int height) override {
    if (hidden_ || !active(browser))
      return;
    activity();
    const auto* pixels = static_cast<const char*>(data);
    if (type == PET_POPUP) {
      const auto bytes = size_t(width) * height * 4;
      std::cout << id_ << " popup " << bytes << ' ' << width << ' ' << height
                << ' ' << popup_.x << ' ' << popup_.y << '\n';
      std::cout.write(pixels, bytes).flush();
      return;
    }

    auto write = [&](const CefRect& rect) {
      const size_t row = size_t(rect.width) * 4;
      auto* src = pixels + (size_t(rect.y) * width + rect.x) * 4;
#ifdef OS_LINUX
      if (row * rect.height >= 512 * 1024 &&
          share_patch(src, size_t(width) * 4, row, rect.height)) {
        std::ostringstream out;
        out << '[' << width << ',' << height << ',' << rect.x << ',' << rect.y
            << ',' << rect.width << ',' << rect.height << ']';
        send(id_, "shm", out.str());
        return;
      }
#endif
      std::cout << id_ << " patch " << row * rect.height << ' ' << width << ' '
                << height << ' ' << rect.x << ' ' << rect.y << ' ' << rect.width
                << ' ' << rect.height << '\n';
      if (rect.width == width) {
        std::cout.write(src, row * rect.height);
      } else {
        for (int y = 0; y < rect.height; ++y)
          std::cout.write(src + size_t(y) * width * 4, row);
      }
    };
    // Resizes, page swaps and restores need a new base for future deltas.
    if (width != painted_.width || height != painted_.height || dirty.empty()) {
      painted_ = CefRect(0, 0, width, height);
      write(painted_);
    } else {
      for (const auto& rect : dirty)
        if (rect.x >= 0 && rect.y >= 0 && rect.width > 0 && rect.height > 0 &&
            rect.x <= width - rect.width && rect.y <= height - rect.height)
          write(rect);
    }
    std::cout.flush();
  }

  // Keep Chromium's real opener relationship. The topmost browser owns
  // the surface until window.close(), or the user closes it in Herdr.
  bool OnBeforePopup(Browser,
                     CefRefPtr<CefFrame>,
                     int,
                     const CefString& url,
                     const CefString&,
                     CefLifeSpanHandler::WindowOpenDisposition,
                     bool,
                     const CefPopupFeatures&,
                     CefWindowInfo& info,
                     CefRefPtr<CefClient>& client,
                     CefBrowserSettings&,
                     CefRefPtr<CefDictionaryValue>&,
                     bool*) override {
    if (closing_ || (!url.empty() && !allowed(url.ToString())))
      return true;
    info.SetAsWindowless(kNullWindowHandle);
    info.shared_texture_enabled = accelerated_;
#ifdef OS_LINUX
    info.external_begin_frame_enabled = true;
#endif
    client = this;
    return false;
  }
  void OnAfterCreated(Browser browser) override {
    if (!pages_.empty())
      pages_.back()->GetHost()->WasHidden(true);
    pages_.push_back(browser);
    if (closing_)
      browser->GetHost()->CloseBrowser(true);
    else
      show();
  }
  void OnBeforeClose(Browser browser) override {
    const bool current = active(browser);
    std::erase_if(pages_, [&](auto b) { return b->IsSame(browser); });
    if (pages_.empty()) {
      views.erase(id_);
      if (!closing_)
        send(id_, "failure", "Page closed");
      if (views.empty() && stopping)
        CefQuitMessageLoop();
    } else if (!closing_) {
      if (current)
        show();
      else
        send(id_, "depth", std::to_string(pages_.size() - 1));
    }
  }
  void close() {
    closing_ = true;
    auto pages = pages_;
    for (auto& page : pages)
      page->GetHost()->CloseBrowser(true);
  }

  void OnTitleChange(Browser b, const CefString& value) override {
    titles_[b->GetIdentifier()] = value.ToString();
    if (active(b))
      send(id_, "title", value.ToString());
  }
  void OnAddressChange(Browser b,
                       CefRefPtr<CefFrame> f,
                       const CefString& url) override {
    if (active(b) && f->IsMain())
      send(id_, "url", url.ToString());
  }
  void OnLoadingStateChange(Browser b,
                            bool loading,
                            bool back,
                            bool forward) override {
    if (active(b))
      send(id_, "load", std::to_string(loading + 2 * back + 4 * forward));
  }
  void OnLoadError(Browser b,
                   CefRefPtr<CefFrame> frame,
                   ErrorCode code,
                   const CefString& text,
                   const CefString&) override {
    if (active(b) && frame->IsMain() && code != ERR_ABORTED)
      send(id_, "error", text.ToString());
  }
  bool OnBeforeBrowse(Browser,
                      CefRefPtr<CefFrame> frame,
                      CefRefPtr<CefRequest> request,
                      bool,
                      bool) override {
    return frame->IsMain() && !allowed(request->GetURL().ToString());
  }
  void OnRenderProcessTerminated(Browser b,
                                 TerminationStatus,
                                 int,
                                 const CefString&) override {
    if (active(b))
      send(id_, "failure", "Chromium renderer stopped");
  }
  bool GetAuthCredentials(Browser,
                          const CefString&,
                          bool,
                          const CefString& host,
                          int port,
                          const CefString&,
                          const CefString&,
                          CefRefPtr<CefAuthCallback> cb) override {
    CefPostTask(TID_UI, base::BindOnce(
                            &request_credentials,
                            host.ToString() + ":" + std::to_string(port), cb));
    return true;
  }
  bool OnCursorChange(Browser browser,
                      CefCursorHandle,
                      cef_cursor_type_t type,
                      const CefCursorInfo&) override {
    if (active(browser))
      send(id_, "cursor", cursor_name(type));
    return true;
  }
  void OnBeforeContextMenu(Browser b,
                           CefRefPtr<CefFrame>,
                           CefRefPtr<CefContextMenuParams> params,
                           CefRefPtr<CefMenuModel> model) override {
    model->Clear();
    if (active(b))
      send(id_, "menu", params->GetLinkUrl().ToString());
  }
  bool OnBeforeDownload(Browser,
                        CefRefPtr<CefDownloadItem>,
                        const CefString& suggested,
                        CefRefPtr<CefBeforeDownloadCallback> cb) override {
    namespace fs = std::filesystem;
    fs::path::string_type native = suggested;
    auto name = fs::path(native).filename();
    if (name.empty() || name.native().front() == '.')
      name = "download";
    auto dir = downloads();
    std::error_code error;
    fs::create_directories(dir, error);
    if (error) {
      send(id_, "error", "Cannot create Downloads directory");
      return true;
    }
    auto file = dir / name;
    for (int i = 1; fs::exists(file, error) && i < 10000; i++) {
      file = dir / (std::to_string(i) + "-");
      file += name;
    }
    if (!error && !fs::exists(file, error))
      cb->Continue(CefString(file.native()), false);
    return true;
  }

  void command(const std::string& op, Args a) {
    if (op == "close") {
      close();
      return;
    }
    if (pages_.empty())
      return;
    auto browser = pages_.back();
    auto host = browser->GetHost();
    auto frame = browser->GetFocusedFrame();
    const auto text = a->GetSize() > 2 ? a->GetString(2) : CefString();
#ifdef OS_LINUX
    if (op == "tick") {
      if (!hidden_) {
        last_tick_ = Clock::now();
        // Phase the software capture half a refresh after presentation.
        // This keeps its large CPU copy clear of the current frame's GPU
        // upload. A borrowed DMA-BUF can be imported immediately.
        if (!accelerated_) {
          const int ms = (500 + refresh_ - 1) / refresh_;
          CefPostDelayedTask(
              TID_UI,
              base::BindOnce(
                  [](CefRefPtr<View> view, Browser b) {
                    if (!view->hidden_ && !view->closing_ && view->active(b))
                      b->GetHost()->SendExternalBeginFrame();
                  },
                  CefRefPtr<View>(this), browser),
              ms);
        } else
          host->SendExternalBeginFrame();
      }
      return;
    }
#endif
    if (op == "navigate" && allowed(text.ToString()))
      browser->GetMainFrame()->LoadURL(text);
    else if (op == "back")
      browser->GoBack();
    else if (op == "forward")
      browser->GoForward();
    else if (op == "reload")
      browser->Reload();
    else if (op == "stop")
      browser->StopLoad();
    else if (op == "closePopup" && pages_.size() > 1)
      host->CloseBrowser(true);
    else if (op == "zoom")
      host->SetZoomLevel(std::log(a->GetDouble(2)) / std::log(1.2));
    else if (op == "find") {
      if (text.empty())
        host->StopFinding(true);
      else
        host->Find(text, a->GetBool(3), false, text == search_);
      search_ = text;
    } else if (op == "focus") {
      focus_ = a->GetBool(2);
      if (!focus_)
        host->ImeCancelComposition();
      host->SetFocus(focus_);
      activity();
    } else if (op == "hover") {
      hover_ = a->GetBool(2);
      activity();
    } else if (op == "refresh") {
      refresh_ = std::clamp(a->GetInt(2), 1, 360);
      activity();
    } else if (op == "hide") {
      painted_ = CefRect();
      hover_ = false;
      hidden_ = true;
      host->WasHidden(true);
    } else if (op == "size") {
      bounds_ = CefRect(0, 0, a->GetInt(2), a->GetInt(3));
      scale_ = a->GetDouble(4);
      if (hidden_) {
        host->WasHidden(false);
#ifdef OS_LINUX
        check_first_frame(browser);
#endif
      }
      hidden_ = false;
      activity();
      host->NotifyScreenInfoChanged();
      host->WasResized();
      host->Invalidate(PET_VIEW);
    } else if (op == "mouse") {
      activity();
      CefMouseEvent e;
      e.x = a->GetInt(3);
      e.y = a->GetInt(4);
      e.modifiers = a->GetInt(5);
      if (text == "move" || text == "leave")
        host->SendMouseMoveEvent(e, text == "leave");
      else if (text == "wheel" || text == "preciseWheel") {
        // CEF supplies the gesture phases internally.
        if (text == "preciseWheel")
          e.modifiers |= EVENTFLAG_PRECISION_SCROLLING_DELTA;
        host->SendMouseWheelEvent(e, a->GetInt(6), a->GetInt(7));
      } else
        host->SendMouseClickEvent(
            e, static_cast<cef_mouse_button_type_t>(a->GetInt(6)), text == "up",
            a->GetInt(7));
    } else if (op == "key") {
      activity();
      CefKeyEvent e;
      e.type = a->GetBool(2) ? KEYEVENT_RAWKEYDOWN : KEYEVENT_KEYUP;
      e.windows_key_code = a->GetInt(3);
      e.modifiers = a->GetInt(4);
      host->SendKeyEvent(e);
      if (e.type == KEYEVENT_RAWKEYDOWN) {
        auto chars = a->GetString(5);
        for (size_t i = 0; i < chars.length(); i++) {
          e.type = KEYEVENT_CHAR;
          e.windows_key_code = e.character = e.unmodified_character =
              chars.c_str()[i];
          host->SendKeyEvent(e);
        }
      }
    } else if (op == "commit")
      host->ImeCommitText(text, CefRange::InvalidRange(), 0);
    else if (op == "preedit") {
      const auto end = static_cast<uint32_t>(text.length());
      host->ImeSetComposition(text, {}, CefRange::InvalidRange(),
                              CefRange(end, end));
    } else if (op == "unmark")
      host->ImeCancelComposition();
    else if (op == "copy" && frame)
      frame->Copy();
    else if (op == "cut" && frame)
      frame->Cut();
    else if (op == "paste" && frame)
      frame->Paste();
    else if (op == "selectAll" && frame)
      frame->SelectAll();
  }

 private:
  bool active(Browser b) const {
    return !pages_.empty() && pages_.back()->IsSame(b);
  }
  void rate(int fps) {
    if (fps != rate_) {
      pages_.back()->GetHost()->SetWindowlessFrameRate(fps);
      rate_ = fps;
    }
  }

  // Paints include animations that continue after input ends. Keep just
  // one idle deadline per view. Hidden pages need no frame requests.
  void activity() {
    if (hidden_ || closing_)
      return;
#ifdef OS_LINUX
    if (!timer_)
      idle_frame();
    // GPUI sends one external begin frame per refresh. Give Chromium
    // headroom for slightly early requests while keeping Viz bounded.
    rate(std::min(360, 2 * refresh_));
#else
    rate(refresh_);
#endif
    idle_at_ = Clock::now() + kIdleDelay;
    if (!idle_pending_ && !focus_ && !hover_)
      check_idle();
  }

  void check_idle() {
    idle_pending_ = false;
    if (hidden_ || closing_ || pages_.empty() || focus_ || hover_)
      return;
    const auto delay =
        std::chrono::ceil<std::chrono::milliseconds>(idle_at_ - Clock::now());
    if (delay.count() <= 0) {
      rate(std::min(kBackgroundFps, refresh_));
      return;
    }
    idle_pending_ = CefPostDelayedTask(
        TID_UI, base::BindOnce(&View::check_idle, CefRefPtr<View>(this)),
        delay.count());
  }

#ifdef OS_LINUX
  Clock::time_point last_tick_;
  bool timer_ = false;
  // A static GPUI window parks its frame source. Give Chromium a chance
  // to start producing frames again when the page changes on its own.
  void idle_frame() {
    timer_ = false;
    if (hidden_ || closing_ || pages_.empty())
      return;
    if (Clock::now() - last_tick_ >= std::chrono::milliseconds(80))
      pages_.back()->GetHost()->SendExternalBeginFrame();
    timer_ = CefPostDelayedTask(
        TID_UI, base::BindOnce(&View::idle_frame, CefRefPtr<View>(this)), 100);
  }
#endif
  void show() {
    painted_ = CefRect();
    auto b = pages_.back();
    auto h = b->GetHost();
#ifdef OS_LINUX
    received_ = false;
    check_first_frame(b);
#endif
    h->WasHidden(hidden_);
    h->SetFocus(focus_);
    rate_ = 0;
    activity();
    h->WasResized();
    h->Invalidate(PET_VIEW);
    send(id_, "dismiss");
    send(id_, "cursor", "Arrow");
    send(id_, "depth", std::to_string(pages_.size() - 1));
    send(id_, "url", b->GetMainFrame()->GetURL().ToString());
    send(id_, "title", titles_[b->GetIdentifier()]);
    OnLoadingStateChange(b, b->IsLoading(), b->CanGoBack(), b->CanGoForward());
  }
  int refresh_ = 60, rate_ = 0;
  bool hover_ = false, idle_pending_ = false;
  Clock::time_point idle_at_;
  const int id_;
  bool accelerated_;
#ifdef OS_LINUX
  bool received_ = false;
#endif
  CefRect bounds_{0, 0, 800, 600}, popup_, painted_;
  float scale_ = 1;
  bool hidden_ = false, focus_ = false, closing_ = false;
  std::vector<Browser> pages_;
  std::map<int, std::string> titles_;
  CefString search_;
  IMPLEMENT_REFCOUNTING(View);
};

void dispatch(std::string line) {
  if (line.empty()) {
    stopping = true;
    if (views.empty())
      CefQuitMessageLoop();
    auto all = views;
    for (auto& [id, view] : all)
      view->close();
    return;
  }
  auto command = CefParseJSON(line, JSON_PARSER_RFC);
  if (!command || command->GetType() != VTYPE_LIST)
    return;
  auto args = command->GetList();
  int id = args->GetInt(0);
  auto op = args->GetString(1).ToString();
  if (op == "open") {
    bool accelerated = false;
#ifdef OS_LINUX
    accelerated = args->GetBool(3) && shared_images_available();
#endif
    auto view = views[id] = new View(id, accelerated);
    if (!view->create(args->GetString(2))) {
      views.erase(id);
      send(id, "failure", "Could not create browser");
    }
  } else if (auto it = views.find(id); it != views.end())
    it->second->command(op, args);
}

class App final : public CefApp, public CefBrowserProcessHandler {
 public:
  CefRefPtr<CefBrowserProcessHandler> GetBrowserProcessHandler() override {
    return this;
  }
#ifdef OS_LINUX
  void OnBeforeChildProcessLaunch(CefRefPtr<CefCommandLine> child) override {
    // In software mode Viz needs no X surface. Its X11 frame clock can
    // skip wheel animation frames even with regular external BeginFrames.
    // Keep the browser on X11 for the system clipboard and native dialogs.
    if (child->GetSwitchValue("type") != "gpu-process")
      return;
    auto parent = CefCommandLine::GetGlobalCommandLine();
    if (parent->HasSwitch("disable-gpu-compositing") &&
        parent->GetSwitchValue("ozone-platform") == "x11") {
      child->RemoveSwitch("ozone-platform");
      child->AppendSwitchWithValue("ozone-platform", "headless");
    }
  }
#endif
  void OnContextInitialized() override {
    std::thread([] {
      std::string line;
      while (std::getline(std::cin, line))
        CefPostTask(TID_UI, base::BindOnce(&dispatch, std::move(line)));
      CefPostTask(TID_UI, base::BindOnce(&dispatch, std::string()));
    }).detach();
  }

 private:
  IMPLEMENT_REFCOUNTING(App);
};
}  // namespace
#ifndef _WIN32
int main(int argc, char** argv) {
  prepare_platform(argc, argv);
  return run_browser(CefMainArgs(argc, argv), nullptr);
}
#endif

int run_browser(const CefMainArgs& args, void* sandbox) {
  int code = CefExecuteProcess(args, nullptr, sandbox);
  if (code >= 0)
    return code;
  CefSettings settings;
  configure_platform(settings);
  settings.windowless_rendering_enabled = true;
#ifndef _WIN32
  CefString(&settings.root_cache_path) = getenv("HERDR_CEF_PROFILE");
#endif
  if (getenv("HERDR_CEF_PERSIST")) {
    CefString(&settings.cache_path) = CefString(&settings.root_cache_path);
    settings.persist_session_cookies = true;
  }
  if (!CefInitialize(args, settings, new App(), sandbox))
    return 1;
  CefRunMessageLoop();
  CefShutdown();
  return 0;
}
