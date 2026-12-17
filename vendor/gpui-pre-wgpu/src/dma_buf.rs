//! HERDR: upload on a producer thread. Import a Linux DMA-BUF only while
//! its owner guarantees it is live, then retain the wgpu destination.
use anyhow::{Context, Result, ensure};
use ash::vk;
use gpui::{Bounds, DevicePixels, DmaBuf, ImageDevice, ImageTexture, Size};
use std::{
    os::fd::{AsRawFd, IntoRawFd},
    sync::Arc,
};
use wgpu::hal::api::Vulkan;

const EXTENSIONS: [&std::ffi::CStr; 4] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
    ash::ext::queue_family_foreign::NAME,
];

pub(crate) fn open(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    // SAFETY: open the selected adapter with exactly the features, limits
    // and queues requested by wgpu, adding only supported device extensions.
    unsafe {
        let hal = adapter.as_hal::<Vulkan>()?;
        if !EXTENSIONS
            .iter()
            .all(|e| hal.physical_device_capabilities().supports_extension(e))
        {
            return None;
        }
        let device = hal
            .open_with_callback(
                desc.required_features,
                &desc.required_limits,
                &desc.memory_hints,
                Some(Box::new(|args| {
                    for extension in EXTENSIONS {
                        if !args.extensions.contains(&extension) {
                            args.extensions.push(extension);
                        }
                    }
                })),
            )
            .ok()?;
        drop(hal);
        adapter.create_device_from_hal::<Vulkan>(device, desc).ok()
    }
}

pub(crate) struct Device {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

impl Device {
    pub fn new(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) -> Self {
        Self { device, queue }
    }
}

impl ImageDevice for Device {
    fn supports_dma_buf(&self) -> bool {
        // SAFETY: read-only check of the live Vulkan device.
        unsafe { self.device.as_hal::<Vulkan>() }.is_some_and(|d| {
            EXTENSIONS
                .iter()
                .all(|e| d.enabled_device_extensions().contains(e))
        })
    }

