//! Reuse the real UI and retained software buffer. No desktop focus, input or audio changes.
use super::*;
use i_slint_core::{
    input::{KeyEvent, KeyEventType},
    item_tree::ItemRc,
    items::TextInput,
    window::WindowInner,
};
use slint::platform::{
    self, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
struct TestPlatform(Rc<MinimalSoftwareWindow>);
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}
fn focused(parent: ItemRc) -> Option<ItemRc> {
    if parent
        .downcast::<TextInput>()
        .is_some_and(|t| t.as_pin_ref().has_focus())
    {
        return Some(parent);
    }
    let mut child = parent.first_child();
    while let Some(item) = child {
        child = item.next_sibling();
        if let Some(found) = focused(item) {
            return Some(found);
        }
    }
    None
}
#[test]
fn preset_editor_replaces_selection_during_composition_and_dialog_stays_opaque() {
    let w = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    platform::set_platform(Box::new(TestPlatform(w.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<MixerData>()
        .on_without_selection(|text, a, b| mixer::without_selection(&text, a, b).into());
    ui.set_preview(true);
    ui.set_page("effects".into());
    ui.set_ready(true);
    let fx = ui.global::<EffectsData>();
    fx.set_active_index(0);
    fx.set_active_id("game".into());
    fx.set_presets(ModelRc::new(VecModel::from(vec![
        SharedString::default();
        10
    ])));
    eq_library::bind(&ui);
    ui.show().unwrap();
    w.set_size(slint::PhysicalSize::new(1200, 780));
    let window = WindowInner::from_pub(ui.window());
    window.set_active(true);
    let mut pixels = vec![slint::Rgb8Pixel::default(); 1200 * 780];
    let draw = |buf: &mut [slint::Rgb8Pixel]| {
        for _ in 0..3 {
            platform::update_timers_and_animations();
            w.draw_if_needed(|r| {
                r.render(buf, 1200);
            });
        }
    };
    let tap = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            ui.window().dispatch_event(event);
        }
    };
    draw(&mut pixels);
    tap(266., 179.);
    draw(&mut pixels);
    let field = focused(window.window_item_rc().unwrap())
        .expect("preset field should be focused")
        .downcast::<TextInput>()
        .unwrap();
    let field = field.as_pin_ref();
    assert_eq!(field.text(), "预设 1");
    let preedit = |s: &str| {
        window.process_key_input(KeyEvent {
            event_type: KeyEventType::UpdateComposition,
            preedit_text: s.into(),
            preedit_selection: Some(0..s.len() as i32),
            ..Default::default()
        });
    };
    let commit = |s: &str| {
        window.process_key_input(KeyEvent {
            event_type: KeyEventType::CommitComposition,
            text: s.into(),
            ..Default::default()
        });
    };
    preedit("an");
    draw(&mut pixels);
    assert_eq!(field.preedit_text(), "an");
    assert_eq!(
        field.text(),
        "",
        "old selection must be gone before confirming a candidate"
    );
    preedit("an'qu");
    draw(&mut pixels);
    assert_eq!(field.text(), "");
    commit("暗区");
    draw(&mut pixels);
    assert_eq!(field.text(), "暗区");
    field.anchor_position_byte_offset.set(6);
    field.cursor_position_byte_offset.set(3);
    preedit("ye");
    draw(&mut pixels);
    assert_eq!(field.text(), "暗");
    commit("夜");
    draw(&mut pixels);
    assert_eq!(field.text(), "暗夜");
    tap(655., 421.);
    draw(&mut pixels);
    let lib = ui.global::<PresetLibrary>();
    for (mode, region) in [
        ("open", (425, 186, 758, 205)),
        ("link", (320, 488, 366, 515)),
    ] {
        lib.invoke_action(mode.into(), "".into());
        draw(&mut pixels);
        let before = pixels.clone();
        for (x, y) in [
            (500., 208.),
            (670., 205.),
            (495., 268.),
            (290., 262.),
            (800., 201.),
            (440., 325.),
        ] {
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(x, y),
            });
            lib.set_status(format!("正在读取预设 {x}").into());
            draw(&mut pixels);
        }
        // Force a complete repaint of exactly the same scene as a ground truth.
        let after = pixels.clone();
        ui.set_refresh_frame(!ui.get_refresh_frame());
        draw(&mut pixels);
        let (x1, y1, x2, y2) = region;
        assert!(pixels != before, "interaction did not render");
        for y in y1..y2 {
            let area = y * 1200 + x1..y * 1200 + x2;
            assert!(
                after[area.clone()] == pixels[area],
                "{mode} leaked vector pixels on row {y}"
            );
        }
        lib.invoke_action("close".into(), "".into());
        draw(&mut pixels);
    }
    // Two completed selections separated by a new request and an out-of-date response.
    lib.invoke_action("open".into(), "".into());
    let mut first = flow_contracts::flat();
    first[3].gain = 10.;
    let sample = |bs| crate::eq_file::EqFile {
        version: 1,
        auto_gain: false,
        eq_on: Some(true),
        bands: bs,
        rack: Some(Default::default()),
    };
    let id = lib.get_request_id();
    eq_library::finish(&ui, id, Ok(("第一项".into(), "内置".into(), sample(first))));
    let old = lib.get_preview();
    eq_library::invalidate(&lib);
    assert!(lib.get_preview() == old && lib.get_payload().is_empty());
    eq_library::finish(
        &ui,
        id,
        Ok((
            "过时的项目".into(),
            "内置".into(),
            sample(flow_contracts::flat()),
        )),
    );
    assert!(
        lib.get_preview() == old && lib.get_headline() == "第一项" && lib.get_payload().is_empty()
    );
    eq_library::finish(
        &ui,
        lib.get_request_id(),
        Ok((
            "最新项目".into(),
            "内置".into(),
            sample(flow_contracts::flat()),
        )),
    );
    assert!(lib.get_preview() != old && lib.get_headline() == "最新项目");
    lib.invoke_action("close".into(), "".into());
    // Check the same double-click gesture without involving Windows pointer capture.
    let node = flow_contracts::Band {
        freq: flow_contracts::equalizer::frequency((652. - 171.) / 939.),
        gain: 5.7,
        ..Default::default()
    };
    fx.set_band_count(1);
    fx.set_bands(ModelRc::new(VecModel::from(effects::band_data(&[node]))));
    let weak = ui.as_weak();
    fx.on_hit(move |x, y, w, h| effects::hit(&weak.upgrade().unwrap(), x, y, w, h));
    let changes = Rc::new(RefCell::new(Vec::new()));
    let recorded = changes.clone();
    fx.on_change(move |key, _| recorded.borrow_mut().push(key.to_string()));
    draw(&mut pixels);
    tap(652., 287.);
    draw(&mut pixels);
    tap(652., 287.);
    draw(&mut pixels);
    assert_eq!(
        changes
            .borrow()
            .iter()
            .filter(|s| s.as_str() == "toggle:0")
            .count(),
        1,
        "{:?}",
        changes.borrow()
    );
    ui.hide().unwrap();
}
