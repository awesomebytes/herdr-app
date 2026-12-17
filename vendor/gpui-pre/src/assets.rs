use crate::{Bounds, DevicePixels, Pixels, Result, SharedString, Size, size};
use smallvec::SmallVec;

use image::{Delay, Frame};
use std::{
    borrow::Cow,
    fmt,
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

/// A source of assets for this app to use.
pub trait AssetSource: 'static + Send + Sync {
    /// Load the given asset from the source path.
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>>;

    /// HERDR: Normalize a resource's identity without changing how it is read.
    fn image_resource(&self, resource: &crate::Resource) -> crate::Resource {
        resource.clone()
    }

    /// List the assets at the given path.
    fn list(&self, path: &str) -> Result<Vec<SharedString>>;
}

impl AssetSource for () {
    fn load(&self, _path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// A unique identifier for the image cache
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ImageId(pub usize);

impl ImageId {
    // HERDR: static and mutable images share one cache key space.
    pub(crate) fn allocate() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        ImageId(NEXT_ID.fetch_add(1, SeqCst))
    }
}

#[derive(PartialEq, Eq, Hash, Clone)]
#[expect(missing_docs)]
pub struct RenderImageParams {
    pub image_id: ImageId,
    pub frame_index: usize,
}

/// A cached and processed image, in BGRA format
pub struct RenderImage {
    /// The ID associated with this image
    pub id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    // HERDR: Arc<Frame> + lazy encoded animation bytes for bounded image memory.
    data: SmallVec<[Arc<Frame>; 1]>,
    animation: Option<Animation>,
    _animation_source: Option<Arc<RenderImage>>,
}

struct Animation {
    bytes: Vec<u8>,
    format: image::ImageFormat,
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl RenderImage {
    /// Create a new image from the given data.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        Self {
            id: ImageId::allocate(),
            scale_factor: 1.0,
            data: data.into().into_iter().map(Arc::new).collect(),
            animation: None,
            _animation_source: None,
        }
    }

    pub(crate) fn with_animation(mut self, bytes: Vec<u8>, format: image::ImageFormat) -> Self {
        self.animation = Some(Animation { bytes, format });
        self
    }

    pub(crate) fn cache_bytes(&self) -> usize {
        self.data
            .iter()
            .map(|frame| frame.buffer().as_raw().len())
            .sum::<usize>()
            + self
                .animation
                .as_ref()
                .map_or(0, |animation| animation.bytes.len())
    }

    pub(crate) fn has_animation(&self) -> bool {
        self.animation.is_some()
    }

