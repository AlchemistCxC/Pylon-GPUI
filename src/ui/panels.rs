use gpui::{prelude::*, *};
use gpui_component::{
    Root,
    input::{Input, InputState},
};
pub(super) fn open<V: Render + 'static>(
    name: &str,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Result<(), String> {
    let bounds = Bounds::centered(None, size(px(820.), px(760.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(name.to_owned().into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(580.), px(480.))),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| build(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
pub(super) fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .text_sm()
        .text_color(rgb(0x175647))
        .bg(rgb(0xe9f2ed))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0xd6e8df)))
        .child(label.into())
}
pub(super) fn editor<T: 'static>(
    placeholder: &str,
    multi: bool,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let state = InputState::new(window, cx).placeholder(placeholder.to_owned());
        if multi { state.auto_grow(2, 5) } else { state }
    })
}
pub(super) fn field(label: &'static str, input: &Entity<InputState>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().text_color(rgb(0x50635a)).child(label))
        .child(Input::new(input))
}