    fn create(&self, size: Size<DevicePixels>) -> Result<Arc<dyn ImageTexture>> {
        let max = self.device.limits().max_texture_dimension_2d as i32;
        ensure!(
            (1..=max).contains(&size.width.0) && (1..=max).contains(&size.height.0),
            "invalid texture size"
        );
        let texture = allocate_texture(
            &self.device,
            &self.queue,
            wgpu::Extent3d {
                width: size.width.0 as u32,
                height: size.height.0 as u32,
                depth_or_array_layers: 1,
            },
        );
        Ok(Arc::new(Image {
            frames: Arc::default(),
            staging: parking_lot::Mutex::new(wgpu::util::StagingBelt::new(
                (*self.device).clone(),
                1024 * 1024,
            )),
            device: self.device.clone(),
            queue: self.queue.clone(),
            texture,
        }))
    }
}

fn allocate_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: wgpu::Extent3d,
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("dynamic image"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    // Make initialization visible to wgpu before native commands access it.
    queue.write_texture(
        texture.as_image_copy(),
        &[0; 4],
        wgpu::TexelCopyBufferLayout::default(),
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    texture
}

// HERDR: a DMA-BUF producer can finish two frames between display ticks.
// Preserve the first for the next draw. If the producer gets further ahead,
// coalesce into the newer slot. Only the producer can advance the tail.
#[derive(Default)]
struct FrameQueue {
    spare_is_latest: bool,
    pending: u8,
}

impl FrameQueue {
    fn target(&self, large: bool) -> bool {
        self.spare_is_latest ^ (large && self.pending == 1)
    }

    fn submit(&mut self, spare: bool) {
        if spare != self.spare_is_latest {
            self.pending += 1;
            self.spare_is_latest = spare;
        } else {
            self.pending = self.pending.max(1);
        }
    }

    fn present(&mut self) -> bool {
        let spare = self.spare_is_latest ^ (self.pending == 2);
        self.pending = self.pending.saturating_sub(1);
        spare
    }
}

#[derive(Default)]
pub(crate) struct Frames {
    queue: parking_lot::Mutex<FrameQueue>,
    spare: std::sync::OnceLock<(wgpu::Texture, wgpu::TextureView)>,
}

impl Frames {
    pub(crate) fn present(&self) -> Option<wgpu::TextureView> {
        if self.queue.lock().present() {
            return self.spare.get().map(|(_, view)| view.clone());
        }
        None
    }
}

pub(crate) struct Image {
    pub frames: Arc<Frames>,
    staging: parking_lot::Mutex<wgpu::util::StagingBelt>,
    pub device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    pub texture: wgpu::Texture,
}

impl Image {
    fn slot(&self, spare: bool) -> &wgpu::Texture {
        if !spare {
            return &self.texture;
        }
        &self
            .frames
            .spare
            .get_or_init(|| {
                let texture = allocate_texture(&self.device, &self.queue, self.texture.size());
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (texture, view)
            })
            .0
    }
}

impl ImageTexture for Image {
    fn write(&self, region: Bounds<DevicePixels>, bytes: &[u8]) -> Result<()> {
        let width = region.size.width.0 as u32;
        let height = region.size.height.0 as u32;
        let x = region.origin.x.0 as u32;
        let y = region.origin.y.0 as u32;
        ensure!(
            width > 0
                && height > 0
                && x.checked_add(width)
                    .is_some_and(|v| v <= self.texture.width())
                && y.checked_add(height)
                    .is_some_and(|v| v <= self.texture.height())
                && bytes.len() == width as usize * height as usize * 4,
            "invalid BGRA upload"
        );
        // Small packed patches update the newest complete frame in place.
        let spare = self.frames.queue.lock().spare_is_latest;
        let destination = wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x, y, z: 0 },
            ..self.slot(spare).as_image_copy()
        };
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let row = width * 4;
        let mut layout = wgpu::TexelCopyBufferLayout {
            bytes_per_row: Some(row),
            ..Default::default()
        };
        if bytes.len() < 512 * 1024 {
            self.queue.write_texture(destination, bytes, layout, extent);
            return Ok(());
        }
        // Reuse mapped upload buffers for large repaints. Queue writes
        // would allocate a full 4K staging buffer on every scroll frame.
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let stride = row.next_multiple_of(align);
        let mut belt = self.staging.lock();
        let slice = belt.allocate(
            wgpu::BufferSize::new(u64::from(stride) * u64::from(height)).unwrap(),
            wgpu::BufferSize::new(u64::from(align)).unwrap(),
        );
        {
            let mut mapped = slice.get_mapped_range_mut()?;
            if stride == row {
                mapped.copy_from_slice(bytes);
            } else {
                for (i, line) in bytes.chunks_exact(row as usize).enumerate() {
                    let start = i * stride as usize;
                    mapped
                        .slice(start..start + line.len())
                        .copy_from_slice(line);
                }
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        layout.offset = slice.offset();
        layout.bytes_per_row = Some(stride);
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: slice.buffer(),
                layout,
            },
            destination,
            extent,
        );
        belt.finish_and_recall_on_submit(&encoder);
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    fn import(&self, plane: DmaBuf) -> Result<()> {
        let size = self.texture.size();
        ensure!(plane.stride >= 4 * size.width, "short DMA-BUF row");
        // Switching slots needs a complete blit since the previous damage
        // may be in the other slot. Keep small patches on the current slot.
        let large = plane.damage.is_none_or(|[_, _, w, h]| {
            i64::from(w) * i64::from(h) >= i64::from(size.width) * i64::from(size.height) / 4
        });
        let (slot, damage) = {
            let queue = self.frames.queue.lock();
            let slot = queue.target(large);
            let damage = if slot == queue.spare_is_latest {
                plane.damage
            } else {
                None
            };
            (slot, damage)
        };
        let target_texture = self.slot(slot);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: target_texture,
                selector: None,
                state: wgpu::TextureUses::COPY_DST,
            }),
        );
        // wgpu forbids mixing native and tracked operations in a
        // single encoder. Submit both atomically to preserve ordering.
        let transition = encoder.finish();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // SAFETY: wgpu owns the destination and its layout transitions.
        // Record into wgpu's encoder, never submit directly to its queue.
        // Keep the import alive until this specific submission completes.
        let source = unsafe {
            let device = self.device.as_hal::<Vulkan>().context("not Vulkan")?;
            let target = target_texture
                .as_hal::<Vulkan>()
                .context("missing Vulkan texture")?;
            let source = Source::new(&device, size, plane)?;
            encoder.as_hal_mut::<Vulkan, _, _>(|raw| -> Result<()> {
                let cmd = raw.context("missing Vulkan command buffer")?.raw_handle();
                source.copy(
                    cmd,
                    device.queue_family_index(),
                    target.raw_handle(),
                    size,
                    damage,
                );
                Ok(())
            })?;
            source
        };
        let index = self.queue.submit([transition, encoder.finish()]);
        // The next GPUI draw uses the same queue. Publish after submission
        // so it cannot sample a slot before its copy has been enqueued.
        self.frames.queue.lock().submit(slot);
        self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        })?;
        drop(source);
        Ok(())
    }
}

