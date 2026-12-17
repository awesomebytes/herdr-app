#include <cassert>

#include "egl_patch.h"

int main() {
  using namespace dma_buf;
  Plane p{0, 1920, 1080, 7680, 0, 0, true};
  // All fail before opening an EGL display.
  for (Rect r : {Rect{-1, 0, 1, 1}, Rect{0, 0, 0, 1}, Rect{1919, 100, 2, 5},
                 Rect{0, 1079, 1, 2}, Rect{0, 0, 64, 33}})
    assert(read_patch(p, r).empty());
  p.stride = 1;
  assert(read_patch(p, {0, 0, 1, 1}).empty());
}
