/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! `RenderUnix` is a `Render` implementation for Unix-based
//! platforms. It implements an OpenGL mechanism shared by Linux and
//! many of the BSD flavors.
//!
//! Internally it uses GStreamer's *glsinkbin* element as *videosink*
//! wrapping the *appsink* from the Player. And the shared frames are
//! mapped as texture IDs.

use std::sync::{Arc, Mutex, MutexGuard};

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

use gstreamer_gl::prelude::*;
use malloc_size_of_derive::MallocSizeOf;
use servo_media_gstreamer_render::Render;
use servo_media_player::PlayerError;
use servo_media_player::context::{GlApi, GlContext, NativeDisplay, PlayerGLContext};
use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData};

#[cfg(target_os = "windows")]
mod d3d11_context {
    use std::{
        collections::HashMap,
        ffi::c_void,
        mem::MaybeUninit,
        sync::{mpsc, Arc, Mutex},
    };

    use glib::translate::{ToGlibPtr, ToGlibPtrMut};
    use gstreamer::prelude::*;
    use gstreamer_gl::prelude::*;
    use malloc_size_of_derive::MallocSizeOf;
    use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData};
    use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    unsafe extern "C" {
        fn gst_d3d11_device_new_wrapped(device: *mut c_void) -> *mut c_void;
        fn gst_d3d11_context_new(device: *mut c_void) -> *mut gstreamer::ffi::GstContext;
        fn gst_is_d3d11_memory(memory: *mut gstreamer::ffi::GstMemory) -> glib::ffi::gboolean;
        fn gst_d3d11_memory_get_resource_handle(
            memory: *mut gstreamer::ffi::GstMemory,
        ) -> *mut c_void;
        fn gst_d3d11_memory_get_texture_desc(
            memory: *mut gstreamer::ffi::GstMemory,
            desc: *mut D3D11_TEXTURE2D_DESC,
        ) -> glib::ffi::gboolean;
        fn gst_d3d11_memory_get_subresource_index(
            memory: *mut gstreamer::ffi::GstMemory,
        ) -> u32;
    }

    unsafe extern "C" {
        fn servo_media_wgl_dx_interop_supported() -> i32;
        fn servo_media_wgl_dx_import_texture(
            interop_device: *mut c_void,
            d3d11_resource: *mut c_void,
            texture_id: *mut u32,
            interop_object: *mut *mut c_void,
        ) -> i32;
        fn servo_media_wgl_dx_lock_texture(
            interop_device: *mut c_void,
            interop_object: *mut c_void,
        ) -> i32;
        fn servo_media_wgl_dx_unlock_texture(
            interop_device: *mut c_void,
            interop_object: *mut c_void,
        ) -> i32;
        fn servo_media_wgl_dx_destroy_texture(
            interop_object: *mut c_void,
            texture_id: u32,
        ) -> i32;
        fn servo_media_wgl_dx_add_ref_resource(resource: *mut c_void);
        fn servo_media_wgl_dx_release_resource(resource: *mut c_void);
    }

    fn enable_native_video(pipeline: &gstreamer::Element) -> Result<(), String> {
        let flags_property = pipeline
            .find_property("flags")
            .ok_or_else(|| "GstPlay pipeline does not expose its native-video flags".to_owned())?;
        let mut flags_value = glib::Value::from_type(flags_property.value_type());
        let object = pipeline.as_ptr().cast::<glib::gobject_ffi::GObject>();

        // GST_PLAY_FLAG_NATIVE_VIDEO is bit 6 in GstPlayFlags. Setting it
        // prevents playsink from inserting videoconvert/videoscale before the
        // D3D11 sink bin, which would otherwise force a GPU readback.
        const GST_PLAY_FLAG_NATIVE_VIDEO: u32 = 1 << 6;
        unsafe {
            glib::gobject_ffi::g_object_get_property(
                object,
                c"flags".as_ptr(),
                flags_value.to_glib_none_mut().0,
            );
            let flags = glib::gobject_ffi::g_value_get_flags(flags_value.to_glib_none().0);
            glib::gobject_ffi::g_value_set_flags(
                flags_value.to_glib_none_mut().0,
                flags | GST_PLAY_FLAG_NATIVE_VIDEO,
            );
            glib::gobject_ffi::g_object_set_property(
                object,
                c"flags".as_ptr(),
                flags_value.to_glib_none().0,
            );
        }

        Ok(())
    }

    /// Shares Surfman's D3D11 device with GStreamer and installs a GPU-only
    /// D3D11 upload/conversion path before the appsink.
    pub(super) fn configure_pipeline(
        pipeline: &gstreamer::Element,
        appsink: &gstreamer::Element,
    ) -> Result<bool, String> {
        for factory in ["d3d11upload", "d3d11convert"] {
            if gstreamer::ElementFactory::find(factory).is_none() {
                log::warn!("GStreamer {factory} is unavailable; using the GL upload fallback");
                return Ok(false);
            }
        }

        let Some(device) = servo_media_player::context::wgl_d3d11_device() else {
            log::warn!("Surfman's D3D11 device is unavailable; using the GL upload fallback");
            return Ok(false);
        };

        // SAFETY: Surfman owns this ID3D11Device for the lifetime of the
        // rendering context. gst_d3d11_device_new_wrapped takes a reference.
        let gst_device = unsafe {
            gst_d3d11_device_new_wrapped(device.d3d11_device as *mut c_void)
        };
        if gst_device.is_null() {
            return Err("gst_d3d11_device_new_wrapped returned null".to_owned());
        }

        // gst_d3d11_context_new retains the GstD3D11Device.
        let context = unsafe { gst_d3d11_context_new(gst_device) };
        unsafe { gstreamer::ffi::gst_object_unref(gst_device.cast()) };
        if context.is_null() {
            return Err("gst_d3d11_context_new returned null".to_owned());
        }
        let context: gstreamer::Context = unsafe { glib::translate::from_glib_full(context) };

        let upload = gstreamer::ElementFactory::make("d3d11upload")
            .build()
            .map_err(|error| format!("d3d11upload creation failed: {error}"))?;
        let convert = gstreamer::ElementFactory::make("d3d11convert")
            .build()
            .map_err(|error| format!("d3d11convert creation failed: {error}"))?;
        let caps_filter = gstreamer::ElementFactory::make("capsfilter")
            .build()
            .map_err(|error| format!("D3D11 capsfilter creation failed: {error}"))?;

        let caps = gstreamer::Caps::builder("video/x-raw")
            .features(["memory:D3D11Memory"])
            .field("format", "BGRA")
            .build();
        caps_filter.set_property("caps", caps.clone());

        let filter = gstreamer::Bin::new();
        filter
            .add_many([&upload, &convert, &caps_filter, appsink])
            .map_err(|error| format!("D3D11 video sink bin setup failed: {error}"))?;
        upload
            .link(&convert)
            .and_then(|()| convert.link(&caps_filter))
            .and_then(|()| caps_filter.link(appsink))
            .map_err(|error| format!("D3D11 video sink linking failed: {error}"))?;

        let sink_pad = upload
            .static_pad("sink")
            .ok_or_else(|| "d3d11upload has no sink pad".to_owned())?;
        let ghost_sink = gstreamer::GhostPad::with_target(&sink_pad)
            .map_err(|error| format!("D3D11 sink ghost pad failed: {error}"))?;
        filter
            .add_pad(&ghost_sink)
            .map_err(|error| format!("D3D11 sink ghost pad setup failed: {error}"))?;

        enable_native_video(pipeline)?;
        appsink.set_property("caps", caps);
        pipeline.set_property("video-sink", &filter);
        pipeline.set_context(&context);

        Ok(true)
    }

    /// Tests WGL_NV_DX_interop on the dedicated shared GL context thread.
    pub(super) fn is_interop_supported(gl_context: &gstreamer_gl::GLContext) -> bool {
        let (sender, receiver) = mpsc::sync_channel(1);
        gl_context.thread_add(move |_| {
            // SAFETY: The dedicated shared GL context is current on this callback thread.
            let supported = unsafe { servo_media_wgl_dx_interop_supported() } != 0;
            if sender.send(supported).is_err() {
                log::debug!("WGL interop capability receiver was dropped");
            }
        });
        receiver.recv().unwrap_or(false)
    }

    pub(super) type TextureCache = Arc<Mutex<HashMap<usize, Arc<InteropTexture>>>>;

    pub(super) fn new_texture_cache() -> TextureCache {
        Arc::new(Mutex::new(HashMap::new()))
    }

    /// Converts one D3D11 frame into a cached WGL interop texture. Registration
    /// is performed once per D3D11 resource; frames only lock/unlock the cached
    /// object, avoiding per-frame unregister leaks on affected AMD drivers.
    pub(super) fn build_frame(
        sample: &gstreamer::Sample,
        gl_context: &gstreamer_gl::GLContext,
        texture_cache: &TextureCache,
    ) -> Result<Option<VideoFrame>, String> {
        let caps = sample
            .caps()
            .ok_or_else(|| "D3D11 video sample has no caps".to_owned())?;
        let info = gstreamer_video::VideoInfo::from_caps(caps)
            .map_err(|error| format!("Invalid D3D11 video caps: {error}"))?;
        let buffer = sample
            .buffer_owned()
            .ok_or_else(|| "D3D11 video sample has no buffer".to_owned())?;
        if buffer.n_memory() != 1 {
            return Err(format!(
                "D3D11 video buffer must contain exactly one memory block (found {})",
                buffer.n_memory()
            ));
        }
        let memory = buffer.peek_memory(0);
        // GStreamer's C mapping and D3D11 helpers require a mutable GstMemory pointer
        // even though peek_memory exposes a shared Rust reference.
        let memory_ptr = memory.as_ptr() as *mut gstreamer::ffi::GstMemory;

        if unsafe { gst_is_d3d11_memory(memory_ptr) } == 0 {
            return Ok(None);
        }

        let mut desc = MaybeUninit::<D3D11_TEXTURE2D_DESC>::zeroed();
        let desc_ptr = desc.as_mut_ptr();
        if unsafe { gst_d3d11_memory_get_texture_desc(memory_ptr, desc_ptr) } == 0 {
            return Err("GStreamer could not read the D3D11 texture description".to_owned());
        }
        let desc = unsafe { desc.assume_init() };
        let subresource = unsafe { gst_d3d11_memory_get_subresource_index(memory_ptr) };

        if desc.Width != info.width() ||
            desc.Height != info.height() ||
            desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM ||
            desc.ArraySize != 1 ||
            desc.MipLevels != 1 ||
            desc.SampleDesc.Count != 1 ||
            subresource != 0
        {
            return Err(format!(
                "D3D11 output does not match the negotiated single-slice BGRA frame (texture={}x{}, frame={}x{}, format={:?}, array_size={}, mip_levels={}, samples={}, subresource={subresource})",
                desc.Width,
                desc.Height,
                info.width(),
                info.height(),
                desc.Format,
                desc.ArraySize,
                desc.MipLevels,
                desc.SampleDesc.Count
            ));
        }

        let resource = unsafe { gst_d3d11_memory_get_resource_handle(memory_ptr) };
        if resource.is_null() {
            return Err("GStreamer returned a null D3D11 resource".to_owned());
        }

        // GST_MAP_D3D11 asks GStreamer to synchronize the GPU resource without
        // downloading it to system memory.
        let mut map_info = MaybeUninit::<gstreamer::ffi::GstMapInfo>::zeroed();
        let map_info_ptr = map_info.as_mut_ptr();
        let map_flags = gstreamer::ffi::GST_MAP_READ | (1 << 17);
        if unsafe { gstreamer::ffi::gst_memory_map(memory_ptr, map_info_ptr, map_flags) } == 0 {
            return Err("Could not synchronize the D3D11 video memory".to_owned());
        }
        unsafe { gstreamer::ffi::gst_memory_unmap(memory_ptr, map_info_ptr) };

        let Some(interop_device) = servo_media_player::context::wgl_d3d11_device()
            .map(|device| device.gl_dx_interop_device)
        else {
            return Err("Surfman WGL/D3D11 interop device is unavailable".to_owned());
        };

        let resource_address = resource as usize;
        let texture = {
            let mut cache = texture_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(texture) = cache.get(&resource_address) {
                lock_cached_texture(texture)?;
                Arc::clone(texture)
            } else {
                let texture = register_texture(
                    resource_address,
                    interop_device,
                    gl_context.clone(),
                )?;
                // The cache keeps a COM reference after the GstBuffer returns
                // to its pool, so the registered resource cannot be destroyed
                // while the WGL interop object is still cached.
                unsafe { servo_media_wgl_dx_add_ref_resource(resource) };
                cache.insert(resource_address, Arc::clone(&texture));
                if cache.len() > 64 {
                    let unused_resource = cache.iter().find_map(|(key, cached_texture)| {
                        (*key != resource_address && Arc::strong_count(cached_texture) == 1)
                            .then_some(*key)
                    });
                    if let Some(unused_resource) = unused_resource {
                        if let Some(evicted_texture) = cache.remove(&unused_resource) {
                            drop(evicted_texture);
                        }
                    }
                }
                texture
            }
        };

        let Some(frame) = VideoFrame::new(
            info.width() as i32,
            info.height() as i32,
            Arc::new(D3D11GStreamerBuffer {
                buffer,
                texture: Arc::clone(&texture),
            }),
        ) else {
            // The interop object was locked before constructing the Servo frame.
            // If the buffer cannot expose its texture, release that lock explicitly:
            // the cache retains its Arc and therefore would not run Drop here.
            if let Err(error) = unlock_cached_texture(&texture) {
                log::warn!("Could not unlock rejected D3D11 video frame: {error}");
            }
            return Err("Could not create Servo video frame from D3D11 texture".to_owned());
        };

        Ok(Some(frame))
    }

    fn register_texture(
        resource_address: usize,
        interop_device: usize,
        gl_context: gstreamer_gl::GLContext,
    ) -> Result<Arc<InteropTexture>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        gl_context.thread_add(move |_| {
            let mut texture_id = 0;
            let mut interop_object = std::ptr::null_mut();
            // SAFETY: thread_add makes the shared WGL context current.
            let imported = unsafe {
                servo_media_wgl_dx_import_texture(
                    interop_device as *mut c_void,
                    resource_address as *mut c_void,
                    &mut texture_id,
                    &mut interop_object,
                )
            };
            let result = if imported != 0 {
                Some((texture_id, interop_object as usize))
            } else {
                None
            };
            if sender.send(result).is_err() {
                log::debug!("WGL texture registration receiver was dropped");
            }
        });

        let Some((texture_id, interop_object)) = receiver
            .recv()
            .map_err(|error| format!("WGL texture registration callback failed: {error}"))?
        else {
            return Err("WGL_NV_DX_interop could not register the D3D11 texture".to_owned());
        };

        Ok(Arc::new(InteropTexture {
            resource: resource_address,
            texture_id,
            interop_device,
            interop_object,
            // import_texture registers and locks the WGL object before returning.
            lock_count: Mutex::new(1),
            gl_context,
        }))
    }

    // WGL interop objects are not recursively lockable. Multiple Servo frames
    // can still reference the same pooled GstMemory concurrently, so share one
    // native lock until the last frame releases it.
    fn lock_cached_texture(texture: &InteropTexture) -> Result<(), String> {
        let mut lock_count = texture
            .lock_count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *lock_count > 0 {
            *lock_count = lock_count
                .checked_add(1)
                .ok_or_else(|| "D3D11 texture lock reference count overflow".to_owned())?;
            return Ok(());
        }

        let interop_device = texture.interop_device;
        let interop_object = texture.interop_object;
        let gl_context = texture.gl_context.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        gl_context.thread_add(move |_| {
            // SAFETY: thread_add makes the shared WGL context current.
            let locked = unsafe {
                servo_media_wgl_dx_lock_texture(
                    interop_device as *mut c_void,
                    interop_object as *mut c_void,
                )
            };
            if sender.send(locked).is_err() {
                log::debug!("WGL texture lock receiver was dropped");
            }
        });
        if receiver
            .recv()
            .map_err(|error| format!("WGL texture lock callback failed: {error}"))? == 0
        {
            return Err("WGL_NV_DX_interop could not lock the cached D3D11 texture".to_owned());
        }
        *lock_count = 1;
        Ok(())
    }

    fn unlock_cached_texture(texture: &InteropTexture) -> Result<(), String> {
        let mut lock_count = texture
            .lock_count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *lock_count == 0 {
            return Err("Attempted to unlock a D3D11 texture with no active frame references".to_owned());
        }
        if *lock_count > 1 {
            *lock_count -= 1;
            return Ok(());
        }

        let interop_device = texture.interop_device;
        let interop_object = texture.interop_object;
        let gl_context = texture.gl_context.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        gl_context.thread_add(move |_| {
            // SAFETY: thread_add makes the shared WGL context current.
            let unlocked = unsafe {
                servo_media_wgl_dx_unlock_texture(
                    interop_device as *mut c_void,
                    interop_object as *mut c_void,
                )
            };
            if sender.send(unlocked).is_err() {
                log::debug!("WGL texture unlock receiver was dropped");
            }
        });
        if receiver
            .recv()
            .map_err(|error| format!("WGL texture unlock callback failed: {error}"))? == 0
        {
            return Err("Could not unlock a WGL/D3D11 video texture".to_owned());
        }
        *lock_count = 0;
        Ok(())
    }

    #[derive(MallocSizeOf)]
    pub(super) struct InteropTexture {
        resource: usize,
        texture_id: u32,
        interop_device: usize,
        interop_object: usize,
        #[ignore_malloc_size_of = "active Servo frame references sharing the WGL lock"]
        lock_count: Mutex<usize>,
        #[ignore_malloc_size_of = "GStreamer GL context"]
        gl_context: gstreamer_gl::GLContext,
    }

    impl Drop for InteropTexture {
        fn drop(&mut self) {
            let resource = self.resource;
            let interop_device = self.interop_device;
            let interop_object = self.interop_object;
            let texture_id = self.texture_id;
            // A failed frame unlock leaves the native WGL object locked even
            // though the Rust frame reference is gone. Recover that lock on
            // the GL thread before unregistering the object.
            let lock_count = self
                .lock_count
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let needs_unlock = *lock_count > 0;
            if *lock_count > 1 {
                log::error!(
                    "Destroying a D3D11 texture with {} outstanding frame lock references",
                    *lock_count
                );
            }

            // Do not block a Servo/GStreamer teardown thread waiting for the
            // GL thread. The closure owns the final COM reference and releases
            // it only after WGL has successfully unlocked and unregistered the
            // texture. If the GL context is already shutting down, retaining
            // the native objects is safer than freeing a resource still used
            // by the driver.
            self.gl_context.clone().thread_add(move |_| {
                // SAFETY: thread_add makes the shared WGL context current.
                let unlocked = if needs_unlock {
                    unsafe {
                        servo_media_wgl_dx_unlock_texture(
                            interop_device as *mut c_void,
                            interop_object as *mut c_void,
                        )
                    }
                } else {
                    1
                };
                if unlocked == 0 {
                    log::error!(
                        "Could not unlock a WGL/D3D11 texture during final cleanup; retaining its interop and COM resources"
                    );
                    return;
                }

                // SAFETY: the interop object is now unlocked on its owning GL thread.
                let destroyed = unsafe {
                    servo_media_wgl_dx_destroy_texture(
                        interop_object as *mut c_void,
                        texture_id,
                    )
                };
                if destroyed != 0 {
                    if needs_unlock {
                        log::warn!("Recovered a WGL/D3D11 texture lock during final cleanup");
                    }
                    // SAFETY: this is the cache's matching AddRef, performed
                    // after successful WGL unregister and texture deletion.
                    unsafe { servo_media_wgl_dx_release_resource(resource as *mut c_void) };
                } else {
                    log::error!(
                        "Could not unregister a cached WGL/D3D11 texture; retaining its COM reference"
                    );
                }
            });
        }
    }
    #[derive(MallocSizeOf)]
    struct D3D11GStreamerBuffer {
        #[ignore_malloc_size_of = "GStreamer owns the underlying D3D11 memory"]
        buffer: gstreamer::Buffer,
        #[ignore_malloc_size_of = "shared WGL interop cache owns this GPU texture"]
        texture: Arc<InteropTexture>,
    }

    impl Buffer for D3D11GStreamerBuffer {
        fn to_vec(&self) -> Option<VideoFrameData> {
            Some(VideoFrameData::Texture(self.texture.texture_id))
        }
    }

    impl Drop for D3D11GStreamerBuffer {
        fn drop(&mut self) {
            if self.buffer.n_memory() == 0 {
                log::warn!("A WGL interop video frame lost its backing GStreamer memory before release");
            }
            if let Err(error) = unlock_cached_texture(&self.texture) {
                log::warn!("{error}");
            }
        }
    }

    #[derive(MallocSizeOf)]
    struct CpuGStreamerBuffer {
        #[ignore_malloc_size_of = "GStreamer owns the mapped video frame"]
        frame: gstreamer_video::VideoFrame<gstreamer_video::video_frame::Readable>,
        stride: usize,
        row_bytes: usize,
        height: usize,
    }

    fn pack_cpu_video_rows(
        data: &[u8],
        stride: usize,
        row_bytes: usize,
        height: usize,
    ) -> Option<Vec<u8>> {
        if stride == 0 || row_bytes == 0 || row_bytes > stride || height == 0 {
            return None;
        }

        let required_size = stride.checked_mul(height)?;
        let packed_size = row_bytes.checked_mul(height)?;
        if data.len() < required_size {
            return None;
        }
        if stride == row_bytes {
            return Some(data[..required_size].to_vec());
        }

        let mut packed = Vec::with_capacity(packed_size);
        for row in data[..required_size].chunks_exact(stride) {
            packed.extend_from_slice(&row[..row_bytes]);
        }
        (packed.len() == packed_size).then_some(packed)
    }

    impl Buffer for CpuGStreamerBuffer {
        fn to_vec(&self) -> Option<VideoFrameData> {
            let data = self.frame.plane_data(0).ok()?;
            let packed = pack_cpu_video_rows(data, self.stride, self.row_bytes, self.height)?;
            Some(VideoFrameData::Raw(std::sync::Arc::new(packed)))
        }
    }

    #[cfg(test)]
    mod cpu_video_tests {
        use super::pack_cpu_video_rows;

        #[test]
        fn packs_rows_without_padding() {
            assert_eq!(
                pack_cpu_video_rows(&[1, 2, 3, 4], 2, 2, 2),
                Some(vec![1, 2, 3, 4])
            );
        }

        #[test]
        fn removes_stride_padding_from_each_row() {
            assert_eq!(
                pack_cpu_video_rows(&[1, 2, 90, 91, 3, 4, 92, 93], 4, 2, 2),
                Some(vec![1, 2, 3, 4])
            );
        }

        #[test]
        fn rejects_invalid_layouts_and_short_buffers() {
            assert_eq!(pack_cpu_video_rows(&[1, 2], 0, 1, 1), None);
            assert_eq!(pack_cpu_video_rows(&[1, 2], 1, 2, 1), None);
            assert_eq!(pack_cpu_video_rows(&[1, 2], 2, 2, 0), None);
            assert_eq!(pack_cpu_video_rows(&[1, 2, 3], 2, 2, 2), None);
        }

        #[test]
        fn rejects_size_overflow() {
            assert_eq!(
                pack_cpu_video_rows(&[], usize::MAX, 1, 2),
                None
            );
        }
    }

    /// Downloads a D3D11 frame only when direct WGL interop is unsupported.
    pub(super) fn build_cpu_frame(sample: &gstreamer::Sample) -> Option<VideoFrame> {
        let buffer = sample.buffer_owned()?;
        let caps = sample.caps()?;
        let info = gstreamer_video::VideoInfo::from_caps(caps).ok()?;
        // The D3D11 sink negotiates BGRA explicitly. Do not reinterpret a
        // different four-byte format as BGRA in the CPU fallback.
        if info.format() != gstreamer_video::VideoFormat::Bgra {
            log::warn!(
                "Cannot map D3D11 fallback frame with unexpected pixel format {:?}",
                info.format()
            );
            return None;
        }
        let frame = gstreamer_video::VideoFrame::from_buffer_readable(buffer, &info).ok()?;
        let width = i32::try_from(info.width()).ok()?;
        let height = i32::try_from(info.height()).ok()?;
        let width_usize = usize::try_from(info.width()).ok()?;
        let height_usize = usize::try_from(info.height()).ok()?;
        if width == 0 || height == 0 {
            return None;
        }

        let stride = usize::try_from(*frame.plane_stride().first()?).ok()?;
        let row_bytes = width_usize.checked_mul(4)?;
        if stride == 0 || stride < row_bytes {
            return None;
        }
        stride.checked_mul(height_usize)?;
        row_bytes.checked_mul(height_usize)?;

        VideoFrame::new(
            width,
            height,
            std::sync::Arc::new(CpuGStreamerBuffer {
                frame,
                stride,
                row_bytes,
                height: height_usize,
            }),
        )
    }


}