struct Source {
    device: ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
}

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: either never submitted or the copy has finished.
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl Source {
    unsafe fn new(
        hal: &wgpu::hal::vulkan::Device,
        size: wgpu::Extent3d,
        plane: DmaBuf,
    ) -> Result<Self> {
        let device = hal.raw_device();
        let instance = hal.shared_instance().raw_instance();
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let format = if plane.bgra {
            vk::Format::B8G8R8A8_UNORM
        } else {
            vk::Format::R8G8B8A8_UNORM
        };
        let layouts = [vk::SubresourceLayout::default()
            .offset(plane.offset)
            .row_pitch(plane.stride.into())];
        let mut drm = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(plane.modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: size.width,
                height: size.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut external)
            .push_next(&mut drm);
        // SAFETY: the handle is borrowed until allocation succeeds. A
        // successful import consumes the fd and is owned by Source thereafter.
        unsafe {
            // The producer and the renderer can use different GPUs. Query
            // this exact modifier on the destination before importing it.
            let mut modifier = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                .drm_format_modifier(plane.modifier)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let mut dma = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle);
            let query = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(info.tiling)
                .usage(info.usage)
                .push_next(&mut modifier)
                .push_next(&mut dma);
            let mut external = vk::ExternalImageFormatProperties::default();
            let mut result = vk::ImageFormatProperties2::default().push_next(&mut external);
            instance.get_physical_device_image_format_properties2(
                hal.raw_physical_device(),
                &query,
                &mut result,
            )?;
            ensure!(
                external
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE),
                "unsupported DMA-BUF modifier"
            );
            let mut properties = vk::MemoryFdPropertiesKHR::default();
            ash::khr::external_memory_fd::Device::new(instance, device).get_memory_fd_properties(
                handle,
                plane.fd.as_raw_fd(),
                &mut properties,
            )?;
            let mut source = Source {
                device: device.clone(),
                image: device.create_image(&info, None)?,
                memory: vk::DeviceMemory::null(),
            };
            let requirements = device.get_image_memory_requirements(source.image);
            let types = requirements.memory_type_bits & properties.memory_type_bits;
            ensure!(types != 0, "DMA-BUF incompatible with this Vulkan device");
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(handle)
                .fd(plane.fd.as_raw_fd());
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(source.image);
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(types.trailing_zeros())
                .push_next(&mut import)
                .push_next(&mut dedicated);
            source.memory = device.allocate_memory(&alloc, None)?;
            let _ = plane.fd.into_raw_fd();
            device.bind_image_memory(source.image, source.memory, 0)?;
            Ok(source)
        }
    }

    unsafe fn copy(
        &self,
        cmd: vk::CommandBuffer,
        family: u32,
        target: vk::Image,
        size: wgpu::Extent3d,
        damage: Option<[i32; 4]>,
    ) {
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let acquire = vk::ImageMemoryBarrier::default()
            .image(self.image)
            .subresource_range(range)
            .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .dst_queue_family_index(family)
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
        let release = vk::ImageMemoryBarrier::default()
            .image(self.image)
            .subresource_range(range)
            .src_queue_family_index(family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_READ);
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let (width, height) = (size.width as i32, size.height as i32);
        let [x, y, w, h] = damage
            .filter(|&[x, y, w, h]| {
                w > 0 && h > 0 && (0..=width - w).contains(&x) && (0..=height - h).contains(&y)
            })
            .unwrap_or([0, 0, width, height]);
        let offsets = [
            vk::Offset3D { x, y, z: 0 },
            vk::Offset3D {
                x: x + w,
                y: y + h,
                z: 1,
            },
        ];
        let blit = vk::ImageBlit::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .src_offsets(offsets)
            .dst_offsets(offsets);
        // SAFETY: the producer has finished writing and waits for our ack.
        // Return ownership before releasing the CEF callback.
        unsafe {
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[acquire],
            );
            self.device.cmd_blit_image(
                cmd,
                self.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                target,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::NEAREST,
            );
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[release],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FrameQueue;

    #[test]
    fn burst_keeps_first_and_latest_then_reuses_the_displayed_slot() {
        let mut q = FrameQueue::default();
        assert!(!q.target(true));
        q.submit(false);
        assert!(!q.target(false));
        assert!(q.target(true));
        q.submit(true);
        assert!(q.target(true));
        q.submit(true);
        assert!(!q.present());
        assert!(q.present());
        assert!(q.present());
        assert!(q.target(true));
    }

    #[test]
    fn presentation_during_import_does_not_replay_the_previous_frame() {
        let mut q = FrameQueue::default();
        q.submit(false);
        let spare = q.target(true);
        assert!(!q.present());
        q.submit(spare);
        assert!(q.present());
        q.submit(true);
        assert!(!q.target(true));
        q.submit(false);
        assert!(q.present());
        assert!(!q.present());
    }
}
