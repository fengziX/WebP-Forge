//! GUI 入口：窗口、按键绑定、关闭确认。
pub mod app;
pub mod line_edit;
pub mod picker;

use gpui::{App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;

use app::WebpForgeApp;

pub fn run() {
    application().run(|cx: &mut App| {
        line_edit::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1240.0), px(960.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                is_resizable: true,
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| WebpForgeApp::new(cx));
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |_window, _cx| {
                    let Some(view) = weak.upgrade() else {
                        return true;
                    };
                    let mut allow = true;
                    view.update(_cx, |a, _| {
                        if a.running {
                            a.modal = app::Modal::ConfirmQuit;
                            allow = false;
                        } else {
                            a.save_session();
                        }
                    });
                    allow
                });
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
