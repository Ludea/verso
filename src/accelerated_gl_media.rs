/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::RefMut;

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
use std::sync::Once;

use surfman::{Context, Device};

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
static INITIALIZE_GL_MEDIA: Once = Once::new();

/// Initialize Servo's GStreamer GL renderer from the active Surfman context.
///
/// This runs before Servo creates its media backend and first WebView. Use
/// Surfman's native handles rather than querying the process-global current
/// EGL context: the active backend can be EGL/Wayland, EGL/X11, or unsupported.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlApi, MediaGlContext, MediaNativeDisplay, Servo};
    use surfman::multi::connection::Connection;
    use surfman::multi::context::Context;
    use surfman::multi::device::Device;
    use surfman::GLApi;

    let descriptor = device.context_descriptor(&context);
    let attributes = device.context_descriptor_attributes(&descriptor);
    let major = attributes.version.major;
    let minor = attributes.version.minor;
    let api = match device.connection().gl_api() {
        GLApi::GL if (major, minor) >= (3, 2) => MediaGlApi::OpenGL3,
        GLApi::GL => MediaGlApi::OpenGL,
        GLApi::GLES if major > 1 => MediaGlApi::Gles2,
        GLApi::GLES => MediaGlApi::Gles1,
    };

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

/// Servo Media's public GL context API currently has no CGL or Metal variant.
#[cfg(not(all(target_os = "linux", not(target_env = "ohos"))))]
pub(crate) fn setup_gl_accelerated_media(_: RefMut<'_, Device>, _: RefMut<'_, Context>) {}
