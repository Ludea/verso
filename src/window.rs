use std::{cell::Cell, collections::HashMap, ops::Deref, rc::Rc};

use embedder_traits::{MouseButtonEvent, MouseMoveEvent, Notification};
use servo::{
    Code, Cursor, DeviceIntPoint, DeviceIntSize, DevicePoint, DeviceVector2D, InputEvent,
    MouseButton,
    MouseButtonAction, WheelMode,
};
use servo_base::id::WebViewId;
use webrender_api::units::{DeviceIntRect, DeviceRect, DeviceSize};
//use servo_em::{EmbedderMsg};
use euclid::{Point2D, Scale, Size2D};
use keyboard_types::{CompositionEvent, CompositionState, KeyState, KeyboardEvent, Modifiers};
#[cfg(linux)]
use notify_rust::Image;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use servo::{
    EmbedderControl, EmbedderControlId, ImeEvent, LoadStatus, NavigationRequest, RenderingContext, Scroll,
    ScreenGeometry, WebViewBuilder, WebViewDelegate, WindowRenderingContext,
};
#[cfg(any(linux, target_os = "windows"))]
use winit::window::ResizeDirection;
use winit::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition},
    event::{ElementState, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::ModifiersState,
    window::{CursorIcon, Window as WinitWindow, WindowAttributes, WindowId},
};

use crate::{
    Verso,
    keyboard::keyboard_event_from_winit,
    tab::TabManager,
    webview::{
        Panel,
        // prompt::PromptSender, webview_menu::WebViewMenu
    },
};

const PANEL_HEIGHT: f64 = 50.0;
const TAB_HEIGHT: f64 = 30.0;
const BOOKMARK_HEIGHT: f64 = 30.0;
const PANEL_PADDING: f64 = 4.0;

#[derive(Default)]
pub(crate) struct EventListeners {
    /// This is `true` if the controller wants to get and handle OnNavigationStarting/AllowNavigationRequest
    pub(crate) on_navigation_starting: bool,
    /// An id to request response sender map if the controller wants to get and handle web resource requests
    pub(crate) on_web_resource_requested:
        Option<HashMap<uuid::Uuid, (url::Url, servo::webview_delegate::WebResourceLoad)>>,
    /// This is `true` if the controller wants to get and handle WindowEvent::CloseRequested
    pub(crate) on_close_requested: bool,
}

#[derive(Debug, Default)]
struct CursorState {
    current_cursor: CursorIcon,
    #[cfg(any(linux, target_os = "windows"))]
    cursor_resizing: bool,
}

/// A Verso window is a Winit window containing several web views.
pub struct Window {
    /// Access to Winit window
    pub(crate) window: WinitWindow,
    cursor_state: CursorState,
    // /// GL surface of the window
    // pub(crate) surface: Surface<WindowSurface>,
    pub(crate) rendering_context: Rc<WindowRenderingContext>,
    /// The main panel of this window.
    pub(crate) panel: Option<Panel>,
    /// The WebView of this window.
    // pub(crate) webview: Option<WebView>,
    /// Event listeners registered from the webview controller
    pub(crate) event_listeners: EventListeners,
    /// The mouse physical position in the web view.
    pub(crate) mouse_position: Cell<Option<PhysicalPosition<f64>>>,
    /// The webview that the mouse is currenly hovering on.
    hovering_webview: Option<WebViewId>,
    /// Modifiers state of the keyboard.
    modifiers_state: Cell<ModifiersState>,
    /// State to indicate if the window is resizing.
    pub(crate) resizing: bool,
    /// Window tabs manager
    pub(crate) tab_manager: TabManager,
    pub(crate) focused_webview_id: Option<WebViewId>,
    ime_control_id: Option<EmbedderControlId>,
    // /// Window-wide menu. e.g. context menu(Wayland) and browsing history menu.
    // pub(crate) webview_menu: Option<Box<dyn WebViewMenu>>,
    /// Show the bookmark bar or not
    pub show_bookmark: bool,
}

macro_rules! window {
    ($self:ident) => {
        $self.verso.windows.borrow().get(&$self.window_id).unwrap()
    };
}

macro_rules! window_mut {
    ($self:ident) => {
        $self
            .verso
            .windows
            .borrow_mut()
            .get_mut(&$self.window_id)
            .unwrap()
    };
}
struct WindowWebViewDelegate {
    verso: Rc<Verso>,
    window_id: WindowId,
}

impl WebViewDelegate for WindowWebViewDelegate {
    fn screen_geometry(&self, webview: servo::WebView) -> Option<ScreenGeometry> {
        let windows = self.verso.windows.borrow();
        let window = windows.get(&self.window_id)?;
        if !window.has_webview(webview.id()) {
            return None;
        }
        let monitor = window.window.current_monitor()?;
        let monitor_size = monitor.size();
        let window_position = window.window.outer_position().ok()?;
        let window_size = window.window.outer_size();

        Some(ScreenGeometry {
            size: DeviceIntSize::new(monitor_size.width as i32, monitor_size.height as i32),
            available_size: DeviceIntSize::new(
                monitor_size.width as i32,
                monitor_size.height as i32,
            ),
            window_rect: DeviceIntRect::from_origin_and_size(
                DeviceIntPoint::new(window_position.x, window_position.y),
                DeviceIntSize::new(window_size.width as i32, window_size.height as i32),
            ),
        })
    }

    fn notify_url_changed(&self, webview: servo::WebView, url: url::Url) {
        let windows = self.verso.windows.borrow();
        let Some(window) = windows.get(&self.window_id) else {
            return;
        };
        if window.tab_manager.current_tab_id() != Some(webview.id()) {
            return;
        }
        let Some(panel) = &window.panel else {
            return;
        };

        let url = serde_json::to_string(url.as_str()).expect("URL must serialize");
        panel.webview.evaluate_javascript(
            format!("window.navbar.setNavbarUrl({url});"),
            |result| {
                if let Err(error) = result {
                    log::debug!("Failed to update address bar in panel: {error:?}");
                }
            },
        );
    }

