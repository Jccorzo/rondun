//! Between hot-ui and the views. Without the `hot-ui` feature, `#[hot_ui]` leaves each view as
//! it is and nothing here runs. With it, the views' files are watched: an edit to a view is
//! drawn by hot-ui's interpreter without a rebuild, and a view it can't run falls back to the
//! compiled one. The compiled widgets (the lane, the state chip, the logo) are registered so
//! interpreted views can call them.

/// The action callback every view takes.
pub type UiCallback<A> = hot_ui::HotCallback<A, gpui_kit::Window, gpui_kit::App>;

/// Live child elements passed into views (none so far; the review's diff is drawn by the view).
pub type UiSlots = hot_ui::HotSlots<gpui_kit::AnyElement>;

#[cfg(feature = "hot-ui")]
mod inner {
    use crate::widgets::{
        Lane, Logo, MarkdownDoc, PlanBar, ProjectBadge, ProviderAvatar, ProviderIcon, StateChip,
        StateMark, UiIcon,
    };

    hot_ui::bind_gpui!(gpui_kit);
    hot_ui::bind_gpui_kit!(gpui_kit);

    pub fn init(cx: &mut gpui_kit::App) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        let mut first = false;
        ONCE.call_once(|| first = true);
        if !first {
            return;
        }
        install_hot_ui_backend();
        install_gpui_kit_extensions();
        register_host_setup(|table| {
            register_widget::<Lane>(table);
            register_widget::<StateChip>(table);
            register_widget::<StateMark>(table);
            register_widget::<Logo>(table);
            register_widget::<ProviderIcon>(table);
            register_widget::<ProviderAvatar>(table);
            register_widget::<UiIcon>(table);
            register_widget::<PlanBar>(table);
            register_widget::<ProjectBadge>(table);
            register_widget::<MarkdownDoc>(table);
        });
        let cfg = hot_ui::WatchConfig::for_crate(env!("CARGO_MANIFEST_DIR"));
        start_hot_ui_watcher(cx, cfg, |_evt, _cx| {});
    }
}

/// Starts the watcher once (with the `hot-ui` feature); does nothing otherwise.
pub fn init(cx: &mut gpui_kit::App) {
    #[cfg(feature = "hot-ui")]
    inner::init(cx);
    #[cfg(not(feature = "hot-ui"))]
    let _ = cx;
}
