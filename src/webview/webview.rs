/// A panel is a special web view that controls window state.
///
/// It is used as the browser's navigation and tab-control surface.
pub struct Panel {
    /// The panel's web view.
    pub(crate) webview: servo::WebView,
    /// The URL to load when the panel finishes loading.
    pub(crate) initial_url: url::Url,
}
