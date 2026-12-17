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
