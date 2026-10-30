// Props may use the names of the generated builder's own fields. A
// `ReadSignal` prop makes the builder carry an `owner`; a prop called `owner`
// used to shadow it and fail to compile.

use std::cell::RefCell;

use dioxus::prelude::*;

thread_local! {
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[allow(non_snake_case)]
#[component]
fn OwnerProp(owner: String, render_fn: String, disabled: ReadSignal<bool>) -> Element {
    SEEN.with(|seen| {
        seen.borrow_mut()
            .push(format!("{owner} {render_fn} {}", disabled()))
    });
    rsx! {}
}

#[allow(non_snake_case)]
#[component]
fn RenderFnProp(render_fn: u32) -> Element {
    SEEN.with(|seen| seen.borrow_mut().push(render_fn.to_string()));
    rsx! {}
}

#[test]
fn props_named_like_builder_fields() {
    fn app() -> Element {
        rsx! {
            OwnerProp { owner: "ada", render_fn: "fn", disabled: true }
            RenderFnProp { render_fn: 7 }
        }
    }

    let mut dom = VirtualDom::new(app);
    dom.rebuild_in_place();

    SEEN.with(|seen| assert_eq!(*seen.borrow(), ["ada fn true", "7"]));
}
