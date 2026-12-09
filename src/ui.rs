mod chat;
mod panels;
mod workbench;

use gpui::{
    AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use workbench::Workbench;

pub fn run() {
    Application::new().run(|cx| {
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Light, None, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1080.), px(740.)),
                cx,
            ))),
            window_min_size: Some(size(px(720.), px(480.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Pylon".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| Workbench::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        }) {
            Ok(main) => {
                cx.on_window_closed(move |cx| {
                    if !cx.windows().contains(&main.into()) {
                        cx.quit();
                    }
                })
                .detach();
            }
            Err(error) => {
                eprintln!("无法打开 Pylon 窗口：{error}");
                cx.quit();
            }
        }
        cx.activate(true);
    });
}
