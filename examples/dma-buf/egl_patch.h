// Optional producer-side example for a packed, premultiplied Linux DMA-BUF.
// The producer keeps the descriptor and buffer alive until read_patch returns.
#pragma once
#include <epoxy/egl.h>
#include <epoxy/gl.h>

#include <cstdint>
#include <string>
#include <utility>

namespace dma_buf {
struct Plane {
  int fd, width, height;
  uint32_t stride;
  uint64_t offset, modifier;
  bool bgra;
};
struct Rect {
  int x, y, width, height;
};

// For tiny updates, reading just the damage costs less than importing a
// whole Vulkan image and waiting on a second queue submission each frame.
// Keep the context, but never retain the producer's image across callbacks.

class Readback {
 public:
  Readback() = default;
  Readback(const Readback&) = delete;
  Readback& operator=(const Readback&) = delete;
  ~Readback() {
    if (context_) eglDestroyContext(display_, context_);
  }

  bool read(const Plane& frame, const Rect& rect, unsigned char* bytes) {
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
  bool copy(const Plane& frame, const Rect& rect, unsigned char* bytes) {
    if (!epoxy_has_gl_extension("GL_OES_EGL_image")) return false;
    const auto& p = frame;
    const auto& size = frame;
    // DRM fourcc AR24 (BGRA bytes) or AB24 (RGBA bytes).
    const EGLint format = frame.bgra ? 0x34325241 : 0x34324241;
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
    if (!image) return false;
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

inline std::string read_patch(const Plane& frame, const Rect& rect) {
  // Bound CPU traffic and never read beyond the attached framebuffer.
  const auto& size = frame;
  if (frame.width <= 0 || frame.height <= 0 || frame.fd < 0 ||
      frame.offset > INT32_MAX || frame.stride > INT32_MAX ||
      frame.stride < uint64_t(frame.width) * 4 || rect.width <= 0 ||
      rect.height <= 0 || int64_t(rect.width) * rect.height > 2048 ||
      rect.x < 0 || rect.x > size.width - rect.width || rect.y < 0 ||
      rect.y > size.height - rect.height)
    return {};
  thread_local Readback reader;
  std::string bytes(rect.width * rect.height * 4, '\0');
  if (!reader.read(frame, rect, reinterpret_cast<unsigned char*>(bytes.data())))
    return {};
  // Convert premultiplied RGBA to the BGRA order used by DynamicImage.
  for (size_t i = 0; i < bytes.size(); i += 4)
    std::swap(bytes[i], bytes[i + 2]);
  return bytes;
}

}  // namespace dma_buf