    fn notify_fullscreen_state_changed(
        &self,
        webview: servo::WebView,
        is_fullscreen: bool,
    ) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            let fullscreen = if is_fullscreen {
                Some(winit::window::Fullscreen::Borderless(
                    window.window.current_monitor(),
                ))
            } else {
                None
            };
            window.window.set_fullscreen(fullscreen);
        }
    }

    fn request_move_to(&self, webview: servo::WebView, point: DeviceIntPoint) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            window
                .window
                .set_outer_position(PhysicalPosition::new(point.x, point.y));
        }
    }

    fn request_resize_to(&self, webview: servo::WebView, size: DeviceIntSize) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            window.window.request_inner_size(winit::dpi::PhysicalSize::new(
                size.width.max(1) as u32,
                size.height.max(1) as u32,
            ));
        }
    }

    fn notify_new_frame_ready(&self, webview: servo::WebView) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            window.window.request_redraw();
        }
    }

    fn notify_animating_changed(&self, webview: servo::WebView, animating: bool) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
            && animating
        {
            window.window.request_redraw();
        }
    }

    fn notify_cursor_changed(&self, webview: servo::WebView, cursor: servo::webview::Cursor) {
        let cursor = match cursor {
            servo::webview::Cursor::Image(_) => Cursor::Default,
            servo::webview::Cursor::Named(named) => match named {
                servo::NamedCursor::None => Cursor::None,
                servo::NamedCursor::Default => Cursor::Default,
                servo::NamedCursor::Pointer => Cursor::Pointer,
                servo::NamedCursor::ContextMenu => Cursor::ContextMenu,
                servo::NamedCursor::Help => Cursor::Help,
                servo::NamedCursor::Progress => Cursor::Progress,
                servo::NamedCursor::Wait => Cursor::Wait,
                servo::NamedCursor::Cell => Cursor::Cell,
                servo::NamedCursor::Crosshair => Cursor::Crosshair,
                servo::NamedCursor::Text => Cursor::Text,
                servo::NamedCursor::VerticalText => Cursor::VerticalText,
                servo::NamedCursor::Alias => Cursor::Alias,
                servo::NamedCursor::Copy => Cursor::Copy,
                servo::NamedCursor::Move => Cursor::Move,
                servo::NamedCursor::NoDrop => Cursor::NoDrop,
                servo::NamedCursor::NotAllowed => Cursor::NotAllowed,
                servo::NamedCursor::Grab => Cursor::Grab,
                servo::NamedCursor::Grabbing => Cursor::Grabbing,
                servo::NamedCursor::EResize => Cursor::EResize,
                servo::NamedCursor::NResize => Cursor::NResize,
                servo::NamedCursor::NeResize => Cursor::NeResize,
                servo::NamedCursor::NwResize => Cursor::NwResize,
                servo::NamedCursor::SResize => Cursor::SResize,
                servo::NamedCursor::SeResize => Cursor::SeResize,
                servo::NamedCursor::SwResize => Cursor::SwResize,
                servo::NamedCursor::WResize => Cursor::WResize,
                servo::NamedCursor::EwResize => Cursor::EwResize,
                servo::NamedCursor::NsResize => Cursor::NsResize,
                servo::NamedCursor::NeswResize => Cursor::NeswResize,
                servo::NamedCursor::NwseResize => Cursor::NwseResize,
                servo::NamedCursor::ColResize => Cursor::ColResize,
                servo::NamedCursor::RowResize => Cursor::RowResize,
                servo::NamedCursor::AllScroll => Cursor::AllScroll,
                servo::NamedCursor::ZoomIn => Cursor::ZoomIn,
                servo::NamedCursor::ZoomOut => Cursor::ZoomOut,
            },
        };

        let mut windows = self.verso.windows.borrow_mut();
        if let Some(window) = windows.get_mut(&self.window_id)
            && window.tab_manager.current_tab_id() == Some(webview.id())
        {
            window.set_cursor_icon(cursor);
        }
    }

    fn notify_page_title_changed(&self, webview: servo::WebView, title: Option<String>) {
        let mut windows = self.verso.windows.borrow_mut();
        let Some(window) = windows.get_mut(&self.window_id) else {
            return;
        };
        let Some(tab) = window.tab_manager.tab_mut(webview.id()) else {
            return;
        };

        tab.set_title(title.clone().unwrap_or_else(|| "null".to_string()));
        if let Some(panel) = &window.panel {
            let id = serde_json::to_string(&webview.id()).expect("WebViewId must serialize");
            let title = title
                .as_deref()
                .map(|value| serde_json::to_string(value).expect("page title must serialize"))
                .unwrap_or_else(|| "null".to_string());
            panel.webview.evaluate_javascript(
                format!("window.navbar.setTabTitle({id}, {title});"),
                |result| {
                    if let Err(error) = result {
                        log::debug!("Failed to update tab title in panel: {error:?}");
                    }
                },
            );
        }
    }

    fn notify_history_changed(
        &self,
        webview: servo::WebView,
        entries: Vec<url::Url>,
        current: usize,
    ) {
        let mut windows = self.verso.windows.borrow_mut();
        let Some(window) = windows.get_mut(&self.window_id) else {
            return;
        };

        let history = entries
            .into_iter()
            .map(servo_url::ServoUrl::from_url)
            .collect::<Vec<_>>();
        window
            .tab_manager
            .set_history(webview.id(), history.clone(), current);

        if window.tab_manager.current_tab_id() != Some(webview.id()) {
            return;
        }
        let Some(panel) = &window.panel else {
            return;
        };
        let Some(url) = history.get(current) else {
            log::warn!("Servo reported an invalid history index {current} for WebView {:?}", webview.id());
            return;
        };

        let url = serde_json::to_string(url.as_str()).expect("URL must serialize");
        let can_go_back = current > 0;
        let can_go_forward = current + 1 < history.len();
        panel.webview.evaluate_javascript(
            format!(
                "window.navbar.setNavbarUrl({url}); window.navbar.setNavBtnEnabled({can_go_back}, {can_go_forward});"
            ),
            |result| {
                if let Err(error) = result {
                    log::debug!("Failed to update navigation controls in panel: {error:?}");
                }
            },
        );
    }

    fn notify_load_status_changed(&self, webview: servo::WebView, status: LoadStatus) {
        match status {
            LoadStatus::Started | LoadStatus::HeadParsed => {
                if let Some(window) = self.verso.windows.borrow().get(&self.window_id) {
                    webview.notify_theme_change(to_servo_theme(window.window.theme().as_ref()));
                }
            }
            LoadStatus::Complete => {
                if let Some(window) = self.verso.windows.borrow().get(&self.window_id) {
                    window.window.request_redraw();
                }
            }
            LoadStatus::Stopped => {}
        }
    }

    fn show_notification(&self, webview: servo::WebView, notification: Notification) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            window.show_notification(&notification);
        }
    }

    fn show_console_message(
        &self,
        webview: servo::WebView,
        level: servo::ConsoleLogLevel,
        message: String,
    ) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            log::debug!("Servo console [{level:?}]: {message}");
        }
    }

    fn notify_crashed(
        &self,
        webview: servo::WebView,
        reason: String,
        backtrace: Option<String>,
    ) {
        if let Some(window) = self.verso.windows.borrow().get(&self.window_id)
            && window.has_webview(webview.id())
        {
            log::error!("Servo WebView {:?} crashed: {reason}\n{backtrace:?}", webview.id());
            window.window.request_redraw();
        }
    }

    fn request_create_new(
        &self,
        parent_webview: servo::WebView,
        request: servo::webview_delegate::CreateNewWebViewRequest,
    ) {
        let delegate = WindowWebViewDelegate {
            verso: self.verso.clone(),
            window_id: self.window_id,
        };
        let webview = request
            .builder(parent_webview.rendering_context())
            .hidpi_scale_factor(parent_webview.hidpi_scale_factor())
            .delegate(Rc::new(delegate))
            .build();

        if let Some(window) = self
            .verso
            .windows
            .borrow_mut()
            .get_mut(&self.window_id)
        {
            window.append_webview_tab(webview);
        }
    }

    fn show_embedder_control(&self, webview: servo::WebView, control: EmbedderControl) {
        let is_live = self
            .verso
            .windows
            .borrow()
            .get(&self.window_id)
            .is_some_and(|window| window.has_webview(webview.id()));
        if !is_live {
            return;
        }

        match control {
            EmbedderControl::InputMethod(control) => {
                let mut windows = self.verso.windows.borrow_mut();
                let Some(window) = windows.get_mut(&self.window_id) else {
                    return;
                };
                if window.tab_manager.current_tab_id() != Some(webview.id()) {
                    return;
                }

                let show_bookmark = window.show_bookmark;
                window.ime_control_id = Some(control.id());
                window.show_ime(
                    control.input_method_type(),
                    control.position(),
                    show_bookmark,
                    control.allow_virtual_keyboard(),
                );
            }
            EmbedderControl::FilePicker(mut picker) => {
                let mut dialog = rfd::FileDialog::new().set_title("Choose file");
                for pattern in picker.filter_patterns() {
                    dialog = dialog.add_filter(pattern.0.clone(), &[pattern.0.as_str()]);
                }
                if let Some(path) = picker.current_paths().first()
                    && let Some(directory) = path.parent()
                {
                    dialog = dialog.set_directory(directory);
                }

                let selected_paths = if picker.select_directory() {
                    if picker.allow_select_multiple() {
                        dialog.pick_folders()
                    } else {
                        dialog.pick_folder().map(|path| vec![path])
                    }
                } else if picker.allow_select_multiple() {
                    dialog.pick_files()
                } else {
                    dialog.pick_file().map(|path| vec![path])
                };

                if let Some(paths) = selected_paths {
                    picker.select(&paths);
                    picker.submit();
                } else {
                    picker.dismiss();
                }
            }
            EmbedderControl::SimpleDialog(dialog) => {
                let is_alert = matches!(&dialog, servo::webview_delegate::SimpleDialog::Alert(_));
                let buttons = if is_alert {
                    rfd::MessageButtons::Ok
                } else {
                    rfd::MessageButtons::OkCancel
                };
                let result = rfd::MessageDialog::new()
                    .set_title("Web page")
                    .set_description(dialog.message())
                    .set_buttons(buttons)
                    .show();

                match dialog {
                    servo::webview_delegate::SimpleDialog::Alert(alert) => alert.confirm(),
                    servo::webview_delegate::SimpleDialog::Confirm(confirm) => {
                        if result == rfd::MessageDialogResult::Ok {
                            confirm.confirm();
                        } else {
                            confirm.dismiss();
                        }
                    }
                    servo::webview_delegate::SimpleDialog::Prompt(prompt) => {
                        log::warn!("JavaScript prompt() is not supported by the native dialog backend");
                        prompt.dismiss();
                    }
                }
            }
            EmbedderControl::SelectElement(_)
            | EmbedderControl::ColorPicker(_)
            | EmbedderControl::ContextMenu(_)
            | EmbedderControl::Tooltip(_) => {}
        }
    }

    fn hide_embedder_control(&self, webview: servo::WebView, control_id: EmbedderControlId) {
        let mut windows = self.verso.windows.borrow_mut();
        if let Some(window) = windows.get_mut(&self.window_id)
            && window.has_webview(webview.id())
            && window.ime_control_id == Some(control_id)
        {
            window.ime_control_id = None;
            window.hide_ime();
        }
    }

    fn load_web_resource(
        &self,
        webview: servo::WebView,
        load: servo::webview_delegate::WebResourceLoad,
    ) {
        let request_url = match url::Url::parse(load.request().url.as_str()) {
            Ok(url) => url,
            Err(error) => {
                log::warn!("Servo supplied an invalid resource URL: {error}");
                return;
            }
        };
        let request = match http::Request::builder()
            .method(http::Method::GET)
            .uri(request_url.as_str())
            .body(Vec::new())
        {
            Ok(request) => request,
            Err(error) => {
                log::warn!("Failed to build intercepted resource request: {error}");
                return;
            }
        };

        let request_id = uuid::Uuid::new_v4();
        let mut windows = self.verso.windows.borrow_mut();
        let Some(window) = windows.get_mut(&self.window_id) else {
            return;
        };
        if !window.has_webview(webview.id()) {
            return;
        }
        let Some(pending_requests) = window
            .event_listeners
            .on_web_resource_requested
            .as_mut()
        else {
            return;
        };

        pending_requests.insert(request_id, (request_url, load));
        if let Some(sender) = &self.verso.to_controller_sender {
            if let Err(error) = sender.send(ToControllerMessage::OnWebResourceRequested(
                versoview_messages::WebResourceRequest {
                    id: request_id,
                    request,
                },
            )) {
                log::error!("Failed to send web resource request to controller: {error}");
                pending_requests.remove(&request_id);
            }
        } else {
            pending_requests.remove(&request_id);
        }
    }

    fn request_navigation(&self, webview: servo::WebView, request: NavigationRequest) {
        let windows = self.verso.windows.borrow();
        if !windows
            .get(&self.window_id)
            .is_some_and(|window| window.has_webview(webview.id()))
        {
            request.allow();
            return;
        }
        drop(windows);
        self.verso.handle_navigation_request(self.window_id, request);
    }

    fn notify_closed(&self, webview: servo::WebView) {
        if let Some(window) = self
            .verso
            .windows
            .borrow_mut()
            .get_mut(&self.window_id)
        {
            window.close_tab(webview.id());
        }
    }
}

