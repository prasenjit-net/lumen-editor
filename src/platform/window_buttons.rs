//! Centre the real macOS window buttons in Lumen's top bar. AppKit lays them out
//! for its own, shorter title bar and does so again whenever the window changes
//! size, so this runs every frame and only acts when something moved.
use objc2_app_kit::{NSView, NSWindowButton};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// `height` is the top bar's height in window points.
pub(crate) fn center(window: &impl HasWindowHandle, height: f64) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: eframe calls the app on the main thread, and the handle borrowed
    // from its window keeps the view alive for this call.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    let buttons = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|kind| window.standardWindowButton(kind));
    let [Some(close), ..] = &buttons else {
        return;
    };
    // SAFETY: reading the view hierarchy on the main thread.
    let Some(title_bar) = (unsafe { close.superview() }) else {
        return;
    };
    // SAFETY: as above.
    let Some(container) = (unsafe { title_bar.superview() }) else {
        return;
    };
    let mut frame = container.frame();
    let bottom = window.frame().size.height - height;
    if (frame.size.height - height).abs() > 0.5 || (frame.origin.y - bottom).abs() > 0.5 {
        frame.size.height = height;
        frame.origin.y = bottom;
        container.setFrame(frame);
    }
    for (index, button) in buttons.iter().flatten().enumerate() {
        let size = button.frame().size;
        let mut origin = button.frame().origin;
        let x = 14.0 + index as f64 * 20.0;
        let y = (title_bar.frame().size.height - size.height) / 2.0;
        if (origin.x - x).abs() > 0.5 || (origin.y - y).abs() > 0.5 {
            origin.x = x;
            origin.y = y;
            button.setFrameOrigin(origin);
        }
    }
}
