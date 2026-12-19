use super::*;

#[gpui::test]
fn the_settings_command_opens_one_window(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    let observed = shell.clone();
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.set_global(settings_window::Open::default());
        assert_eq!(cx.windows().len(), 0, "a window stood before it was asked");
    });
    // `,` is the keymap's name for it — the same dispatch a press runs.
    observed.update(&mut *cx, |s, cx| s.run_command("settings", cx));
    cx.update(|cx| {
        assert_eq!(
            cx.windows().len(),
            1,
            "settings opened anywhere but a new window"
        );
    });
    // A second open activates instead of duplicating.
    observed.update(&mut *cx, |s, cx| s.run_command("settings", cx));
    cx.update(|cx| {
        assert_eq!(
            cx.windows().len(),
            1,
            "the second open duplicated the window"
        );
    });
}

#[gpui::test]
fn picking_a_theme_keeps_the_picker_open(cx: &mut TestAppContext) {
    // The reference dismisses its picker on a choice; this window does not,
    // because trying several palettes against the diff behind the scrim is
    // the whole reason the picker exists.
    let shell = shell(None, cx);
    let observed = shell.clone();
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.set_global(config::Chosen(None));
    });
    observed.update(&mut *cx, |s, cx| s.run_command("theme.picker", cx));
    let index = observed.read_with(cx, |s, cx| {
        assert!(s.theme_picker_open, "the picker did not open");
        s.theme_picker_cards(cx)
            .iter()
            .position(|card| card.name == "github-dark")
            .expect("github-dark is registered")
    });
    observed.update(&mut *cx, |s, cx| s.choose_theme_at(index, cx));
    observed.read_with(cx, |s, cx| {
        assert!(s.theme_picker_open, "choosing closed the picker");
        assert_eq!(config::host(cx).theme.name, "github-dark");
    });
    // And esc is still the way out.
    observed.update(&mut *cx, |s, cx| s.back(cx));
    observed.read_with(cx, |s, _| {
        assert!(!s.theme_picker_open, "esc left the picker standing");
    });
}
