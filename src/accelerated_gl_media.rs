/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use std::{cell::RefMut, sync::Once};

#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use surfman::{Context, Device};

#[cfg(any(
    target_os = "windows",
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
    let media_context = match (&*device, &*context) {
        (Device::Default(Device::Default(device)), Context::Default(Context::Default(context))) => {
            MediaGlContext::Egl(device.native_context(context).egl_context as usize)
        }
        (
            Device::Default(Device::Alternate(device)),
            Context::Default(Context::Alternate(context)),
        ) => MediaGlContext::Egl(device.native_context(context).egl_context as usize),
        _ => MediaGlContext::Unknown,
    };

    let media_display = match device.connection() {
        Connection::Default(Connection::Default(connection)) => {
            MediaNativeDisplay::Egl(connection.native_connection().0 as usize)
        }
        Connection::Default(Connection::Alternate(connection)) => {
            MediaNativeDisplay::X11(connection.native_connection().x11_display as usize)
        }
        _ => MediaNativeDisplay::Unknown,
    };

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(media_display, api, media_context);
    });
}

/// Initialize the GStreamer GL renderer with the ANGLE/EGL context on Windows.
#[cfg(target_os = "windows")]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlContext, MediaNativeDisplay, Servo};

    let api = gl_api(&device, &context);
    let media_context =
        MediaGlContext::Egl(device.native_context(&context).egl_context as usize);
    let media_display = MediaNativeDisplay::Egl(device.native_device().egl_display as usize);

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(media_display, api, media_context);
    });
}

#[cfg(any(
    target_os = "windows",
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