#[derive(MallocSizeOf)]
struct GStreamerBuffer {
    is_external_oes: bool,
    #[ignore_malloc_size_of = "External Type"]
    frame: gstreamer_gl::GLVideoFrame<gstreamer_gl::gl_video_frame::Readable>,
}

impl Buffer for GStreamerBuffer {
    fn to_vec(&self) -> Option<VideoFrameData> {
        // packed formats are guaranteed to be in a single plane
        if self.frame.format() == gstreamer_video::VideoFormat::Rgba {
            let tex_id = self.frame.texture_id(0).ok()?;
            Some(if self.is_external_oes {
                VideoFrameData::OESTexture(tex_id)
            } else {
                VideoFrameData::Texture(tex_id)
            })
        } else {
            None
        }
    }
}

pub struct RenderUnix {
    display: gstreamer_gl::GLDisplay,
    app_context: gstreamer_gl::GLContext,
    #[cfg(target_os = "windows")]
    interop_context: Option<gstreamer_gl::GLContext>,
    #[cfg(target_os = "windows")]
    wgl_interop_available: bool,
    gst_context: Arc<Mutex<Option<gstreamer_gl::GLContext>>>,
    gl_upload: Arc<Mutex<Option<gstreamer::Element>>>,
    video_sink_setup: std::sync::atomic::AtomicBool,
    #[cfg(target_os = "windows")]
    d3d11_sink_enabled: std::sync::atomic::AtomicBool,
    #[cfg(target_os = "windows")]
    d3d11_texture_cache: d3d11_context::TextureCache,
}

