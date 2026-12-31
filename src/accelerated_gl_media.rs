/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use std::{cell::RefMut, sync::Once};

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use surfman::{Context, Device};

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
static INITIALIZE_GL_MEDIA: Once = Once::new();

/// Initialize Servo's GStreamer GL renderer from the active Surfman context.
///
/// This must run before Servo creates its media backend and first WebView.
/// The native context and display handles must belong to the same active
/// rendering device.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlContext, MediaNativeDisplay, Servo};
    use surfman::multi::connection::Connection;
    use surfman::multi::context::Context;
    use surfman::multi::device::Device;

    let api = gl_api(&device, &context);
    let Some(native_context) = (match (&*device, &*context) {
        (Device::Default(Device::Default(device)), Context::Default(Context::Default(context))) => {
            Some(device.native_context(context).egl_context as usize)
        }
        (
            Device::Default(Device::Alternate(device)),
            Context::Default(Context::Alternate(context)),
        ) => Some(device.native_context(context).egl_context as usize),
        _ => None,
    }) else {
        log::debug!("Skipping accelerated media setup: Surfman context is not EGL-backed");
        return;
    };
    if native_context == 0 {
        log::debug!("Skipping accelerated media setup: Surfman returned an invalid EGL context");
        return;
    }

    let Some(native_display) = (match device.connection() {
        Connection::Default(Connection::Default(connection)) => {
            Some(connection.native_connection().0 as usize)
        }
        Connection::Default(Connection::Alternate(connection)) => {
            Some(connection.native_connection().egl_display as usize)
        }
        _ => None,
    }) else {
        log::debug!("Skipping accelerated media setup: Surfman display is unsupported");
        return;
    };
    if native_display == 0 {
        log::debug!("Skipping accelerated media setup: Surfman returned an invalid EGL display");
        return;
    }

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(
            MediaNativeDisplay::Egl(native_display),
            api,
            MediaGlContext::Egl(native_context),
        );
        log::info!("Initialized GStreamer GL media interop with EGL");
    });
}

/// Initialize the GStreamer GL renderer with the native CGL context on macOS.
#[cfg(target_os = "macos")]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlContext, MediaNativeDisplay, Servo};

    let api = gl_api(&device, &context);
    let native_context = device.native_context(&context).0 as usize;
    if native_context == 0 {
        log::debug!("Skipping accelerated media setup: Surfman returned an invalid CGL handle");
        return;
    }

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(
            MediaNativeDisplay::Headless,
            api,
            MediaGlContext::Cgl(native_context),
        );
        log::info!("Initialized GStreamer GL media interop with CGL");
    });
}

/// Initialize the GStreamer GL renderer with Surfman's ANGLE EGL context on Windows.
#[cfg(target_os = "windows")]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlContext, MediaNativeDisplay, Servo};
    use winapi::Interface;

    let api = gl_api(&device, &context);
    let native_context = device.native_context(&context).0 as usize;

    // Surfman's ANGLE backend exposes the EGL display through NativeDevice.
    // native_device() AddRefs its D3D11 device, so release that temporary
    // COM reference after copying the display handle.
    let native_device = device.native_device();
    let native_display = native_device.egl_display as usize;
    if !native_device.d3d11_device.is_null() {
        unsafe {
            (*native_device.d3d11_device).Release();
        }
    }

    if native_context == 0 || native_display == 0 {
        log::debug!(
            "Skipping accelerated media setup: Surfman returned invalid ANGLE EGL handles (display: {native_display:#x}, context: {native_context:#x})"
        );
        return;
    }

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(
            MediaNativeDisplay::Egl(native_display),
            api,
            MediaGlContext::Egl(native_context),
        );
        log::info!("Initialized GStreamer GL media interop with ANGLE/EGL");
    });
}

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
fn gl_api(device: &RefMut<'_, Device>, context: &RefMut<'_, Context>) -> servo::MediaGlApi {
    use surfman::GLApi;

    let descriptor = device.context_descriptor(context);
    let attributes = device.context_descriptor_attributes(&descriptor);
    let version = (attributes.version.major, attributes.version.minor);

    match device.connection().gl_api() {
        GLApi::GL if version >= (3, 2) => servo::MediaGlApi::OpenGL3,
        GLApi::GL => servo::MediaGlApi::OpenGL,
        GLApi::GLES if version.0 > 1 => servo::MediaGlApi::Gles2,
        GLApi::GLES => servo::MediaGlApi::Gles1,
    }
}