struct PanelWebViewDelegate(WindowWebViewDelegate);

impl Deref for PanelWebViewDelegate {
    type Target = WindowWebViewDelegate;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl WebViewDelegate for PanelWebViewDelegate {
    fn notify_load_status_changed(&self, webview: servo::WebView, status: servo::LoadStatus) {
        match status {
            LoadStatus::Started | LoadStatus::HeadParsed => {
                webview.notify_theme_change(to_servo_theme(window!(self).window.theme().as_ref()));
            }
            LoadStatus::Complete => {
                window!(self).window.request_redraw();
                window_mut!(self).create_tab(
                    &self.verso,
                    window!(self).panel.as_ref().unwrap().initial_url.clone(),
                );
            }
            LoadStatus::Stopped => {}
        }
    }
}

impl Window {
    /// Create a Verso window from Winit window and return the rendering context.
    pub fn new(event_loop: &ActiveEventLoop, window_attributes: WindowAttributes) -> Self {
        // let template = ConfigTemplateBuilder::new()
        //     .with_alpha_size(8)
        //     .with_transparency(cfg!(macos));

        // let (window, gl_config) = DisplayBuilder::new()
        //     .with_window_attributes(Some(window_attributes))
        //     .build(evl, template, gl_config_picker)
        //     .expect("Failed to create window and gl config");

        let display_handle = event_loop
            .display_handle()
            .expect("Failed to get display handle");
        let window = event_loop
            .create_window(window_attributes)
            .expect("Failed to create winit Window");
        let window_handle = window.window_handle().expect("Failed to get window handle");
        let rendering_context = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, window.inner_size())
                .expect("Could not create RenderingContext for window."),
        );