impl RenderUnix {
    /// Tries to create a new intance of the `RenderUnix`
    ///
    /// # Arguments
    ///
    /// * `context` - is the PlayerContext trait object from application.
    pub fn new(app_gl_context: Box<dyn PlayerGLContext>) -> Option<RenderUnix> {
        // Check that we actually have the elements that we
        // need to make this work.
        gstreamer::ElementFactory::find("glsinkbin")?;
        gstreamer::ElementFactory::find("glupload")?;

        let display_native = app_gl_context.get_native_display();
        let gl_context = app_gl_context.get_gl_context();
        let gl_api = match app_gl_context.get_gl_api() {
            GlApi::OpenGL => gstreamer_gl::GLAPI::OPENGL,
            GlApi::OpenGL3 => gstreamer_gl::GLAPI::OPENGL3,
            GlApi::Gles1 => gstreamer_gl::GLAPI::GLES1,
            GlApi::Gles2 => gstreamer_gl::GLAPI::GLES2,
            GlApi::None => return None,
        };

        let (wrapped_context, display) = match gl_context {
            GlContext::Egl(context) => {
                let display = match display_native {
                    #[cfg(feature = "gl-egl")]
                    NativeDisplay::Egl(display_native) => {
                        unsafe { gstreamer_gl_egl::GLDisplayEGL::with_egl_display(display_native) }
                            .map(|display| display.upcast())
                            .ok()
                    },
                    #[cfg(feature = "gl-wayland")]
                    NativeDisplay::Wayland(display_native) => unsafe {
                        gstreamer_gl_wayland::GLDisplayWayland::with_display(display_native)
                    }
                    .map(|display| display.upcast())
                    .ok(),
                    _ => None,
                };

                RenderUnix::create_wrapped_context(
                    display,
                    context,
                    gstreamer_gl::GLPlatform::EGL,
                    gl_api,
                )
            },
            GlContext::Glx(context) => {
                let display = match display_native {
                    #[cfg(feature = "gl-x11")]
                    NativeDisplay::X11(display_native) => {
                        unsafe { gstreamer_gl_x11::GLDisplayX11::with_display(display_native) }
                            .map(|display| display.upcast())
                            .ok()
                    },
                    _ => None,
                };

                RenderUnix::create_wrapped_context(
                    display,
                    context,
                    gstreamer_gl::GLPlatform::GLX,
                    gl_api,
                )
            },
            GlContext::Cgl(context) => match display_native {
                NativeDisplay::Headless => RenderUnix::create_wrapped_context(
                    Some(gstreamer_gl::GLDisplay::new()),
                    context,
                    gstreamer_gl::GLPlatform::CGL,
                    gl_api,
                ),
                _ => (None, None),
            },
            GlContext::Wgl(context) => match display_native {
                NativeDisplay::Headless => RenderUnix::create_wrapped_context(
                    Some(gstreamer_gl::GLDisplay::new()),
                    context,
                    gstreamer_gl::GLPlatform::WGL,
                    gl_api,
                ),
                _ => (None, None),
            },
            GlContext::Unknown => (None, None),
        };

        match wrapped_context {
            Some(app_context) => {
                let Some(cat) = gstreamer::DebugCategory::get("servoplayer") else {
                    log::warn!("GStreamer debug category is unavailable; falling back to CPU video frames");
                    return None;
                };
                if app_context.activate(true).is_err() {
                    gstreamer::warning!(cat, "Couldn't activate the wrapped app GL context");
                    return None;
                }
                if let Err(error) = app_context.fill_info() {
                    gstreamer::warning!(
                        cat,
                        "Couldn't fill the wrapped app GL context; falling back to CPU video frames: {}",
                        error
                    );
                    return None;
                }
                let Some(display) = display else {
                    gstreamer::warning!(
                        cat,
                        "Wrapped app GL context has no matching display; falling back to CPU video frames"
                    );
                    return None;
                };
                #[cfg(target_os = "windows")]
                let interop_context = {
                    let context = gstreamer_gl::GLContext::new(&display);
                    match context.create(Some(&app_context)) {
                        Ok(()) => Some(context),
                        Err(error) => {
                            log::warn!("Could not create a dedicated shared WGL media context: {error}");
                            None
                        },
                    }
                };

                #[cfg(target_os = "windows")]
                let wgl_interop_available = interop_context
                    .as_ref()
                    .is_some_and(d3d11_context::is_interop_supported);
                #[cfg(target_os = "windows")]
                if !wgl_interop_available {
                    log::warn!("WGL_NV_DX_interop is unavailable on the active driver; D3D11 video will use a system-memory fallback");
                }

                Some(RenderUnix {
                    display,
                    app_context,
                    #[cfg(target_os = "windows")]
                    interop_context,
                    #[cfg(target_os = "windows")]
                    wgl_interop_available,
                    gst_context: Arc::new(Mutex::new(None)),
                    gl_upload: Arc::new(Mutex::new(None)),
                    video_sink_setup: std::sync::atomic::AtomicBool::new(false),
                    #[cfg(target_os = "windows")]
                    d3d11_sink_enabled: std::sync::atomic::AtomicBool::new(false),
                    #[cfg(target_os = "windows")]
                    d3d11_texture_cache: d3d11_context::new_texture_cache(),
                })
            },
            _ => None,
        }
    }

