//! Placement that climbs out of a nested node while several of its ancestors are mid-diff.
//!
//! A node whose mount has no element of its own (a component whose root is an `if`, a list or
//! `{children}`) is placed by climbing its render parents and scanning the siblings at each level.
//! Siblings before the climbing slot already hold the *new* view and siblings after it still hold
//! the *old* one, so every ancestor still being diffed has to be read through its own old/new pair,
//! however far up it is. Read through its committed (old) vnode instead, an earlier sibling pairs an
//! old template with a new mount: that panics in `Mount::anchor_slot`, or puts the node in the
//! wrong place.
use dioxus_core::prelude::*;
use dioxus_renderer_oracle::RendererOracle;
use dioxus_vdom::{ScopeId, generation, spawn, suspend};

/// Flip `app` between its even and odd generations, comparing each render with a fresh build.
#[track_caller]
fn flip(app: fn() -> Element) {
    let mut dom = VirtualDom::new(app);
    let mut oracle = RendererOracle::new();
    oracle.rebuild(&mut dom);
    oracle.assert_matches_vdom(&dom);

    for _ in 0..4 {
        dom.mark_dirty(ScopeId::APP);
        oracle.render(&mut dom);
        oracle.assert_matches_vdom(&dom);
    }
}

fn odd() -> bool {
    generation() % 2 == 1
}

/// Renders nothing until `show`.
#[component]
fn Reveal(show: bool) -> Element {
    rsx! {
        if show {
            span {}
        }
    }
}

/// An error message goes away in the same render that updates a component further along.
#[test]
fn message_clears_while_a_later_component_updates() {
    // Its root is an `if`, so updating it climbs: its own mount, the `if` branch around it, then
    // the section, where the message was just replaced by an empty node.
    #[component]
    fn Spinner(label: String, #[props(default)] decorative: bool) -> Element {
        rsx! {
            if decorative {
                div {}
            } else {
                div { role: "status", "{label}" }
            }
        }
    }

    fn app() -> Element {
        let label = if odd() { "Reading" } else { "Starting" };
        rsx! {
            section {
                if !odd() {
                    p { role: "alert", "No keyboard found" }
                }
                if true {
                    Spinner { label }
                }
            }
        }
    }

    flip(app);
}

/// The same climb leaves a suspense boundary, which starts the diff of its children itself. The
/// list grows from nothing, so its committed view does not even have a child to look at.
#[test]
fn insert_in_a_suspense_boundary_lands_after_a_list_that_just_grew() {
    fn app() -> Element {
        rsx! {
            i {}
            for _ in 0..if odd() { 2 } else { 0 } {
                p {}
            }
            SuspenseBoundary { fallback: |_| rsx! {},
                Reveal { show: odd() }
            }
        }
    }

    flip(app);
}

/// So does a fallback that changes while its boundary stays suspended.
#[test]
fn fallback_change_lands_after_a_list_that_just_grew() {
    #[component]
    fn Waiting() -> Element {
        suspend(spawn(std::future::pending::<()>()))?;
        rsx! {}
    }

    #[component]
    fn Page(notices: usize) -> Element {
        rsx! {
            i {}
            for _ in 0..notices {
                p {}
            }
            SuspenseBoundary {
                fallback: move |_| rsx! {
                    Reveal { show: notices > 0 }
                },
                Waiting {}
            }
        }
    }

    fn app() -> Element {
        rsx! {
            Page { notices: if odd() { 2 } else { 0 } }
        }
    }

    flip(app);
}