    pub(crate) fn prepare_animation(self: &Arc<Self>) -> Self {
        use image::AnimationDecoder;
        use std::io::Cursor;
        let mut image = Self::new(SmallVec::new());
        image.data.extend(self.data.first().cloned());
        // A cached animated scene must keep its encoded source alive too.
        image._animation_source = Some(self.clone());
        let Some(animation) = &self.animation else {
            return image;
        };
        let frames = match animation.format {
            image::ImageFormat::Gif => {
                image::codecs::gif::GifDecoder::new(Cursor::new(&animation.bytes))
                    .map(|decoder| decoder.into_frames())
            }
            image::ImageFormat::WebP => {
                image::codecs::webp::WebPDecoder::new(Cursor::new(&animation.bytes)).map(
                    |mut decoder| {
                        let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
                        decoder.into_frames()
                    },
                )
            }
            _ => unreachable!(),
        };
        if let Ok(frames) = frames {
            image.data.extend(
                frames
                    .filter_map(|frame| match frame {
                        Ok(frame) => Some(frame),
                        Err(error) => {
                            log::debug!("Skipping animation frame: {error}");
                            None
                        }
                    })
                    .skip(1)
                    .map(|mut frame| {
                        for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                            pixel.swap(0, 2);
                        }
                        Arc::new(frame)
                    }),
            );
        }
        image
    }

    fn frame(&self, index: usize) -> Option<&Frame> {
        self.data.get(index).map(|frame| frame.as_ref())
    }

    /// Convert this image into a byte slice.
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        self.frame(frame_index)
            .map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        self.frame(frame_index)
            .map(|frame| {
                let (width, height) = frame.buffer().dimensions();
                size(width.into(), height.into())
            })
            .unwrap_or_default()
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index)
            .map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous
    pub fn delay(&self, frame_index: usize) -> Delay {
        self.frame(frame_index)
            .map(|frame| frame.delay())
            .unwrap_or(Delay::from_numer_denom_ms(100, 1))
    }

    /// Get the number of frames for this image.
    pub fn frame_count(&self) -> usize {
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.data.first().map(|f| f.buffer().dimensions()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smallvec::SmallVec;

    #[test]
    fn empty_render_image_does_not_panic() {
        let image = RenderImage::new(SmallVec::new());
        assert_eq!(image.frame_count(), 0);
        assert_eq!(image.size(0), Size::default());
        assert_eq!(image.as_bytes(0), None);
        assert_eq!(image.render_size(0), Size::default());
        assert_eq!(image.delay(0), Delay::from_numer_denom_ms(100, 1));
        let _ = format!("{image:?}");
    }
}

// HERDR: keep a CPU backing for atlas eviction and device recovery.
/// A mutable, single-window BGRA surface. Updates can be made off-thread.
pub struct DynamicImage {
    #[cfg(target_os = "linux")]
    pub(crate) texture: Option<Arc<dyn ImageTexture>>,
    pub(crate) id: ImageId,
    pub(crate) size: Size<DevicePixels>,
    pub(crate) pixels: Vec<u8>,
    pub(crate) dirty: Vec<Bounds<DevicePixels>>,
}

impl Default for DynamicImage {
    fn default() -> Self {
        Self {
            id: ImageId::allocate(),
            #[cfg(target_os = "linux")]
            texture: None,
            size: Size::default(),
            pixels: Vec::new(),
            dirty: Vec::new(),
        }
    }
}

// HERDR: a renderer-owned texture can be filled on a worker thread.
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub trait ImageDevice: Send + Sync {
    fn supports_dma_buf(&self) -> bool;
    fn create(&self, size: Size<DevicePixels>) -> Result<Arc<dyn ImageTexture>>;
}

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub trait ImageTexture: Send + Sync + std::any::Any {
    fn write(&self, region: Bounds<DevicePixels>, bytes: &[u8]) -> Result<()>;
    fn import(&self, plane: DmaBuf) -> Result<()>;
}

/// A single, packed 32-bit DMA-BUF plane. The producer retains ownership
/// and must not recycle the underlying memory until import completes.
#[cfg(target_os = "linux")]
#[allow(missing_docs)]
pub struct DmaBuf {
    pub fd: std::os::fd::OwnedFd,
    pub stride: u32,
    pub offset: u64,
    pub modifier: u64,
    pub bgra: bool,
    /// Optional x, y, width, height in the existing destination texture.
    pub damage: Option<[i32; 4]>,
}

impl DynamicImage {
    /// Get a writable texture on the same renderer as the window.
    #[cfg(target_os = "linux")]
    pub fn texture(
        &mut self,
        device: &dyn ImageDevice,
        size: Size<DevicePixels>,
    ) -> Result<Arc<dyn ImageTexture>> {
        if self.size == size
            && let Some(texture) = &self.texture
        {
            return Ok(texture.clone());
        }
        let texture = device.create(size)?;
        *self = Self {
            size,
            texture: Some(texture.clone()),
            ..Self::default()
        };
        Ok(texture)
    }

    /// Apply packed BGRA pixels. A new size requires a complete frame.
    pub fn update(
        &mut self,
        size: Size<DevicePixels>,
        rect: Bounds<DevicePixels>,
        pixels: Vec<u8>,
    ) -> Result<()> {
        #[cfg(target_os = "linux")]
        if self.texture.is_some() {
            *self = Self::default();
        }
        let w = rect.size.width.0;
        let h = rect.size.height.0;
        anyhow::ensure!(
            w > 0
                && h > 0
                && rect.origin.x.0 >= 0
                && rect.origin.y.0 >= 0
                && rect.origin.x.0 <= size.width.0.saturating_sub(w)
                && rect.origin.y.0 <= size.height.0.saturating_sub(h)
                && pixels.len() as u64 == w as u64 * h as u64 * 4,
            "invalid image region"
        );
        if rect.size == size {
            if self.size != size {
                self.id = ImageId::allocate();
                self.size = size;
            }
            self.pixels = pixels;
            self.dirty.clear();
        } else {
            anyhow::ensure!(self.size == size, "missing initial frame");
            let stride = size.width.0 as usize * 4;
            let offset = self.offset(rect);
            for (i, row) in pixels.chunks_exact(w as usize * 4).enumerate() {
                let start = offset + i * stride;
                self.pixels[start..start + row.len()].copy_from_slice(row);
            }
            if self.dirty.first().is_some_and(|r| r.size == size) || self.dirty.contains(&rect) {
                return Ok(());
            }
            // Bound damage tracking if presentation stalls.
            if self.dirty.len() >= 128 {
                self.dirty.clear();
                self.dirty.push(Bounds::new(Default::default(), size));
                return Ok(());
            }
        }
        self.dirty.push(rect);
        Ok(())
    }

    fn offset(&self, rect: Bounds<DevicePixels>) -> usize {
        (rect.origin.y.0 as usize * self.size.width.0 as usize + rect.origin.x.0 as usize) * 4
    }

    pub(crate) fn region(&self, rect: Bounds<DevicePixels>) -> Cow<'_, [u8]> {
        let start = self.offset(rect);
        let row = rect.size.width.0 as usize * 4;
        let len = row * rect.size.height.0 as usize;
        if rect.size.width == self.size.width {
            return Cow::Borrowed(&self.pixels[start..start + len]);
        }
        let mut packed = Vec::with_capacity(len);
        for line in self.pixels[start..]
            .chunks(self.size.width.0 as usize * 4)
            .take(rect.size.height.0 as usize)
        {
            packed.extend_from_slice(&line[..row]);
        }
        Cow::Owned(packed)
    }
}

#[cfg(test)]
mod dynamic_image_tests {
    use super::*;
    use crate::{DevicePixels as D, point};

    #[test]
    fn patches_keep_stride_and_survive_eviction() {
        let mut image = DynamicImage::default();
        let size = size(D(3), D(2));
        let whole = Bounds::new(point(D(0), D(0)), size);
        let patch = Bounds::new(point(D(2), D(0)), crate::size(D(1), D(2)));
        assert!(image.update(size, patch, vec![7; 8]).is_err());
        image.update(size, whole, vec![0; 24]).unwrap();
        let id = image.id;
        image.dirty.clear();
        image.update(size, patch, vec![7; 8]).unwrap();
        image.update(size, patch, vec![8; 8]).unwrap();
        assert_eq!(image.id, id);
        assert_eq!(image.dirty, [patch]);
        assert_eq!(image.region(patch).as_ref(), &[8; 8]);
        assert_eq!(
            image.pixels,
            [[0; 8].as_slice(), &[8; 4]].concat().repeat(2)
        );
    }
}