    fn create_wrapped_context(
        display: Option<gstreamer_gl::GLDisplay>,
        handle: usize,
        platform: gstreamer_gl::GLPlatform,
        api: gstreamer_gl::GLAPI,
    ) -> (
        Option<gstreamer_gl::GLContext>,
        Option<gstreamer_gl::GLDisplay>,
    ) {
        match display {
            Some(display) => {
                let wrapped_context = unsafe {
                    gstreamer_gl::GLContext::new_wrapped(&display, handle, platform, api)
                };
                (wrapped_context, Some(display))
            },
            _ => (None, None),
        }
    }
}

impl Render for RenderUnix {
    fn is_gl(&self) -> bool {
        true
    }

    fn build_frame(&self, sample: gstreamer::Sample) -> Option<VideoFrame> {
        #[cfg(target_os = "windows")]
        if self.d3d11_sink_enabled.load(std::sync::atomic::Ordering::Acquire) {
            if !self.wgl_interop_available {
                return d3d11_context::build_cpu_frame(&sample);
            }
            let Some(interop_context) = self.interop_context.as_ref() else {
                return d3d11_context::build_cpu_frame(&sample);
            };
            match d3d11_context::build_frame(
                &sample,
                interop_context,
                &self.d3d11_texture_cache,
            ) {
                Ok(Some(frame)) => return Some(frame),
                Ok(None) => {
                    log::warn!("The D3D11 video sink received a non-D3D11 buffer; mapping it through system memory");
                },
                Err(error) => {
                    static CPU_FALLBACK_REPORTED: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !CPU_FALLBACK_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        log::warn!("Direct D3D11-to-WGL video import is unavailable; using a system-memory fallback: {error}");
                    }
                },
            }
            return d3d11_context::build_cpu_frame(&sample);
        }

