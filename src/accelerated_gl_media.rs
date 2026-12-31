/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::{cell::RefMut, sync::Once};

static INITIALIZE_GL_MEDIA: Once = Once::new();

use surfman::{Context, Device};

/// Initialize Servo's GStreamer GL renderer from the active Surfman context.
///
/// This is called from `Window::new`, before `ServoBuilder::build` creates the
/// media backend and the first WebView. The context must remain alive afterward.
/// Servo Media's Unix renderer uses GStreamer GL and exports frames as texture
/// IDs for WebRender external images. Verso currently supplies EGL handles from
/// Surfman's Linux Wayland backend through its public native-context APIs.
/// Other platforms keep the regular GStreamer memory-mapped video path until
/// Verso provides a compatible native GL context there.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlApi, MediaGlContext, MediaNativeDisplay, Servo};
    use surfman::{wayland::connection::NativeConnection, wayland::context::NativeContext, GLApi};

    let descriptor = device.context_descriptor(&context);
    let attributes = device.context_descriptor_attributes(&descriptor);
    let major = attributes.version.major;
    let minor = attributes.version.minor;

    let api = match device.connection().gl_api() {
        GLApi::GL if major > 3 || (major == 3 && minor >= 2) => MediaGlApi::OpenGL3,
        GLApi::GL => MediaGlApi::OpenGL,
        GLApi::GLES if major > 1 => MediaGlApi::Gles2,
        GLApi::GLES => MediaGlApi::Gles1,
    };

    let native_context = NativeContext::current()
        .expect("Surfman context must be current before initializing Servo media");
    let gl_context = MediaGlContext::Egl(native_context.egl_context as usize);

    let native_connection = NativeConnection::current()
        .expect("Surfman EGL display must be current before initializing Servo media");
    let display = MediaNativeDisplay::Egl(native_connection.0 as usize);

    INITIALIZE_GL_MEDIA.call_once(|| {
        Servo::initialize_gl_accelerated_media(display, api, gl_context);
    });
}

/// Servo Media's public GL context API currently has no WGL, CGL or Metal
/// variant. Do not pass an unrelated native handle as an EGL/GLX context.
#[cfg(not(all(target_os = "linux", not(target_env = "ohos"))))]
pub(crate) fn setup_gl_accelerated_media(_: RefMut<'_, Device>, _: RefMut<'_, Context>) {}
