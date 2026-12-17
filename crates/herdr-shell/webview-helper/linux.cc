#include <epoxy/egl.h>
#include <epoxy/gl.h>
#include <gtk/gtk.h>
#include "platform.h"

#include <fcntl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

namespace {
int channel = -1;
bool enabled = false;
bool patch_pending = false;

// The host acknowledges a software slot after it is done reading. Wait
// only before reusing it or starting a synchronous DMA-BUF transfer.
bool finish_patch() {
  if (!patch_pending)
    return true;
  patch_pending = false;
  return plane_copied();
}
}  // namespace

void prepare_platform(int argc, char** argv) {
  if (auto* value = getenv("HERDR_WEBVIEW_SOCKET")) {
    int fd = atoi(value);
    unsetenv("HERDR_WEBVIEW_SOCKET");
    if (fd > STDERR_FILENO && fcntl(fd, F_SETFD, FD_CLOEXEC) == 0) {
      channel = fd;
      enabled = true;
    }
  }
}

bool shared_images_available() {
  return enabled;
}
void disable_shared_images() {
  enabled = false;
}

bool send_plane(int fd) {
  if (!finish_patch())
    return false;
  char byte = 0;
  iovec data{&byte, 1};
  alignas(cmsghdr) char control[CMSG_SPACE(sizeof(fd))] = {};
  msghdr message{};
  message.msg_iov = &data;
  message.msg_iovlen = 1;
  message.msg_control = control;
  message.msg_controllen = sizeof(control);
  auto* header = CMSG_FIRSTHDR(&message);
  header->cmsg_level = SOL_SOCKET;
  header->cmsg_type = SCM_RIGHTS;
  header->cmsg_len = CMSG_LEN(sizeof(fd));
  memcpy(CMSG_DATA(header), &fd, sizeof(fd));
  return sendmsg(channel, &message, MSG_NOSIGNAL) == 1;
}

bool plane_copied() {
  char ack;
  ssize_t result;
  do {
    result = recv(channel, &ack, 1, 0);
  } while (result < 0 && errno == EINTR);
  return result == 1 && ack == '1';
}

// Large software repaints can block the CEF UI thread for an entire
// refresh on a pipe. Use one reusable, anonymous slot across all views
// in this process. All writes and acknowledgements run on the UI thread.
bool share_patch(const char* pixels, size_t stride, size_t row, int height) {
  constexpr size_t capacity = 128 * 1024 * 1024;
  if (channel < 0 || row * height > capacity)
    return false;

  static int fd = memfd_create("herdr-paint", MFD_CLOEXEC | MFD_ALLOW_SEALING);
  static auto* slot = static_cast<char*>([]() -> void* {
    if (fd < 0 || ftruncate(fd, capacity) ||
        fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL))
      return MAP_FAILED;
    return mmap(nullptr, capacity, PROT_WRITE, MAP_SHARED, fd, 0);
  }());
  if (slot == MAP_FAILED || !finish_patch())
    return false;
  if (row == stride)
    memcpy(slot, pixels, row * height);
  else
    for (int y = 0; y < height; ++y)
      memcpy(slot + row * y, pixels + stride * y, row);
  static bool sent = false;
  if (!sent && !send_plane(fd))
    return false;
  sent = true;
  patch_pending = true;
  return true;
}

void configure_platform(CefSettings& settings) {
  std::string resources = std::string(getenv("HERDR_CEF_ROOT")) + "/Resources";
  CefString(&settings.resources_dir_path) = resources;
  CefString(&settings.locales_dir_path) = resources + "/locales";
}

// Keep passwords out of the mod runtime, page, logs and host IPC.
void request_credentials(const std::string& host,
                         CefRefPtr<CefAuthCallback> callback) {
  if (!gtk_init_check(nullptr, nullptr)) {
    callback->Cancel();
    return;
  }
  GtkWidget* dialog = gtk_dialog_new_with_buttons(
      "HTTP authentication", nullptr, GTK_DIALOG_MODAL, "Cancel",
      GTK_RESPONSE_CANCEL, "Sign in", GTK_RESPONSE_OK, nullptr);
  auto* box = GTK_BOX(gtk_dialog_get_content_area(GTK_DIALOG(dialog)));
  auto* user = gtk_entry_new();
  auto* password = gtk_entry_new();
  gtk_entry_set_placeholder_text(GTK_ENTRY(user), "Username");
  gtk_entry_set_placeholder_text(GTK_ENTRY(password), "Password");
  gtk_entry_set_visibility(GTK_ENTRY(password), false);
  for (auto* widget : {gtk_label_new(host.c_str()), user, password})
    gtk_box_pack_start(box, widget, false, false, 8);
  gtk_widget_show_all(dialog);
  if (gtk_dialog_run(GTK_DIALOG(dialog)) == GTK_RESPONSE_OK)
    callback->Continue(gtk_entry_get_text(GTK_ENTRY(user)),
                       gtk_entry_get_text(GTK_ENTRY(password)));
  else
    callback->Cancel();
  gtk_widget_destroy(dialog);
}

