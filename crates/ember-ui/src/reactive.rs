//! Reactive DOM slot helper for dynamic lists and conditional subtrees in Weave.

use weave::{View, el};

/// Renders a container element whose children re-mount whenever signals read inside
/// `render_fn` change on `wasm32`.
///
/// On SSR (`not(target_arch = "wasm32")`), renders the empty container element with
/// the specified tag and CSS class; the browser island hydrates and populates it.
pub fn reactive_slot(
    tag: &'static str,
    class: &'static str,
    render_fn: impl Fn() -> View + 'static,
) -> View {
    let container = el(tag).attr("class", class);
    #[cfg(target_arch = "wasm32")]
    let container = container.on_mount(move |dom_el| {
        let mounted: std::rc::Rc<std::cell::RefCell<Option<weave::Mounted>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let cleanup_handle = mounted.clone();
        weave::on_cleanup(move || {
            if let Some(prev) = cleanup_handle.borrow_mut().take() {
                prev.unmount();
            }
        });
        weave::effect(move || {
            let next_view = render_fn();
            if let Some(prev) = mounted.borrow_mut().take() {
                prev.unmount();
            }
            let handle = weave::mount_owned(next_view, dom_el.as_ref());
            *mounted.borrow_mut() = Some(handle);
        });
    });
    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
    let _ = render_fn;
    #[cfg(all(not(target_arch = "wasm32"), test))]
    let container = if EXPAND.get() {
        container.child(render_fn())
    } else {
        container
    };
    container.into()
}

#[cfg(test)]
thread_local! {
    static EXPAND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Renders `view` with the content of every slot, for tests of whole screens.
#[cfg(test)]
pub(crate) fn render_expanded(view: impl FnOnce() -> View) -> String {
    EXPAND.set(true);
    let html = weave::render(view()).html;
    EXPAND.set(false);
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactive_slot_renders_container_on_ssr() {
        let view = reactive_slot("section", "ember-slot", || View::Empty);
        let rendered = weave::render(view);
        assert_eq!(rendered.html, r#"<section class="ember-slot"></section>"#);
    }
}