        // Make the Surfman context current before exposing its native EGL handles
        // to Servo Media's GStreamer GL renderer.
        rendering_context
            .make_current()
            .expect("Failed to make the Surfman context current for media initialization");

        // Initialize GL accelerated media before ServoBuilder creates the media backend.
        {
            let details = rendering_context.surfman_details();
            crate::accelerated_gl_media::setup_gl_accelerated_media(details.0, details.1);
        }

        // let window = window.ok_or("Failed to create window").unwrap();

        // log::debug!("Picked a config with {} samples", gl_config.num_samples());

        #[cfg(macos)]
        unsafe {
            let rwh = window.window_handle().expect("Failed to get window handle");
            if let RawWindowHandle::AppKit(AppKitWindowHandle { ns_view, .. }) = rwh.as_ref() {
                decorate_window(
                    ns_view.as_ptr() as *mut AnyObject,
                    LogicalPosition::new(8.0, 40.0),
                );
            }
        }
        // let (rendering_context, surface) =
        //     RenderingContext::create(&window, &gl_config, window.inner_size())
        //         .expect("Failed to create rendering context");
        log::trace!("Created rendering context for window {:?}", window);

        Self {
            window,
            cursor_state: CursorState::default(),
            // surface,
            rendering_context,
            panel: None,
            event_listeners: Default::default(),
            mouse_position: Default::default(),
            hovering_webview: None,
            modifiers_state: Cell::new(ModifiersState::default()),
            resizing: false,
            tab_manager: TabManager::new(),
            focused_webview_id: None,
            ime_control_id: None,
            // webview_menu: None,
            show_bookmark: false,
        }
    }

    // /// Create a Verso window with the rendering context.
    // pub fn new_with_compositor(
    //     evl: &ActiveEventLoop,
    //     window_attributes: WindowAttributes,
    //     compositor: &mut IOCompositor,
    // ) -> Self {
    //     let window = evl
    //         .create_window(window_attributes)
    //         .expect("Failed to create window.");

    //     #[cfg(macos)]
    //     unsafe {
    //         let rwh = window.window_handle().expect("Failed to get window handle");
    //         if let RawWindowHandle::AppKit(AppKitWindowHandle { ns_view, .. }) = rwh.as_ref() {
    //             decorate_window(
    //                 ns_view.as_ptr() as *mut AnyObject,
    //                 LogicalPosition::new(8.0, 40.0),
    //             );
    //         }
    //     }
    //     let surface = compositor
    //         .rendering_context
    //         .create_surface(&window)
    //         .unwrap();

    //     let mut window = Self {
    //         window,
    //         cursor_state: CursorState::default(),
    //         surface,
    //         panel: None,
    //         // webview: None,
    //         event_listeners: Default::default(),
    //         mouse_position: Default::default(),
    //         hovering_webview: None,
    //         modifiers_state: Cell::new(ModifiersState::default()),
    //         resizing: false,
    //         #[cfg(any(target_os = "macos", target_os = "windows"))]
    //         menu_event_receiver: MenuEvent::receiver().clone(),
    //         tab_manager: TabManager::new(),
    //         focused_webview_id: None,
    //         webview_menu: None,
    //         show_bookmark: false,
    //     };
    //     compositor.swap_current_window(&mut window);
    //     window
    // }

    /// Get the content area size for the webview to draw on
    pub fn get_content_size(
        &self,
        mut size: dpi::PhysicalSize<u32>,
        include_tab: bool,
        include_bookmark: bool,
    ) -> dpi::PhysicalSize<u32> {
        if self.panel.is_some() {
            let mut height: f64 = PANEL_HEIGHT + PANEL_PADDING;
            if include_tab {
                height += TAB_HEIGHT;
            }
            if include_bookmark {
                height += BOOKMARK_HEIGHT;
            }
            height *= self.scale_factor();
            // size.min.y = size.max.y.min(height as f32);
            // size.min.x += 10.0;
            // size.max.y -= 10.0;
            // size.max.x -= 10.0;
            size.height -= height as u32
        }
        size
    }

    fn resize_webviews(&self, size: dpi::PhysicalSize<u32>) {
        if let Some(panel) = &self.panel {
            panel.webview.resize(size);
        }

        let show_tabs = self.tab_manager.count() > 1;
        let content_size = self.get_content_size(size, show_tabs, self.show_bookmark);
        for tab in self.tab_manager.tabs() {
            tab.webview().resize(content_size);
        }
    }

    /// Send the constellation message to start Panel UI
    pub fn create_panel(&mut self, verso: &Rc<Verso>, initial_url: url::Url) {
        let hidpi_scale_factor = Scale::new(self.scale_factor() as f32);
        let size = self.size();
        // let size = size.to_f32() / hidpi_scale_factor;

        let delegate = PanelWebViewDelegate(WindowWebViewDelegate {
            verso: verso.clone(),
            window_id: self.id(),
        });
        let webview = WebViewBuilder::new(&verso.servo, self.rendering_context.clone())
            .url(url::Url::parse("verso://resources/components/panel.html").unwrap())
            .hidpi_scale_factor(hidpi_scale_factor)
            .delegate(Rc::new(delegate))
            .build();

        webview.show();
        webview.resize(size);
        self.panel = Some(Panel {
            webview,
            initial_url,
        });
    }

    /// Insert a Servo WebView as an active browser tab.
    fn append_webview_tab(&mut self, webview: servo::WebView) {
        if let Some(active_tab) = self.tab_manager.current_tab() {
            active_tab.webview().set_focused(false);
            active_tab.webview().hide();
            if self.ime_control_id.take().is_some() {
                self.hide_ime();
            }
        }
        if let Some(panel) = &self.panel {
            panel.webview.set_focused(false);
        }

        let show_tab = self.tab_manager.count() >= 1;
        let content_size = self.get_content_size(self.size(), show_tab, self.show_bookmark);
        webview.resize(content_size);
        webview.show();
        webview.set_focused(self.window.has_focus());

        if let Some(panel) = &self.panel {
            let cmd = format!(
                "window.navbar.addTab({}, true);",
                serde_json::to_string(&webview.id()).expect("WebViewId must serialize"),
            );
            panel.webview.evaluate_javascript(cmd, |result| {
                if let Err(error) = result {
                    log::debug!("Failed to add tab to panel: {error:?}");
                }
            });
        }

        let webview_id = webview.id();
        log::debug!("Verso Window {:?} adds webview {}", self.id(), webview_id);
        self.tab_manager.append_tab(webview, true);
        self.focused_webview_id = Some(webview_id);
        self.window.request_redraw();
    }

    /// Create a new webview and send the constellation message to load the initial URL.
    pub fn create_tab(&mut self, verso: &Rc<Verso>, initial_url: url::Url) {
        let delegate = WindowWebViewDelegate {
            verso: verso.clone(),
            window_id: self.id(),
        };
        let webview = WebViewBuilder::new(&verso.servo, self.rendering_context.clone())
            .url(initial_url)
            .hidpi_scale_factor(Scale::new(self.scale_factor() as f32))
            .delegate(Rc::new(delegate))
            .build();

        if let Some(zoom_level) = verso.config.zoom_level {
            webview.set_page_zoom(zoom_level);
        }
        self.append_webview_tab(webview);
    }

    /// Close a tab
    pub fn close_tab(&mut self, tab_id: WebViewId) {
        if self.focused_webview_id == Some(tab_id) {
            self.focused_webview_id = None;
            if self.ime_control_id.take().is_some() {
                self.hide_ime();
            }
        }
        // if there are more than 2 tabs, we need to ask for the new active tab after tab is closed
        if self.tab_manager.count() > 1 {
            if let Some(panel) = &self.panel {
                let cmd: String = format!(
                    "const nextTab = window.navbar.closeTab('{}');",
                    serde_json::to_string(&tab_id).unwrap()
                );
                let activate_next_tab = r#"if (nextTab) window.prompt(`ACTIVATE_TAB:${JSON.stringify({ id: nextTab })}`)"#;

                panel
                    .webview
                    .evaluate_javascript(format!("{cmd}{activate_next_tab}"), |_| {});
            }
        }
        self.tab_manager.close_tab(tab_id);

        if self.tab_manager.count() == 0 {
            if let Some(panel) = &self.panel {
                panel.webview.show();
                panel.webview.set_focused(self.window.has_focus());
                self.focused_webview_id = Some(panel.webview.id());
            }
        } else if self.panel.is_none() {
            if let Some(next_tab_id) = self.tab_manager.tabs().next().map(|tab| tab.id()) {
                self.activate_tab(next_tab_id, true);
            }
        }
        self.window.request_redraw();
    }

    /// Activate a tab
    pub fn activate_tab(&mut self, tab_id: WebViewId, show_tab: bool) {
        let size = self.get_content_size(self.size(), show_tab, self.show_bookmark);
        let previous_tab_id = self.tab_manager.current_tab_id();
        if previous_tab_id != Some(tab_id) {
            if let Some(previous_tab_id) = previous_tab_id {
                if let Some(previous_tab) = self.tab_manager.tab(previous_tab_id) {
                    previous_tab.webview().set_focused(false);
                    previous_tab.webview().hide();
                    if self.ime_control_id.take().is_some() {
                        self.hide_ime();
                    }
                }
            }
        }

        if let Some(tab) = self.tab_manager.activate_tab(tab_id) {
            if let Some(panel) = &self.panel {
                panel.webview.set_focused(false);
            }
            tab.webview().show();
            tab.webview().set_focused(self.window.has_focus());
            tab.webview().resize(size);
            self.focused_webview_id = Some(tab_id);
            self.window.request_redraw();
        } else {
            self.focused_webview_id = None;
        }
    }

    /// Handle Winit window event and return a boolean to indicate if the compositor should repaint immediately.
    pub fn handle_winit_window_event(
        &mut self,
        verso: &Rc<Verso>,
        event: &winit::event::WindowEvent,    ) {
        match event {
            WindowEvent::Resized(size) => self.resize_webviews(*size),
            WindowEvent::ScaleFactorChanged { .. } => {
                self.resize_webviews(self.window.inner_size());
            }
            _ => {}
        }

        let Some(webview) = self
            .tab_manager
            .current_tab()
            .map(|tab| tab.webview().clone())
            .or_else(|| self.panel.as_ref().map(|panel| panel.webview.clone()))
        else {
            return;
        };

        match event {
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.rendering_context.make_current() {
                    log::error!("Failed to make rendering context current: {error:?}");
                    return;
                }
                if let Some(tab) = self.tab_manager.current_tab() {
                    tab.webview().paint();
                }
                if let Some(panel) = &self.panel {
                    panel.webview.paint();
                }
                self.window.pre_present_notify();
                self.rendering_context.present();
                // if let Err(err) = compositor.rendering_context.present(&self.surface) {
                //     log::warn!("Failed to present surface: {:?}", err);
                // }
            }
            WindowEvent::Focused(focused) => {
                if let Some(target) = self
                    .focused_webview_id
                    .and_then(|id| self.webview_by_id(id))
                    .or_else(|| self.tab_manager.current_tab().map(|tab| tab.webview().clone()))
                {
                    target.set_focused(*focused);
                }
                if !focused && self.ime_control_id.take().is_some() {
                    self.hide_ime();
                }
            }
            WindowEvent::Resized(size) => {
                if self.window.has_focus() {
                    self.resizing = true;
                }
                self.resize_webviews(*size);
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.resize_webviews(self.window.inner_size());
            }
            WindowEvent::CursorEntered { .. } => {
                // compositor.swap_current_window(self);
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse_position.set(None);
                if let Some(target) = self
                    .hovering_webview
                    .take()
                    .and_then(|id| self.webview_by_id(id))
                {
                    target.notify_input_event(InputEvent::MouseLeftViewport(
                        servo::MouseLeftViewportEvent::default(),
                    ));
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_position.set(Some(*position));

                let point = DevicePoint::new(position.x as f32, position.y as f32);
                let target_webview = self.forward_mouse_move(point);
                let last_hovering_webview = self.hovering_webview.take();
                self.hovering_webview = target_webview;

                if last_hovering_webview != target_webview {
                    self.window.request_redraw();
                }

                // handle Windows and Linux non-decoration window resize cursor
                #[cfg(any(linux, target_os = "windows"))]
                {
                    if self.should_use_client_region_drag() {
                        let direction = self.get_drag_resize_direction();
                        self.set_drag_resize_cursor(direction);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let point = match self.mouse_position.get() {
                    Some(point) => DevicePoint::new(point.x as f32, point.y as f32),
                    None => {
                        log::trace!("Mouse position is None, skipping MouseInput event.");
                        return;
                    }
                };

                // /* handle context menu */
                // if let (ElementState::Pressed, winit::event::MouseButton::Right) = (state, button) {
                //     let prompt = self.tab_manager.current_prompt();
                //     if prompt.is_some() {
                //         return;
                //     }
                // }

                /* handle Windows and Linux non-decoration window resize */
                #[cfg(any(linux, target_os = "windows"))]
                {
                    if *state == ElementState::Pressed
                        && *button == winit::event::MouseButton::Left
                        && self.should_use_client_region_drag()
                    {
                        self.drag_resize_window();
                    }
                }

                /* handle mouse events */

                let button: MouseButton = match button {
                    winit::event::MouseButton::Left => MouseButton::Primary,
                    winit::event::MouseButton::Right => MouseButton::Secondary,
                    winit::event::MouseButton::Middle => MouseButton::Auxiliary,
                    winit::event::MouseButton::Back => MouseButton::Back,
                    winit::event::MouseButton::Forward => MouseButton::Forward,
                    winit::event::MouseButton::Other(value) => MouseButton::Other(*value),
                };

                let action = match state {
                    ElementState::Pressed => MouseButtonAction::Down,
                    ElementState::Released => MouseButtonAction::Up,
                };

                let target = self
                    .hovering_webview
                    .and_then(|id| self.webview_by_id(id))
                    .unwrap_or_else(|| webview.clone());
                let target_id = target.id();
                if self.focused_webview_id != Some(target_id) {
                    if let Some(previous_id) = self.focused_webview_id
                        && let Some(previous) = self.webview_by_id(previous_id)
                    {
                        previous.set_focused(false);
                    }
                    target.set_focused(true);
                    self.focused_webview_id = Some(target_id);
                }
                target.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                    action,
                    button,
                    point.into(),
                )));
            }
            WindowEvent::PinchGesture { delta, .. } => {
                let center = self.mouse_position.get().unwrap_or_default();
                let target = self
                    .hovering_webview
                    .and_then(|id| self.webview_by_id(id))
                    .unwrap_or_else(|| webview.clone());
                target.adjust_pinch_zoom(
                    *delta as f32 + 1.0,
                    Point2D::new(center.x as f32, center.y as f32),
                );
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let point = match self.mouse_position.get() {
                    Some(point) => point,
                    None => {
                        log::trace!("Mouse position is None, skipping MouseWheel event.");
                        return;
                    }
                };

                // FIXME: Pixels per line, should be configurable (from browser setting?) and vary by zoom level.
                const LINE_HEIGHT: f32 = 38.0;

                let (mut dx, mut dy, _mode) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => {
                        (*x as f64, (*y * LINE_HEIGHT) as f64, WheelMode::DeltaLine)
                    }
                    winit::event::MouseScrollDelta::PixelDelta(position) => {
                        let position = position.to_logical::<f64>(self.window.scale_factor());
                        (position.x, position.y, WheelMode::DeltaPixel)
                    }
                };

                // Scroll Event
                // Do one axis at a time.
                if dy.abs() >= dx.abs() {
                    dx = 0.0;
                } else {
                    dy = 0.0;
                }

                // let phase: TouchEventType = match phase {
                //     TouchPhase::Started => TouchEventType::Down,
                //     TouchPhase::Moved => TouchEventType::Move,
                //     TouchPhase::Ended => TouchEventType::Up,
                //     TouchPhase::Cancelled => TouchEventType::Cancel,
                // };
                let scroll = Scroll::Delta(DeviceVector2D::new(dx as f32, dy as f32).into());
                let point = DevicePoint::new(point.x as f32, point.y as f32).into();
                let target = self
                    .hovering_webview
                    .and_then(|id| self.webview_by_id(id))
                    .unwrap_or_else(|| webview.clone());
                target.notify_scroll_event(scroll, point);
            }
            // Crashes at the moment, need to fully migrate the touch if we want this
            // WindowEvent::Touch(touch) => {
            //     let webview_id = match self.focused_webview_id {
            //         Some(webview_id) => webview_id,
            //         None => {
            //             log::trace!("No focused webview, skipping touch event.");
            //             return;
            //         }
            //     };
            //     let action = match touch.phase {
            //         TouchPhase::Started => TouchEventType::Down,
            //         TouchPhase::Moved => TouchEventType::Move,
            //         TouchPhase::Ended => TouchEventType::Up,
            //         TouchPhase::Cancelled => TouchEventType::Cancel,
            //     };
            //     forward_input_event(
            //         compositor,
            //         webview_id,
            //         sender,
            //         InputEvent::Touch(TouchEvent::new(
            //             action,
            //             TouchId(touch.id as _),
            //             DevicePoint::new(touch.location.x as f32, touch.location.y as f32),
            //         )),
            //     );
            // }
            WindowEvent::ModifiersChanged(modifier) => self.modifiers_state.set(modifier.state()),
            WindowEvent::Ime(event) => {
                let ime_event = match event {
                    winit::event::Ime::Enabled => Some(ImeEvent::Composition(CompositionEvent {
                        state: CompositionState::Start,
                        data: String::new(),
                    })),
                    winit::event::Ime::Preedit(text, _) => {
                        Some(ImeEvent::Composition(CompositionEvent {
                            state: CompositionState::Update,
                            data: text.clone(),
                        }))
                    }
                    winit::event::Ime::Commit(text) => {
                        Some(ImeEvent::Composition(CompositionEvent {
                            state: CompositionState::End,
                            data: text.clone(),
                        }))
                    }
                    winit::event::Ime::Disabled => Some(ImeEvent::Dismissed),
                };

                if let Some(ime_event) = ime_event {
                    if let Some(target) = self
                        .focused_webview_id
                        .and_then(|id| self.webview_by_id(id))
                    {
                        target.notify_input_event(InputEvent::Ime(ime_event));
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let webview_id = match self.focused_webview_id {
                    Some(webview_id) => webview_id,
                    None => {
                        log::trace!("No focused webview, skipping KeyboardInput event.");
                        return;
                    }
                };
                if !self.has_webview(webview_id) {
                    log::trace!(
                        "Webview {:?} doesn't exist, skipping KeyboardInput event.",
                        webview_id
                    );
                    return;
                }
                let event = keyboard_event_from_winit(event, self.modifiers_state.get());
                log::trace!("Verso is handling {:?}", event);

                /* Window operation keyboard shortcut */
                if self.handle_keyboard_shortcut(verso, &event.event) {
                    return;
                }
                if let Some(target) = self.webview_by_id(webview_id) {
                    target.notify_input_event(InputEvent::Keyboard(event));
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                let theme = to_servo_theme(Some(theme));
                for tab in self.tab_manager.tabs() {
                    tab.webview().notify_theme_change(theme);
                }
                if let Some(panel) = &self.panel {
                    panel.webview.notify_theme_change(theme);
                }
            }
            e => log::trace!("Verso Window isn't supporting this window event yet: {e:?}"),
        }
    }

    /// Handle Window keyboard shortcut
    ///
    /// - Returns `true` if the event is handled, then we should skip sending it to constellation
    fn handle_keyboard_shortcut(&mut self, verso: &Rc<Verso>, event: &KeyboardEvent) -> bool {
        let is_macos = cfg!(target_os = "macos");
        let control_or_meta = if is_macos {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        };

        if event.state == KeyState::Down {
            // TODO: New Window, Close Browser
            match (event.modifiers, event.code) {
                (modifiers, Code::KeyT) if modifiers == control_or_meta => {
                    (*self).create_tab(verso, url::Url::parse("https://example.com").unwrap());
                    return true;
                }
                (modifiers, Code::KeyW) if modifiers == control_or_meta => {
                    if let Some(tab_id) = self.tab_manager.current_tab_id() {
                        (*self).close_tab(tab_id);
                    }
                    return true;
                }
                _ => (),
            }
        }

        false
    }

    /// Handle servo messages. Return true if it requests a new window

    /// Queues a Winit `WindowEvent::RedrawRequested` event to be emitted that aligns with the windowing system drawing loop.
    pub fn request_redraw(&self) {
        self.window.request_redraw()
    }

    /// Size of the window that's used by webrender.
    pub fn size(&self) -> dpi::PhysicalSize<u32> {
        self.window.inner_size()
    }

    /// Size of the window, including the window decorations.
    pub fn outer_size(&self) -> DeviceSize {
        let size = self.window.outer_size();
        Size2D::new(size.width as f32, size.height as f32)
    }

    /// Get Winit window ID of the window.
    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// Scale factor of the window. This is also known as HIDPI.
    pub fn scale_factor(&self) -> f64 {
        self.window.scale_factor()
    }

    /// Return a live WebView by its identifier.
    fn webview_by_id(&self, id: WebViewId) -> Option<servo::WebView> {
        if let Some(panel) = &self.panel
            && panel.webview.id() == id
        {
            return Some(panel.webview.clone());
        }
        self.tab_manager
            .tab(id)
            .map(|tab| tab.webview().clone())
    }

    /// Check if the window has such webview.
    pub fn has_webview(&self, id: WebViewId) -> bool {
        // if self
        //     .webview_menu
        //     .as_ref()
        //     .is_some_and(|w| w.webview().webview_id == id)
        // {
        //     return true;
        // }

        // if self.tab_manager.has_prompt(id) {
        //     return true;
        // }

        if let Some(panel) = &self.panel {
            if panel.webview.id() == id {
                return true;
            }
        }

        if self.tab_manager.tab(id).is_some() {
            return true;
        }

        false
    }

    /// Set cursor icon of the window.
    pub fn set_cursor_icon(&mut self, cursor: Cursor) {
        let winit_cursor = match cursor {
            Cursor::Default => CursorIcon::Default,
            Cursor::Pointer => CursorIcon::Pointer,
            Cursor::ContextMenu => CursorIcon::ContextMenu,
            Cursor::Help => CursorIcon::Help,
            Cursor::Progress => CursorIcon::Progress,
            Cursor::Wait => CursorIcon::Wait,
            Cursor::Cell => CursorIcon::Cell,
            Cursor::Crosshair => CursorIcon::Crosshair,
            Cursor::Text => CursorIcon::Text,
            Cursor::VerticalText => CursorIcon::VerticalText,
            Cursor::Alias => CursorIcon::Alias,
            Cursor::Copy => CursorIcon::Copy,
            Cursor::Move => CursorIcon::Move,
            Cursor::NoDrop => CursorIcon::NoDrop,
            Cursor::NotAllowed => CursorIcon::NotAllowed,
            Cursor::Grab => CursorIcon::Grab,
            Cursor::Grabbing => CursorIcon::Grabbing,
            Cursor::EResize => CursorIcon::EResize,
            Cursor::NResize => CursorIcon::NResize,
            Cursor::NeResize => CursorIcon::NeResize,
            Cursor::NwResize => CursorIcon::NwResize,
            Cursor::SResize => CursorIcon::SResize,
            Cursor::SeResize => CursorIcon::SeResize,
            Cursor::SwResize => CursorIcon::SwResize,
            Cursor::WResize => CursorIcon::WResize,
            Cursor::EwResize => CursorIcon::EwResize,
            Cursor::NsResize => CursorIcon::NsResize,
            Cursor::NeswResize => CursorIcon::NeswResize,
            Cursor::NwseResize => CursorIcon::NwseResize,
            Cursor::ColResize => CursorIcon::ColResize,
            Cursor::RowResize => CursorIcon::RowResize,
            Cursor::AllScroll => CursorIcon::AllScroll,
            Cursor::ZoomIn => CursorIcon::ZoomIn,
            Cursor::ZoomOut => CursorIcon::ZoomOut,
            Cursor::None => {
                self.window.set_cursor_visible(false);
                return;
            }
        };
        self.cursor_state.current_cursor = winit_cursor;
        self.window.set_cursor(winit_cursor);
        self.window.set_cursor_visible(true);
    }

    /// This method enables IME and set the IME cursor area of the window.
    /// The position is in logical position so it'll scale according to screen scaling factor.
    pub fn show_ime(
        &self,
        input_method_type: embedder_traits::InputMethodType,
        position: euclid::Box2D<i32, webrender_api::units::DevicePixel>,
        show_bookmark: bool,
        allow_virtual_keyboard: bool,
    ) {
        let purpose = match input_method_type {
            embedder_traits::InputMethodType::Password => winit::window::ImePurpose::Password,
            _ => winit::window::ImePurpose::Normal,
        };
        self.window.set_ime_purpose(purpose);
        self.window.set_ime_allowed(allow_virtual_keyboard);
        let mut height: f64 = PANEL_HEIGHT + PANEL_PADDING;
        if self.tab_manager.count() > 1 {
            height += TAB_HEIGHT;
        }
        if show_bookmark {
            height += BOOKMARK_HEIGHT;
        }
        self.window.set_ime_cursor_area(
            LogicalPosition::new(position.min.x, position.min.y + height as i32),
            LogicalSize::new(0, position.max.y - position.min.y),
        );
    }

    /// This method disables IME of the window.
    pub fn hide_ime(&self) {
        self.window.set_ime_allowed(false);
    }

    /// Show notification
    pub fn show_notification(&self, notification: &Notification) {
        let mut display_notification = notify_rust::Notification::new();

        display_notification
            .summary(&notification.title)
            .body(&notification.body);

        #[cfg(linux)]
        {
            if let Some(icon_image) = notification.icon_resource.as_ref().and_then(|icon| {
                Image::from_rgba(
                    icon.metadata.width as i32,
                    icon.metadata.height as i32,
                    icon.bytes.to_vec(),                )
                .ok()
            }) {
                display_notification.image_data(icon_image);
            }
        }

        #[cfg(linux)]
        std::thread::spawn(move || {
            if let Ok(handle) = display_notification.show() {
                // prevent handler dropped immediately which will close the notification as well
                handle.on_close(|| {});
            }
        });
        #[cfg(not(linux))]
        let _ = display_notification.show();
    }

    // /// Close window's webview menu
    // pub(crate) fn close_webview_menu(&mut self, sender: &Sender<EmbedderToConstellationMessage>) {
    //     if let Some(menu) = self.webview_menu.as_mut() {
    //         menu.close(sender);
    //     }
    // }

    /// Forward mouse move event to the first webview under the position,
    /// returns the [`WebViewId`] of that webview
    fn forward_mouse_move(&self, point: DevicePoint) -> Option<WebViewId> {
        for webview in [
            self.panel
                .as_ref()
                .map(|panel| panel.webview.clone())
                .as_ref(),
            self.tab_manager.current_tab().map(|tab| tab.webview()),
        ]
        .into_iter()
        .flatten()
        {
            let size = webview.size();
            let rect = DeviceRect::from_size(size);

            if !rect.contains(point) {
                continue;
            }

            webview.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point.into())));
            return Some(webview.id());
        }

        None
    }
}

