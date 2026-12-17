use gpui::{Bounds, DevicePixels as D, DynamicImage, point, size};

#[test]
fn resized_surfaces_require_a_complete_frame() {
    let mut image = DynamicImage::default();
    let original = size(D(2), D(2));
    let larger = size(D(3), D(2));
    let tile = Bounds::new(point(D(0), D(0)), original);
    assert!(image.update(original, tile, vec![0; 15]).is_err());
    image.update(original, tile, vec![0; 16]).unwrap();
    assert!(image.update(larger, tile, vec![0; 16]).is_err());
    image
        .update(larger, Bounds::new(tile.origin, larger), vec![0; 24])
        .unwrap();
    for x in [-1, 2, i32::MAX] {
        assert!(
            image
                .update(
                    larger,
                    Bounds::new(point(D(x), D(0)), original),
                    vec![0; 16]
                )
                .is_err()
        );
    }
    image.update(larger, tile, vec![0; 16]).unwrap();
}

#[cfg(target_os = "linux")]
mod render {
    use super::*;
    use gpui::{
        AppContext, Context, HeadlessAppContext, IntoElement, Render, Styled, Window, canvas, px,
    };
    use std::sync::{Arc, Mutex};

    struct Surface(Arc<Mutex<DynamicImage>>);

    impl Render for Surface {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let image = self.0.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window
                        .paint_dynamic_image(bounds, &mut image.lock().unwrap())
                        .unwrap();
                },
            )
            .size_full()
        }
    }

    #[test]
    fn worker_texture_can_be_updated_from_another_thread() {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
                "Geist",
            )),
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        let dimensions = size(D(64), D(64));
        let handle = cx
            .open_window(size(px(64.), px(64.)), |window, cx| {
                let device = window.image_device().expect("headless wgpu");
                let mut image = DynamicImage::default();
                let tex = image.texture(device.as_ref(), dimensions).unwrap();
                std::thread::spawn(move || {
                    let all = Bounds::new(point(D(0), D(0)), dimensions);
                    tex.write(all, &[0, 0, 255, 255].repeat(4096)).unwrap();
                    let rect = Bounds::new(point(D(8), D(8)), size(D(16), D(16)));
                    assert!(tex.write(rect, &[0; 6]).is_err());
                    tex.write(rect, &[0, 255, 0, 255].repeat(256)).unwrap();
                })
                .join()
                .unwrap();
                cx.new(|_| Surface(Arc::new(Mutex::new(image))))
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
            let pixels = window.render_to_image().unwrap();
            let w = pixels.width();
            let h = pixels.height();
            assert_eq!(pixels.get_pixel(w / 4, h / 4).0, [0, 255, 0, 255]);
            assert_eq!(pixels.get_pixel(w / 2, h / 2).0, [255, 0, 0, 255]);
        })
        .unwrap();
    }

    #[test]
    fn a_partial_upload_preserves_the_surrounding_pixels() {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
                "Geist",
            )),
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        let image = Arc::new(Mutex::new(DynamicImage::default()));
        let dimensions = size(D(64), D(64));
        let whole = Bounds::new(point(D(0), D(0)), dimensions);
        image
            .lock()
            .unwrap()
            .update(dimensions, whole, [0, 0, 255, 255].repeat(64 * 64))
            .unwrap();
        let window = cx
            .open_window(size(px(64.), px(64.)), |_, cx| {
                cx.new(|_| Surface(image.clone()))
            })
            .unwrap();
        let region = Bounds::new(point(D(20), D(12)), size(D(8), D(6)));
        image
            .lock()
            .unwrap()
            .update(dimensions, region, [255, 0, 0, 255].repeat(48))
            .unwrap();
        cx.update_window(window.into(), |scene, window, cx| {
            scene
                .downcast::<Surface>()
                .unwrap()
                .update(cx, |_, cx| cx.notify());
            let _ = window.draw(cx);
            let pixels = window.render_to_image().unwrap();
            let pixel = |x: u32, y: u32| {
                pixels
                    .get_pixel(x * pixels.width() / 64, y * pixels.height() / 64)
                    .0
            };
            assert_eq!(pixel(23, 14), [0, 0, 255, 255]);
            assert_eq!(pixel(18, 14), [255, 0, 0, 255]);
            assert_eq!(pixel(23, 19), [255, 0, 0, 255]);
        })
        .unwrap();
    }
}

// This module is also compiled by the Vulkan backend. Exercise the queue
// without a device or an external buffer producer.
#[cfg(target_os = "linux")]
#[path = "../vendor/gpui-pre-wgpu/src/frame_queue.rs"]
mod frame_queue;
