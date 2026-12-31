/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::RefMut;

use surfman::{Context, Device};

/// Initialize Servo's GStreamer GL renderer from the active Surfman context.
///
/// This is called from `Window::new`, before `ServoBuilder::build` creates the
/// media backend and the first WebView. The context must remain alive afterward.
/// Servo Media currently accepts EGL and GLX contexts. Surfman 0.14's default
/// Linux backend is Wayland/EGL, so pass the EGL display and context directly.
/// Other platforms keep the regular GStreamer memory-mapped video path until
/// Servo Media exposes a compatible native-context variant for their GL API.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) fn setup_gl_accelerated_media(device: RefMut<'_, Device>, context: RefMut<'_, Context>) {
    use servo::{MediaGlApi, MediaGlContext, MediaNativeDisplay, Servo};
    use surfman::GLApi;

    let descriptor = device.context_descriptor(&context);
    let attributes = device.context_descriptor_attributes(&descriptor);
    let major = attributes.version.major;
    let minor = attributes.version.minor;

    let api = match device.connection().gl_api() {
        GLApi::GL if major >= 3 && minor >= 2 => MediaGlApi::OpenGL3,
        GLApi::GL => MediaGlApi::OpenGL,
        GLApi::GLES if major > 1 => MediaGlApi::Gles2,
        GLApi::GLES => MediaGlApi::Gles1,
    };

    let native_context = device.native_context(&context);
    let gl_context = MediaGlContext::Egl(native_context.egl_context as usize);

    // Surfman's Wayland backend exposes the EGLDisplay as its native connection.
    let native_connection = device.connection().native_connection();
    let display = MediaNativeDisplay::Egl(native_connection.0 as usize);

    Servo::initialize_gl_accelerated_media(display, api, gl_context);
}

/// Servo Media's public GL context API currently has no WGL, CGL or Metal
/// variant. Do not pass an unrelated native handle as an EGL/GLX context.
#[cfg(not(all(target_os = "linux", not(target_env = "ohos"))))]
pub(crate) fn setup_gl_accelerated_media(_: RefMut<'_, Device>, _: RefMut<'_, Context>) {}