// For tiny updates, reading just the damage costs less than importing a
// whole Vulkan image and waiting on a second queue submission each frame.
// Keep the context, but never retain the producer's image across callbacks.
namespace {
class Readback {
 public:
  ~Readback() {
    if (context_)
      eglDestroyContext(display_, context_);
  }

  bool read(const CefAcceleratedPaintInfo& frame,
            const CefRect& rect,
            unsigned char* bytes) {
    if (!epoxy_has_egl() || eglGetCurrentContext() != EGL_NO_CONTEXT ||
        eglQueryAPI() != EGL_OPENGL_ES_API)
      return false;
    if (!initialized_) {
      initialized_ = true;
      display_ = eglGetDisplay(EGL_DEFAULT_DISPLAY);
      if (!eglInitialize(display_, nullptr, nullptr) ||
          !epoxy_has_egl_extension(display_, "EGL_KHR_image_base") ||
          !epoxy_has_egl_extension(display_,
                                   "EGL_EXT_image_dma_buf_import_modifiers") ||
          !epoxy_has_egl_extension(display_, "EGL_KHR_surfaceless_context"))
        return false;
      EGLConfig config;
      EGLint count;
      const EGLint attrs[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
                              EGL_NONE};
      if (!eglChooseConfig(display_, attrs, &config, 1, &count) || !count)
        return false;
      const EGLint version[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
      context_ = eglCreateContext(display_, config, EGL_NO_CONTEXT, version);
    }
    if (!context_ ||
        !eglMakeCurrent(display_, EGL_NO_SURFACE, EGL_NO_SURFACE, context_))
      return false;
    bool ok = copy(frame, rect, bytes);
    eglMakeCurrent(display_, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    return ok;
  }

 private:
  bool copy(const CefAcceleratedPaintInfo& frame,
            const CefRect& rect,
            unsigned char* bytes) {
    if (!epoxy_has_gl_extension("GL_OES_EGL_image"))
      return false;
    const auto& p = frame.planes[0];
    const auto& size = frame.extra.coded_size;
    // DRM fourcc AR24 (BGRA bytes) or AB24 (RGBA bytes).
    const EGLint format =
        frame.format == CEF_COLOR_TYPE_BGRA_8888 ? 0x34325241 : 0x34324241;
    const EGLint attrs[] = {EGL_WIDTH,
                            size.width,
                            EGL_HEIGHT,
                            size.height,
                            EGL_LINUX_DRM_FOURCC_EXT,
                            format,
                            EGL_DMA_BUF_PLANE0_FD_EXT,
                            p.fd,
                            EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                            EGLint(p.offset),
                            EGL_DMA_BUF_PLANE0_PITCH_EXT,
                            EGLint(p.stride),
                            EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                            EGLint(frame.modifier),
                            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
                            EGLint(frame.modifier >> 32),
                            EGL_NONE};
    EGLImageKHR image = eglCreateImageKHR(
        display_, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attrs);
    if (!image)
      return false;
    GLuint texture, fbo;
    glGenTextures(1, &texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glEGLImageTargetTexture2DOES(GL_TEXTURE_2D, image);
    glGenFramebuffers(1, &fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D,
                           texture, 0);
    bool ok =
        glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    if (ok)
      glReadPixels(rect.x, rect.y, rect.width, rect.height, GL_RGBA,
                   GL_UNSIGNED_BYTE, bytes);
    glDeleteFramebuffers(1, &fbo);
    glDeleteTextures(1, &texture);
    eglDestroyImageKHR(display_, image);
    return glGetError() == GL_NO_ERROR && ok;
  }
  bool initialized_ = false;
  EGLDisplay display_ = EGL_NO_DISPLAY;
  EGLContext context_ = EGL_NO_CONTEXT;
};
}  // namespace

std::string read_patch(const CefAcceleratedPaintInfo& frame,
                       const CefRect& rect) {
  // Bound CPU traffic and never read beyond the attached framebuffer.
  const auto& size = frame.extra.coded_size;
  if (rect.width <= 0 || rect.height <= 0 ||
      int64_t(rect.width) * rect.height > 2048 || rect.x < 0 ||
      rect.x > size.width - rect.width || rect.y < 0 ||
      rect.y > size.height - rect.height)
    return {};
  static Readback reader;
  std::string bytes(rect.width * rect.height * 4, '\0');
  if (!reader.read(frame, rect, reinterpret_cast<unsigned char*>(bytes.data())))
    return {};
  // glReadPixels supplied RGBA. The pipe carries premultiplied BGRA.
  for (size_t i = 0; i < bytes.size(); i += 4)
    std::swap(bytes[i], bytes[i + 2]);
  return bytes;
}
