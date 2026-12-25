//! The smallest interface found to trip the Rune panic that `workspace::view` and
//! `Sidebar::close_menu` work around: a scroll viewport still fading out after the commit that
//! removed it compacted the layout store.

use std::panic::{AssertUnwindSafe, catch_unwind};

use rune::{Cx, El, Env, GrowthSpec, Runtime, ScrollSpec, Transition, col, el};

struct Pane {
    open: bool,
}

fn view(s: &Pane, _: &mut Cx<Pane>) -> El {
    let live = col()
        .key("live")
        .w_full()
        .growth(GrowthSpec::default())
        .child(el().key("row").w_full().h(20.0));
    let root = col().w_full().h_full().child(live);
    if !s.open {
        return root;
    }
    let rows = (0..400).map(|i| el().key(format!("row-{i}")).w_full().h(20.0));
    root.child(
        col()
            .key("pane")
            .w_full()
            .h(200.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .transition(Transition::opacity())
            .child(col().key("content").w_full().children(rows)),
    )
}

#[test]
fn rune_still_panics_when_a_scroll_viewport_fades_out_of_a_shrunken_layout() {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut rt = Runtime::new(Pane { open: true }, view, (400.0, 400.0), Env::new(false, 2.0));
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, _| s.open = false);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
    }));
    assert!(
        outcome.is_err(),
        "Rune no longer panics: remove this test, `child_exit_motion` in `workspace::view` and \
         `row_detail::view`, and the instant commit in `Sidebar::close_menu`"
    );
}
