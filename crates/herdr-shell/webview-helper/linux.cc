#include <gtk/gtk.h>
#include "platform.h"

void prepare_platform(int argc, char** argv) {}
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
