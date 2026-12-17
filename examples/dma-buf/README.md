# Small updates from a Linux DMA-BUF

A producer that already owns a complete, finished BGRA or RGBA buffer can
send a small rectangle as packed pixels. This example has no application
or browser dependency. It uses libepoxy on a producer thread without a
current EGL context. The GPUI renderer itself does not link libepoxy.

Pass the borrowed file descriptor, dimensions, row stride, offset, DRM
modifier and byte order to `dma_buf::read_patch(plane, rect)`. Keep the
plane alive and unchanged while it runs. On success, pass the returned
BGRA bytes to `ImageTexture::write` at the same rectangle. This requires
an initial full frame and a single nonempty rectangle within its bounds.

An empty result means to import the original plane with `ImageTexture::import`.
The producer must wait for that call to finish before recycling the
buffer. The example limits CPU readback to 2,048 pixels (8 KiB) and
releases the EGL image on each call.

Run the bounds tests from the repository root on Linux with libepoxy
development files installed.

```sh
mkdir -p target
c++ -std=c++17 examples/dma-buf/test.cc $(pkg-config --cflags --libs epoxy) -o target/dma-patch-test
target/dma-patch-test
```