// Prompt methods
impl Window {
    // /// Close window's prompt dialog
    // pub(crate) fn close_prompt_dialog(&mut self, tab_id: WebViewId) {
    //     if let Some(sender) = self
    //         .tab_manager
    //         .remove_prompt_by_tab_id(tab_id)
    //         .and_then(|prompt| prompt.sender())
    //     {
    //         match sender {
    //             PromptSender::AlertSender(sender) => {
    //                 let _ = sender.send(AlertResponse::default());
    //             }
    //             PromptSender::ConfirmSender(sender) => {
    //                 let _ = sender.send(ConfirmResponse::default());
    //             }
    //             PromptSender::InputSender(sender) => {
    //                 let _ = sender.send(PromptResponse::default());
    //             }
    //             PromptSender::AllowDenySender(sender) => {
    //                 let _ = sender.send(AllowOrDeny::Deny);
    //             }
    //             PromptSender::HttpBasicAuthSender(sender) => {
    //                 let _ = sender.send(None);
    //             }
    //         }
    //     }
    // }
}

// Non-decorated window resizing for Windows and Linux.
#[cfg(any(linux, target_os = "windows"))]
impl Window {
    /// Check current window state is allowed to apply drag-resize in client region.
    fn should_use_client_region_drag(&self) -> bool {
        !self.window.is_decorated()
            && !self.window.is_maximized()
            && self.window.is_resizable()
            && self.window.fullscreen().is_none()
    }

