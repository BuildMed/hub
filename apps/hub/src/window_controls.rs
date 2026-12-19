//! Window controls for the custom title bar, through Tauri's global API
//! (`app.withGlobalTauri`). In a plain browser (`trunk serve`) they do nothing.

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    type AppWindow;

    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "window"], js_name = getCurrentWindow)]
    fn current_window() -> Result<AppWindow, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn minimize(this: &AppWindow) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, catch, js_name = toggleMaximize)]
    fn toggle_maximize(this: &AppWindow) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn close(this: &AppWindow) -> Result<JsValue, JsValue>;
}

pub fn minimize() {
    if let Ok(window) = current_window() {
        let _ = window.minimize();
    }
}

pub fn toggle_maximize() {
    if let Ok(window) = current_window() {
        let _ = window.toggle_maximize();
    }
}

pub fn close() {
    if let Ok(window) = current_window() {
        let _ = window.close();
    }
}
