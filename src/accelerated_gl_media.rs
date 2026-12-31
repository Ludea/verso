/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::RefMut;

use surfman::{Context, Device};

/// Initialize accelerated media playback when the native GL handles are available.
///
/// Servo 0.9 and surfman 0.14 no longer expose the platform-specific native
/// handle accessors used by the previous implementation. Until the embedder
/// owns and exposes those handles through a supported API, keep media playback
/// on Servo's regular rendering path.
pub(crate) fn setup_gl_accelerated_media(_: RefMut<'_, Device>, _: RefMut<'_, Context>) {}