    /// Drag resize the window.
    fn drag_resize_window(&self) {
        if let Some(direction) = self.get_drag_resize_direction() {
            if let Err(err) = self.window.drag_resize_window(direction) {
                log::error!("Failed to drag-resize window: {:?}", err);
            }
        }
    }

    /// Get drag-resize direction.
    fn get_drag_resize_direction(&self) -> Option<ResizeDirection> {
        let mouse_position = match self.mouse_position.get() {
            Some(position) => position,
            None => {
                return None;
            }
        };

        let window_size = self.window.outer_size();
        let border_size = 5.0 * self.window.scale_factor();

        let x_direction = if mouse_position.x < border_size {
            Some(ResizeDirection::West)
        } else if mouse_position.x > (window_size.width as f64 - border_size) {
            Some(ResizeDirection::East)
        } else {
            None
        };

        let y_direction = if mouse_position.y < border_size {
            Some(ResizeDirection::North)
        } else if mouse_position.y > (window_size.height as f64 - border_size) {
            Some(ResizeDirection::South)
        } else {
            None
        };

        let direction = match (x_direction, y_direction) {
            (Some(ResizeDirection::East), None) => ResizeDirection::East,
            (Some(ResizeDirection::West), None) => ResizeDirection::West,
            (None, Some(ResizeDirection::South)) => ResizeDirection::South,
            (None, Some(ResizeDirection::North)) => ResizeDirection::North,
            (Some(ResizeDirection::East), Some(ResizeDirection::North)) => {
                ResizeDirection::NorthEast
            }
            (Some(ResizeDirection::West), Some(ResizeDirection::North)) => {
                ResizeDirection::NorthWest
            }
            (Some(ResizeDirection::East), Some(ResizeDirection::South)) => {
                ResizeDirection::SouthEast
            }
            (Some(ResizeDirection::West), Some(ResizeDirection::South)) => {
                ResizeDirection::SouthWest
            }
            _ => return None,
        };

        Some(direction)
    }