        {
            let mut gst_context = lock_unpoisoned(&self.gst_context);
            if gst_context.is_none() {
                let gl_upload = lock_unpoisoned(&self.gl_upload);
                if let Some(gl_upload) = gl_upload.as_ref() {
                    if let Some(context) =
                        gl_upload.property::<Option<gstreamer_gl::GLContext>>("context")
                    {
                        *gst_context = Some(context);
                    }
                }
            }
        }

        let buffer = sample.buffer_owned()?;
        let caps = sample.caps()?;

        let is_external_oes = caps
            .structure(0)
            .and_then(|s| {
                s.get::<&str>("texture-target").ok().and_then(|target| {
                    if target == "external-oes" {
                        Some(s)
                    } else {
                        None
                    }
                })
            })
            .is_some();

        let info = match gstreamer_video::VideoInfo::from_caps(caps) {
            Ok(info) => info,
            Err(error) => {
                static INVALID_CAPS_REPORTED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !INVALID_CAPS_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::error!("Could not parse negotiated GL video frame caps: {error}");
                }
                return None;
            },
        };
        if info.format() != gstreamer_video::VideoFormat::Rgba {
            static UNSUPPORTED_FORMAT_REPORTED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !UNSUPPORTED_FORMAT_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::error!(
                    "GStreamer GL renderer negotiated unsupported pixel format {:?}; Servo requires RGBA textures",
                    info.format()
                );
            }
            return None;
        }
        let frame = match gstreamer_gl::GLVideoFrame::from_buffer_readable(buffer, &info) {
            Ok(frame) => frame,
            Err(error) => {
                static GL_IMPORT_FAILURE_REPORTED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !GL_IMPORT_FAILURE_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::error!(
                        "Could not import negotiated GStreamer GL frame into Servo (texture_target={}, caps={}): {error:?}",
                        if is_external_oes { "external-oes" } else { "2D" },
                        caps
                    );
                }
                return None;
            },
        };
        VideoFrame::new(
            info.width() as i32,
            info.height() as i32,
            Arc::new(GStreamerBuffer {
                is_external_oes,
                frame,
            }),
        )
    }

    fn build_video_sink(
        &self,
        appsink: &gstreamer::Element,
        pipeline: &gstreamer::Element,
    ) -> Result<(), PlayerError> {
        if self.video_sink_setup.load(std::sync::atomic::Ordering::Acquire) {
            return Err(PlayerError::Backend(
                "render unix already setup the video sink".to_owned(),
            ));
        }

        // Decoder source caps alone do not prove that the renderer receives
        // GPU-backed frames: an intermediate converter may download them.
        // Observe the final appsink sink pad to report the memory feature
        // actually negotiated at the renderer boundary.
        if let Some(sink_pad) = appsink.static_pad("sink") {
            sink_pad.add_probe(
                gstreamer::PadProbeType::EVENT_DOWNSTREAM,
                |pad, info| {
                    if let Some(event) = info.event()
                        && let gstreamer::EventView::Caps(caps) = event.view()
                    {
                        let negotiated_caps = caps.caps().to_string();
                        let gpu_memory = [
                            "memory:D3D11Memory",
                            "memory:GLMemory",
                            "memory:VAMemory",
                            "memory:DMABuf",
                            "memory:IOSurface",
                        ]
                        .iter()
                        .find(|feature| negotiated_caps.contains(**feature));
                        if let Some(memory_feature) = gpu_memory {
                            log::info!(
                                "GStreamer renderer input negotiated GPU-backed frames ({memory_feature}) on {}: {}",
                                pad.name(),
                                negotiated_caps
                            );
                        } else {
                            log::warn!(
                                "GStreamer renderer input negotiated system-memory frames on {}: {}",
                                pad.name(),
                                negotiated_caps
                            );
                        }
                    }

                    gstreamer::PadProbeReturn::Ok
                },
            );
        }

        #[cfg(target_os = "windows")]
        if self.wgl_interop_available && self.interop_context.is_some() {
            match d3d11_context::configure_pipeline(pipeline, appsink) {
                Ok(true) => {
                    log::info!(
                        "GStreamer is using the shared Surfman D3D11 device and direct WGL texture interop"
                    );
                    self.d3d11_sink_enabled.store(true, std::sync::atomic::Ordering::Release);
                    self.video_sink_setup.store(true, std::sync::atomic::Ordering::Release);
                    return Ok(());
                },
                Ok(false) => log::warn!(
                    "GStreamer D3D11 video path is unavailable; using the shared GL upload path"
                ),
                Err(error) => log::warn!(
                    "Could not configure the shared GStreamer D3D11 video path: {error}; using the shared GL upload path"
                ),
            }
        } else {
            log::info!(
                "WGL_NV_DX_interop is unavailable; keeping the standard shared GL video path instead of enabling a D3D11 sink that would require CPU readback"
            );
        }

        let vsinkbin = gstreamer::ElementFactory::make("glsinkbin")
            .name("servo-media-vsink")
            .build()
            .map_err(|error| {
                PlayerError::Backend(format!("glupload creation failed: {error:?}"))
            })?;

        let caps = gstreamer::Caps::builder("video/x-raw")
            .features([gstreamer_gl::CAPS_FEATURE_MEMORY_GL_MEMORY])
            .field("format", gstreamer_video::VideoFormat::Rgba.to_str())
            .field(
                "texture-target",
                gstreamer::List::new(["2D", "external-oes"]),
            )
            .build();
        appsink.set_property("caps", caps);

        vsinkbin.set_property("sink", appsink);

        pipeline.set_property("video-sink", &vsinkbin);

        let bus = pipeline.bus().ok_or_else(|| {
            PlayerError::Backend("video pipeline does not expose a GStreamer bus".to_owned())
        })?;
        let display_ = self.display.clone();
        let context_ = self.app_context.clone();
        bus.set_sync_handler(move |_, msg| {
            if let gstreamer::MessageView::NeedContext(ctxt) = msg.view()
                && let Some(el) = msg
                    .src()
                    .and_then(|source| source.clone().downcast::<gstreamer::Element>().ok())
            {
                let context_type = ctxt.context_type();
                if context_type == *gstreamer_gl::GL_DISPLAY_CONTEXT_TYPE {
                    let ctxt = gstreamer::Context::new(context_type, true);
                    ctxt.set_gl_display(&display_);
                    el.set_context(&ctxt);
                } else if context_type == "gst.gl.app_context" {
                    let mut ctxt = gstreamer::Context::new(context_type, true);
                    if let Some(context) = ctxt.get_mut() {
                        context
                            .structure_mut()
                            .set_value("context", context_.to_send_value());
                        el.set_context(&ctxt);
                    }
                }
            }

            gstreamer::BusSyncReply::Pass
        });

        let sink_bin = vsinkbin
            .dynamic_cast::<gstreamer::Bin>()
            .map_err(|element| {
                PlayerError::Backend(format!(
                    "glsinkbin did not create a bin (received {})",
                    element.type_().name()
                ))
            })?;
        let mut iter = sink_bin.iterate_elements();
        let gl_upload = loop {
            match iter.next() {
                Ok(Some(element)) => {
                    if element
                        .factory()
                        .is_some_and(|factory| factory.name() == "glupload")
                    {
                        break Some(element);
                    }
                },
                Err(gstreamer::IteratorError::Resync) => iter.resync(),
                _ => break None,
            }
        };
        let Some(gl_upload) = gl_upload else {
            return Err(PlayerError::Backend(
                "glsinkbin did not expose the required glupload element".to_owned(),
            ));
        };
        // Record both sides of glupload. The decoder probe tells us what the
        // decoder produced, while the appsink probe tells us what Servo
        // consumed; these probes identify a system-memory conversion or a
        // failed DMA-BUF/IOSurface import in between those two boundaries.
        for pad_name in ["sink", "src"] {
            if let Some(pad) = gl_upload.static_pad(pad_name) {
                let upload_pad_name = pad_name.to_owned();
                pad.add_probe(
                    gstreamer::PadProbeType::EVENT_DOWNSTREAM,
                    move |pad, info| {
                        if let Some(event) = info.event()
                            && let gstreamer::EventView::Caps(caps) = event.view()
                        {
                            let negotiated_caps = caps.caps().to_string();
                            let has_gpu_memory = [
                                "memory:GLMemory",
                                "memory:DMABuf",
                                "memory:VAMemory",
                                "memory:IOSurface",
                                "memory:D3D11Memory",
                            ]
                            .iter()
                            .any(|feature| negotiated_caps.contains(feature));
                            if has_gpu_memory {
                                log::info!(
                                    "GStreamer glupload {} pad negotiated GPU-backed caps: {}",
                                    upload_pad_name,
                                    negotiated_caps
                                );
                            } else {
                                log::warn!(
                                    "GStreamer glupload {} pad negotiated system-memory caps: {}",
                                    upload_pad_name,
                                    negotiated_caps
                                );
                            }
                            log::debug!(
                                "GStreamer glupload {} pad name: {}",
                                upload_pad_name,
                                pad.name()
                            );
                        }
                        gstreamer::PadProbeReturn::Ok
                    },
                );
            }
        }

        *lock_unpoisoned(&self.gl_upload) = Some(gl_upload);
        self.video_sink_setup.store(true, std::sync::atomic::Ordering::Release);

        Ok(())
    }
}