    /// Set drag-resize cursor when mouse is hover on the border of the window.
    fn set_drag_resize_cursor(&mut self, direction: Option<ResizeDirection>) {
        if let Some(direction) = direction {
            let cursor = match direction {
                ResizeDirection::East => CursorIcon::EResize,
                ResizeDirection::West => CursorIcon::WResize,
                ResizeDirection::South => CursorIcon::SResize,
                ResizeDirection::North => CursorIcon::NResize,
                ResizeDirection::NorthEast => CursorIcon::NeResize,
                ResizeDirection::NorthWest => CursorIcon::NwResize,
                ResizeDirection::SouthEast => CursorIcon::SeResize,
                ResizeDirection::SouthWest => CursorIcon::SwResize,
            };
            self.cursor_state.cursor_resizing = true;
            self.window.set_cursor(cursor);
        } else if self.cursor_state.cursor_resizing {
            self.cursor_state.cursor_resizing = false;
            self.window.set_cursor(self.cursor_state.current_cursor);
        }
    }
}

/* window decoration */
#[cfg(macos)]
use objc2::runtime::AnyObject;
#[cfg(macos)]
use raw_window_handle::{AppKitWindowHandle, RawWindowHandle};

/// Window decoration for macOS.
#[cfg(macos)]
pub unsafe fn decorate_window(view: *mut AnyObject, _position: LogicalPosition<f64>) {
    use objc2::rc::Id;
    use objc2_app_kit::{NSView, NSWindowStyleMask, NSWindowTitleVisibility};

    let ns_view: Id<NSView> = unsafe { Id::retain(view.cast()) }.unwrap();
    let window = ns_view
        .window()
        .expect("view was not installed in a window");
    window.setMovable(false); // let panel UI handle window moving
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::NSWindowTitleHidden);
    window.setStyleMask(
        NSWindowStyleMask::Titled
            | NSWindowStyleMask::FullSizeContentView
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::Miniaturizable,
    );
}

fn to_servo_theme(theme: Option<&winit::window::Theme>) -> embedder_traits::Theme {
    match theme {
        Some(winit::window::Theme::Dark) => embedder_traits::Theme::Dark,
        Some(winit::window::Theme::Light) | None => embedder_traits::Theme::Light,
    }
}