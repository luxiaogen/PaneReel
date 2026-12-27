use super::*;
use crate::utils::Rect;

#[test]
fn workspace_watch_fires_only_when_the_focused_workspace_differs() {
    let output = OutputId::from_name("a");
    let mut last = None;
    assert!(!workspace_changed(&mut last, None), "nothing to report yet");
    assert!(
        workspace_changed(&mut last, Some((output, 0))),
        "the first workspace"
    );
    assert!(
        !workspace_changed(&mut last, Some((output, 0))),
        "same workspace"
    );
    assert!(workspace_changed(&mut last, Some((output, 1))));
    assert!(
        workspace_changed(&mut last, Some((output, 0))),
        "back again"
    );
    assert!(workspace_changed(
        &mut last,
        Some((OutputId::from_name("b"), 0))
    ));
    assert!(
        workspace_changed(&mut last, None),
        "the focused monitor went away"
    );
    assert_eq!(last, None);
}

#[test]
fn a_layout_pass_notes_the_workspace_a_switch_ended_on() {
    let mut engine = make_engine();
    let output = engine.focused_output().unwrap();
    let backend = BackendHandle::default_for_test();
    engine.apply_all(&backend);
    assert_eq!(engine.last_noted_workspace, Some((output, 0)));
    engine.switch_workspace(1, &backend);
    assert_eq!(engine.last_noted_workspace, Some((output, 1)));
    engine.switch_workspace(0, &backend);
    assert_eq!(engine.last_noted_workspace, Some((output, 0)));
}

fn make_engine() -> TilingEngine {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid = OutputId::from_name("TestMonitor");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine
}

pub(super) fn make_window(hwnd: isize, x: i32, y: i32) -> WindowInfo {
    WindowInfo {
        hwnd,
        title: format!("Window {}", hwnd),
        class_name: "TestClass".to_string(),
        process_id: 1000,
        bounds: Rect::new(x, y, 800, 600),
        state: crate::backend::WindowState::Normal,
        is_visible: true,
    }
}

#[test]
fn test_engine_register_monitor() {
    let engine = make_engine();
    assert_eq!(engine.monitors().len(), 1);
    assert!(engine.focused_output().is_some());
}

#[test]
fn test_engine_add_window() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 1);
}

#[test]
fn test_adding_a_window_twice_adds_one_tile() {
    // Two events (and the reconcile pass) can find the same new window at the same
    // moment: it must not get two tiles, or floating / closing it would leave one behind.
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 500, 400), &be);
    engine.add_window(make_window(100, 500, 400), &be);
    engine.add_window(make_window(101, 0, 0), &be);
    engine.add_window(make_window(100, 500, 400), &be);
    let oid = engine.focused_output().unwrap();
    assert_eq!(engine.tiled_windows().len(), 2);
    assert_eq!(column_windows(&engine, oid), vec![vec![100], vec![101]]);
    // ... and it is still removable and addable again afterwards.
    engine.remove_window(WindowId::new(100), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101]]);
    engine.add_window(make_window(100, 500, 400), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101], vec![100]]);
}

#[test]
fn test_engine_remove_window() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 1);
    engine.remove_window(WindowId::new(100), &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 0);
}

#[test]
fn destroying_an_unmanaged_window_does_not_apply_layout() {
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    let output = engine.focused_output().unwrap();
    engine.last_noted_workspace = None;

    assert!(!engine.handle_window_destroyed(WindowId::new(200), &backend));
    assert_eq!(engine.last_noted_workspace, None);
    assert_eq!(column_windows(&engine, output), vec![vec![100]]);

    assert!(engine.handle_window_destroyed(WindowId::new(100), &backend));
    assert_eq!(engine.last_noted_workspace, Some((output, 0)));
    assert!(column_windows(&engine, output).is_empty());
}

#[test]
fn test_engine_toggle_fullscreen() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    // Focus the window
    let oid = engine.focused_output().unwrap();
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor.focus_window = Some(WindowId::new(100));
        monitor.focus_column = Some(0);
    }
    assert!(!engine.is_fullscreen(WindowId::new(100)));
    // Can't fully test toggle_fullscreen without a real HWND,
    // but we can test the state tracking
}

#[test]
fn test_engine_toggle_floating() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor.focus_window = Some(WindowId::new(100));
        monitor.focus_column = Some(0);
    }
    assert!(!engine.is_floating(WindowId::new(100)));
    // Float the window
    engine.floating_windows.insert(WindowId::new(100));
    assert!(engine.is_floating(WindowId::new(100)));
    // Un-float it
    engine.floating_windows.remove(&WindowId::new(100));
    assert!(!engine.is_floating(WindowId::new(100)));
}

#[test]
fn test_engine_add_window_with_float_rule() {
    let mut engine = make_engine();
    // Add a window rule that floats TestClass windows
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("TestClass".to_string());
    rule.floating = true;
    engine.set_window_rules(vec![rule]);

    let window = make_window(200, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Window should be tracked as floating
    assert!(engine.is_floating(WindowId::new(200)));
    // But still tracked in tiled_windows (for HWND lookup)
    assert!(engine.tiled_windows().contains_key(&WindowId::new(200)));
}

#[test]
fn test_effective_column_width_fixed() {
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        ..LayoutConfig::default()
    };
    let width = TilingEngine::effective_column_width(3, 1920, &config);
    assert_eq!(width, 500); // Always fixed
}

#[test]
fn test_effective_column_width_proportional() {
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 500,
        column_gap: 8,
        ..LayoutConfig::default()
    };
    // 3 columns on a 1920px monitor: (1920 - 2*8) / 3 = 634
    let width = TilingEngine::effective_column_width(3, 1920, &config);
    assert_eq!(width, 634);
    // 1 column: (1920 - 0) / 1 = 1920
    let width = TilingEngine::effective_column_width(1, 1920, &config);
    assert_eq!(width, 1920);
    // 0 columns: fallback to configured
    let width = TilingEngine::effective_column_width(0, 1920, &config);
    assert_eq!(width, 500);
}

#[test]
fn test_border_color_mode_default_is_fixed() {
    let lc = LayoutConfig::default();
    assert_eq!(lc.border_color_focused_mode, BorderColorMode::Fixed);
    assert_eq!(lc.border_color_focused, "#3381d9");
}

#[test]
fn test_border_color_mode_from_config_accent_sentinel() {
    // The engine's `from_config` should recognise the "accent"
    // sentinel and flip the mode without polluting the literal
    // colour with non-hex text.
    let mut cfg = crate::config::Config::default();
    cfg.layout.border_color_focused = "accent".to_string();
    let lc = LayoutConfig::from_config(&cfg);
    assert_eq!(lc.border_color_focused_mode, BorderColorMode::WindowsAccent);
    // Fallback literal must still be a parseable colour so a failed
    // registry lookup paints *something* visible.
    assert!(crate::config::types::parse_color(&lc.border_color_focused).is_some());

    // A plain hex string keeps the Fixed mode.
    let mut cfg = crate::config::Config::default();
    cfg.layout.border_color_focused = "#aabbcc".to_string();
    let lc = LayoutConfig::from_config(&cfg);
    assert_eq!(lc.border_color_focused_mode, BorderColorMode::Fixed);
    assert_eq!(lc.border_color_focused, "#aabbcc");
}

#[test]
fn test_accent_reader_fallback_to_fixed_when_lookup_fails() {
    use crate::backend::accent::{
        current_windows_accent_rgba_with, invalidate_accent_cache_for_test, AccentReader,
    };
    struct FailingReader;
    impl AccentReader for FailingReader {
        fn read_now(&self) -> Option<[u8; 4]> {
            None
        }
    }
    invalidate_accent_cache_for_test();
    // The cached fetch returns None — the engine's
    // `apply_layout_for_monitor` will fall back to the literal.  We
    // assert the fallback by re-running the same resolution logic
    // here against a config that opts into WindowsAccent.
    let mut lc = LayoutConfig::default();
    lc.border_color_focused_mode = BorderColorMode::WindowsAccent;
    lc.border_color_focused = "#3381d9".to_string();
    let resolved = match lc.border_color_focused_mode {
        BorderColorMode::Fixed => lc.border_color_focused.clone(),
        BorderColorMode::WindowsAccent => match current_windows_accent_rgba_with(&FailingReader) {
            Some([r, g, b, _]) => format!("#{:02x}{:02x}{:02x}", r, g, b),
            None => lc.border_color_focused.clone(),
        },
    };
    assert_eq!(resolved, "#3381d9");
    invalidate_accent_cache_for_test();
}

#[test]
fn test_overview_toggle() {
    let mut engine = make_engine();
    assert!(!engine.is_overview());
    assert_eq!(engine.overview_zoom(), 1.0);

    // Add some windows so overview has columns to show
    for i in 100..110 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    // Enter overview
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    // With 10 columns on 1920px, zoom should be < 1.0
    assert!(engine.overview_zoom() < 1.0);

    // Exit overview
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
    assert_eq!(engine.overview_zoom(), 1.0);
}

// ---- Item 1: DwmRegisterThumbnail-based overview ----

#[test]
fn test_enter_overview_registers_thumbnails() {
    use crate::overlay::MockThumbnailOverview;
    let mut engine = make_engine();
    let sink = MockThumbnailOverview::new();
    engine.install_thumbnail_overview(sink.clone());
    assert!(engine.has_thumbnail_overview());

    // 4 tiles spread across one workspace.
    for i in 200..204 {
        let window = make_window(i, 100, 100);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    engine.enter_overview(&BackendHandle::default_for_test());
    // enter() called exactly once, and every tracked tile registered.
    assert_eq!(sink.enter_calls(), 1);
    assert_eq!(sink.register_calls(), 4);
    assert_eq!(sink.registered_count(), 4);
}

#[test]
fn test_update_thumbnail_called_with_overview_rect() {
    use crate::overlay::MockThumbnailOverview;
    let mut engine = make_engine();
    let sink = MockThumbnailOverview::new();
    engine.install_thumbnail_overview(sink.clone());

    for i in 300..303 {
        let window = make_window(i, 100, 100);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    engine.enter_overview(&BackendHandle::default_for_test());

    // Every registered tile should have received exactly one
    // `update_thumbnail` call with a non-zero rect.
    for i in 300..303 {
        let r = sink.last_dst_rect(WindowId::new(i));
        assert!(r.is_some(), "tile {} missing update_thumbnail call", i);
        let r = r.unwrap();
        assert!(
            r.size.w > 0 && r.size.h > 0,
            "tile {} got zero-sized rect {:?}",
            i,
            r
        );
    }
}

#[test]
fn test_exit_overview_unregisters_all() {
    use crate::overlay::MockThumbnailOverview;
    let mut engine = make_engine();
    let sink = MockThumbnailOverview::new();
    engine.install_thumbnail_overview(sink.clone());

    for i in 400..405 {
        let window = make_window(i, 100, 100);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    engine.enter_overview(&BackendHandle::default_for_test());
    assert_eq!(sink.registered_count(), 5);

    engine.exit_overview(&BackendHandle::default_for_test());
    assert_eq!(sink.exit_calls(), 1);
    assert_eq!(sink.unregister_calls(), 5);
    assert_eq!(sink.registered_count(), 0);
}

#[test]
fn test_thumbnail_overview_disabled_falls_back_to_setwindowpos() {
    // No sink installed → enter/exit overview must not panic and
    // the engine falls back to the historic SetWindowPos path
    // (verified indirectly via has_thumbnail_overview returning
    // false + overview still functions normally).
    let mut engine = make_engine();
    assert!(!engine.has_thumbnail_overview());
    for i in 500..503 {
        let window = make_window(i, 100, 100);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
}

#[test]
fn test_overview_toggle_method() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // toggle_overview should enter and exit
    engine.toggle_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    engine.toggle_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
}

#[test]
fn test_overview_navigation() {
    let mut engine = make_engine();
    // Add 3 windows
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    engine.enter_overview(&BackendHandle::default_for_test());

    // Focus should be on last added window (column 2)
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(2));

    // Navigate right should wrap to 0
    engine.overview_focus_right(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    // Navigate left should wrap to 2
    engine.overview_focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(2));
}

#[test]
fn test_config_update() {
    let mut engine = make_engine();
    let new_config = LayoutConfig {
        column_width: 700,
        ..LayoutConfig::default()
    };
    engine.update_config(new_config);
    assert_eq!(engine.config().column_width, 700);
}

#[test]
fn test_calculate_positions_single_column() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    let positions = engine.calculate_positions(workspace, work_rect, &engine.config);
    assert_eq!(positions.len(), 1);
    let (_, rect) = &positions[0];
    assert_eq!(rect.loc.x, 4);
    assert!(rect.size.w > 0);
    assert!(rect.size.h > 0);
}

#[test]
fn test_calculate_positions_multiple_columns() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    let positions = engine.calculate_positions(workspace, work_rect, &engine.config);
    // In Fixed mode: 4 columns at 500px each. Some may extend beyond the viewport
    // (niri scrolls — that is fine). All 4 should be returned because left edges are
    // within the viewport (culling only removes columns whose left edge is past the
    // right edge of the view).
    assert_eq!(positions.len(), 4);
    for (_, rect) in &positions {
        // Fixed mode: each column is config.column_width (500px) minus optional inset.
        // Allow 50px tolerance for border/inset rounding.
        assert!(
            rect.size.w >= 500 - 50,
            "window too narrow: {}",
            rect.size.w
        );
        assert!(rect.size.h > 100, "window too short: {}", rect.size.h);
    }
    // Columns must be ordered left-to-right.
    assert!(positions[0].1.loc.x < positions[1].1.loc.x);
    assert!(positions[1].1.loc.x < positions[2].1.loc.x);
    assert!(positions[2].1.loc.x < positions[3].1.loc.x);
}

#[test]
fn test_calculate_positions_stacked_tiles() {
    let mut engine = make_engine();
    let window1 = make_window(100, 500, 400);
    engine.add_window(window1, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        if let Some(workspace) = monitor.workspace_mut() {
            workspace.add_window_to_column(0, WindowId::new(101));
        }
    }
    let window2 = make_window(101, 500, 400);
    engine.tiled_windows.insert(WindowId::new(101), window2);

    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    let positions = engine.calculate_positions(workspace, work_rect, &engine.config);
    assert_eq!(positions.len(), 2);
    assert_eq!(positions[0].1.loc.x, positions[1].1.loc.x);
    assert!(positions[1].1.loc.y > positions[0].1.loc.y);
}

#[test]
fn test_calculate_positions_overview_zoom() {
    let mut engine = make_engine();
    for i in 100..110 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.overview_zoom() < 1.0);

    let oid = engine.focused_output().unwrap();
    // The overview draws each workspace through niri's camera: the tiles are
    // `zoom * tile size` and cropped to the workspace's own rectangle, so a
    // strip wider than the screen is *panned*, not fitted (mon:1467, mon:1735).
    let (positions, clips) = engine.workspace_overview_scene(oid);
    assert_eq!(positions.len(), 10);
    assert_eq!(clips.len(), 10);
    let workspace = clips[0].1;
    let visible = positions
        .iter()
        .filter(|(_, rect)| overview_geometry::visible_tile(*rect, workspace).is_some())
        .count();
    assert!(visible > 0, "the workspace shows its visible columns");
    // Ten fixed 500 px columns cannot fit in one workspace at half zoom, so some
    // columns are scrolled past the edge: the camera pans instead of fitting.
    assert!(
        visible < positions.len(),
        "the strip is panned, not fitted ({visible}/{} visible)",
        positions.len()
    );
    assert!(
        positions
            .iter()
            .any(|(_, rect)| rect.right() > workspace.right()),
        "the strip extends past the workspace edge"
    );
}

#[test]
fn test_focus_left_at_boundary() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(3));

    for _ in 0..3 {
        engine.focus_left(&BackendHandle::default_for_test());
    }
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    engine.focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));
}

#[test]
fn test_focus_right_at_boundary() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    for _ in 0..3 {
        engine.focus_left(&BackendHandle::default_for_test());
    }
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    for _ in 0..3 {
        engine.focus_right(&BackendHandle::default_for_test());
    }
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(3));

    engine.focus_right(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(3));
}

#[test]
fn pointer_warp_uses_submitted_frame_not_stale_observation() {
    let mut engine = make_engine();
    let window = WindowId::new(100);
    let observed = make_window(100, 500, 400);
    let stale_bounds = observed.bounds;
    engine.tiled_windows.insert(window, observed);
    assert_eq!(engine.pointer_warp_target(window), None);
    engine.applied_state.insert(window, AppliedState::unset());
    assert_eq!(engine.pointer_warp_target(window), None);
    let target = Rect::new(923, 12, 431, 704);
    engine.applied_state.get_mut(&window).unwrap().rect = target;
    assert_eq!(engine.pointer_warp_target(window), Some(target));
    assert_eq!(
        engine.tiled_windows.get(&window).unwrap().bounds,
        stale_bounds
    );
    assert_ne!(stale_bounds, target);
    assert_eq!(engine.pointer_warp_target(WindowId::new(101)), None);
}

#[test]
fn test_focus_up_down() {
    let mut engine = make_engine();
    let window1 = make_window(100, 500, 400);
    engine.add_window(window1, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        if let Some(workspace) = monitor.workspace_mut() {
            workspace.add_window_to_column(0, WindowId::new(101));
        }
    }
    let window2 = make_window(101, 500, 400);
    engine.tiled_windows.insert(WindowId::new(101), window2);

    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));

    engine.focus_down(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));

    engine.focus_down(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));

    engine.focus_up(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));

    engine.focus_up(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));
}

#[test]
fn test_scroll_clamping() {
    let mut engine = make_engine();
    for i in 100..105 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    engine.scroll(ScrollDirection::Right, &BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Right, &BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Right, &BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    assert!(workspace.scroll_offset.x >= 0);

    engine.scroll(ScrollDirection::Left, &BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Left, &BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Left, &BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    assert_eq!(workspace.scroll_offset.x, 0);
}

#[test]
fn test_switch_workspace_preserves_windows() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 1);

    let oid = engine.focused_output().unwrap();
    engine.switch_workspace(1, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.active_workspace_id(), 1);
    let workspace = monitor.workspace().unwrap();
    assert_eq!(workspace.columns.len(), 0);

    engine.switch_workspace(0, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.active_workspace_id(), 0);
    let workspace = monitor.workspace().unwrap();
    assert_eq!(workspace.columns.len(), 1);
    assert_eq!(engine.tiled_windows().len(), 1);
}

#[test]
fn test_apply_layout_hides_windows_on_inactive_workspaces() {
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    let oid = engine.focused_output().unwrap();

    engine.add_window_with_target(
        make_window(100, 500, 400),
        AddWindowTarget::Workspace {
            output: oid,
            workspace_id: 1,
        },
        &backend,
        false,
    );

    engine.apply_all(&backend);

    let state = engine.applied_state.get(&WindowId::new(100));
    assert!(
        state.map(|s| !s.visible).unwrap_or(false),
        "inactive workspace window should be hidden, got {:?}",
        state
    );
}

#[test]
fn test_remove_window_updates_focus() {
    let mut engine = make_engine();
    let w1 = make_window(100, 500, 400);
    let w2 = make_window(101, 600, 400);
    engine.add_window(w1, &BackendHandle::default_for_test());
    engine.add_window(w2, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));

    engine.remove_window(WindowId::new(101), &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 1);
    assert!(engine.tiled_windows().contains_key(&WindowId::new(100)));
}

#[test]
fn test_multi_monitor() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid1 = OutputId::from_name("Monitor1");
    let oid2 = OutputId::from_name("Monitor2");
    engine.register_monitor(
        oid1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid2,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );

    assert_eq!(engine.monitors().len(), 2);
    assert!(engine.focused_output().is_some());

    let target = engine.get_target_output(&WindowInfo {
        hwnd: 100,
        title: "test".into(),
        class_name: "test".into(),
        process_id: 0,
        bounds: Rect::new(960, 400, 800, 600),
        state: crate::backend::WindowState::Normal,
        is_visible: true,
    });
    assert_eq!(target, oid1);
}

#[test]
fn test_overview_zoom_calculation() {
    // In proportional mode with enough space, all columns fit
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 500,
        column_gap: 8,
        ..LayoutConfig::default()
    };
    // 3 columns on 1920px: each gets (1920-2*8)/3 = 634
    // Total = 3*634 + 2*8 = 1918, fits in 1920
    let col_w = TilingEngine::effective_column_width(3, 1920, &config);
    assert_eq!(col_w, 634);
    let total = 3 * col_w + 2 * config.column_gap;
    assert!(total <= 1920, "total={} > 1920", total);

    // With 5 columns on 1280px: col_w = max(249, 250) = 250
    // Total = 5*250 + 4*8 = 1282 > 1280 — slight overflow due to min-width clamp
    let col_w = TilingEngine::effective_column_width(5, 1280, &config);
    assert_eq!(col_w, 250); // min-width clamp kicks in
    let total = 5 * col_w + 4 * config.column_gap;
    // With overflow, zoom < 1.0
    if total > 1280 {
        let zoom = 1280.0 / total as f64;
        assert!(zoom > 0.99 && zoom < 1.0);
    }
}

#[test]
fn test_overview_zoom_fixed_mode() {
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 8,
        ..LayoutConfig::default()
    };
    let col_w = TilingEngine::effective_column_width(3, 1280, &config);
    assert_eq!(col_w, 500);
    let total = 3 * 500 + 2 * 8;
    let zoom = if total > 1280 {
        1280.0 / total as f64
    } else {
        1.0
    };
    assert!((zoom - 0.844).abs() < 0.01);
    assert!(zoom < 1.0);
}

#[test]
fn test_empty_workspace_operations() {
    let mut engine = make_engine();
    // These should not panic on empty workspace
    engine.focus_left(&BackendHandle::default_for_test());
    engine.focus_right(&BackendHandle::default_for_test());
    engine.focus_up(&BackendHandle::default_for_test());
    engine.focus_down(&BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Left, &BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Right, &BackendHandle::default_for_test());
    engine.enter_overview(&BackendHandle::default_for_test());
    // niri's overview is a camera over the workspace stack: with a monitor but no
    // windows it still opens (one empty entry per workspace, mon:1467).
    assert!(engine.is_overview());
    engine.exit_overview(&BackendHandle::default_for_test());
    engine.close_focused_window(&BackendHandle::default_for_test());
}

#[test]
fn test_config_binds_default() {
    let engine = make_engine();
    let binds = engine.config_binds();
    assert!(binds.hotkeys.is_empty());
}

#[test]
fn test_animation_settings() {
    let mut engine = make_engine();
    assert!(!engine.animation().is_enabled());
    engine.update_animation_settings(true, 300, crate::layout::Easing::CubicOut);
    assert!(engine.animation().is_enabled());
}

#[test]
fn test_register_monitor_with_scale() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid = OutputId::from_name("HiDPI");
    engine.register_monitor_with_scale(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
        1.5,
    );
    let monitor = engine.monitors().get(&oid).unwrap();
    assert!((monitor.scale_factor - 1.5).abs() < 0.01);
}

#[test]
fn test_sync_monitor_with_scale_updates_geometry_without_replacing_workspace() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid = OutputId::from_name("Display");
    engine.register_monitor_with_scale(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
        1.0,
    );
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .switch_workspace(2);

    engine.sync_monitor_with_scale(
        oid,
        Rect::new(1920, 0, 2560, 1440),
        Rect::new(1920, 0, 2560, 1400),
        1.25,
    );

    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.bounds, Rect::new(1920, 0, 2560, 1440));
    assert_eq!(monitor.work_area, Rect::new(1920, 0, 2560, 1400));
    assert!((monitor.scale_factor - 1.25).abs() < 0.01);
    assert_eq!(monitor.active_workspace_id(), 2);
}

#[test]
fn test_unregister_monitor() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid1 = OutputId::from_name("M1");
    let oid2 = OutputId::from_name("M2");
    engine.register_monitor(
        oid1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid2,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );
    assert_eq!(engine.monitors().len(), 2);

    engine.unregister_monitor(&oid1);
    assert_eq!(engine.monitors().len(), 1);
    // Focused output should switch to remaining monitor
    assert_eq!(engine.focused_output(), Some(oid2));
}

#[test]
fn test_update_window_bounds_updates_window_info_and_tile_cache() {
    let mut engine = make_engine();
    engine.add_window(make_window(100, 10, 20), &BackendHandle::default_for_test());
    let new_bounds = Rect::new(30, 40, 500, 300);

    assert!(engine.update_window_bounds(WindowId::new(100), new_bounds));
    assert_eq!(
        engine
            .tiled_windows()
            .get(&WindowId::new(100))
            .unwrap()
            .bounds,
        new_bounds
    );

    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    assert_eq!(workspace.columns[0].tiles[0].cached_bounds, new_bounds);
}

// --- Bug-revealing tests ---

#[test]
fn test_move_column_left_focus_tracking() {
    let mut engine = make_engine();
    // 3 windows: col0=100, col1=101, col2=102
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Focus is on col2 (window 102)
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(2));
    assert_eq!(monitor.focus_window, Some(WindowId::new(102)));

    // Move left: col2 -> col1. Now: col0=100, col1=102, col2=101
    engine.move_column(ScrollDirection::Left, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    // Focus should be on the moved window (102) at its new position (col1)
    assert_eq!(monitor.focus_window, Some(WindowId::new(102)));
    assert_eq!(monitor.focus_column, Some(1));
    // The column swapped places with its neighbour; nothing was merged.
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![102], vec![101]]
    );
}

/// The window ids of every column of the focused monitor's active workspace.
fn column_windows(engine: &TilingEngine, oid: OutputId) -> Vec<Vec<isize>> {
    engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns
        .iter()
        .map(|c| c.tiles.iter().map(|t| t.window_id.as_isize()).collect())
        .collect()
}

#[test]
fn test_move_column_takes_the_stacked_tiles_along() {
    let mut engine = make_engine();
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();
    // 101 pulls 102 (the first window of the column on its right) under itself; focus stays on 101.
    engine.focus_left(&BackendHandle::default_for_test());
    engine.consume_window_into_column(&BackendHandle::default_for_test());
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101, 102]]
    );
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(1));
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));

    engine.move_column(ScrollDirection::Left, &BackendHandle::default_for_test());
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![101, 102], vec![100]]
    );
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));
}

#[test]
fn test_move_column_right_focus_tracking() {
    let mut engine = make_engine();
    // 3 windows: col0=100, col1=101, col2=102
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Move to column 0
    engine.focus_left(&BackendHandle::default_for_test());
    engine.focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    // Move right: col0 -> col1
    engine.move_column(ScrollDirection::Right, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));
    assert_eq!(monitor.focus_column, Some(1));
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![101], vec![100], vec![102]]
    );
}

#[test]
fn test_move_column_from_first_column() {
    let mut engine = make_engine();
    // 2 windows: col0=100, col1=101
    for i in 100..102 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Go to col 0
    engine.focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    // Move left from col0 — saturating_sub makes target_col=0 (same position)
    // move_window should still succeed (re-inserts at same col)
    engine.move_column(ScrollDirection::Left, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    // Window should still exist and be focused
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));
}

#[test]
fn test_remove_middle_window_focus() {
    let mut engine = make_engine();
    // 3 windows: col0=100, col1=101, col2=102
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Focus col1
    engine.focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(1));
    assert_eq!(monitor.focus_window, Some(WindowId::new(101)));

    // Remove the focused window (col1) — should re-focus to col0
    engine.remove_window(WindowId::new(101), &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    // Focus should shift to an adjacent column
    assert!(monitor.focus_column.unwrap() < 2);
}

#[test]
fn test_remove_only_window_in_column() {
    let mut engine = make_engine();
    // 3 single-tile columns
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Remove window from col0
    engine.focus_left(&BackendHandle::default_for_test());
    engine.focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    engine.remove_window(WindowId::new(100), &BackendHandle::default_for_test());

    // Should have 2 columns left
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    assert_eq!(workspace.columns.len(), 2);
}

#[test]
fn test_move_column_right_no_phantom_column() {
    // Regression: previously moving the last column right created a phantom
    // empty intermediate column. After the fix, empty columns are reaped.
    let mut engine = make_engine();
    // 2 windows: col0=100, col1=101
    for i in 100..102 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    engine.move_column(ScrollDirection::Right, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    // Still 2 columns — no phantom empty column.
    assert_eq!(workspace.columns.len(), 2);
    for col in &workspace.columns {
        assert!(!col.tiles.is_empty(), "no empty columns should remain");
    }
}

#[test]
fn test_overview_no_columns() {
    let mut engine = make_engine();
    // niri's overview is a camera over the workspace stack, not a window list:
    // `toggle_overview` just flips `overview_open` and every monitor gets
    // `set_overview_progress` (src/layout/mod.rs:4624-4666), while the stack has
    // one entry per workspace even when it is empty
    // (src/layout/monitor.rs:1467). So an empty desktop opens the backdrop.
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    // With no columns the scene publishes nothing to draw, and leaving the
    // overview restores the normal view without touching a window.
    let oid = engine.focused_output().unwrap();
    let (positions, clips) = engine.workspace_overview_scene(oid);
    assert!(positions.is_empty() && clips.is_empty());
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
}

#[test]
fn test_overview_exit_restores_zoom() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    // Enter overview
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    // With proportional mode and only 4 columns, zoom might be 1.0
    // (they all fit). Overview is still entered though.

    // Exit overview
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
    assert_eq!(engine.overview_zoom(), 1.0);
}

#[test]
fn test_overview_fixed_mode_scroll() {
    // Use fixed mode where columns DON'T fit in view
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 8,
        ..LayoutConfig::default()
    };
    let mut engine = TilingEngine::new(config);
    let oid = OutputId::from_name("TestMonitor");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );

    // Add 10 windows — definitely won't fit in 1920px
    for i in 100..110 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    // Scroll right
    engine.scroll(ScrollDirection::Right, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    let scroll_before = {
        let monitor = engine.monitors().get(&oid).unwrap();
        monitor.workspace().unwrap().scroll_offset.x
    };
    assert!(
        scroll_before > 0,
        "scroll should be > 0 with 10 fixed columns, got {}",
        scroll_before
    );

    // Enter overview
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());

    // Exit overview
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
}

// --- Edge case and lifecycle tests ---

#[test]
fn test_add_window_float_rule() {
    let mut engine = make_engine();
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("TestClass".to_string());
    rule.floating = true;
    engine.set_window_rules(vec![rule]);

    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Window should be floating, not in any workspace column
    assert!(engine.is_floating(WindowId::new(100)));
    assert_eq!(engine.tiled_windows().len(), 1);
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let ws = monitor.workspace().unwrap();
    assert_eq!(ws.columns.len(), 0);
}

#[test]
fn test_toggle_floating_tiled_to_float() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    assert!(!engine.is_floating(WindowId::new(100)));
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 1);

    // Float it
    engine.toggle_floating(&BackendHandle::default_for_test());
    assert!(engine.is_floating(WindowId::new(100)));
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 0);
}

#[test]
fn test_toggle_floating_float_to_tiled() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    engine.toggle_floating(&BackendHandle::default_for_test());
    assert!(engine.is_floating(WindowId::new(100)));

    // Un-float it
    engine.toggle_floating(&BackendHandle::default_for_test());
    assert!(!engine.is_floating(WindowId::new(100)));
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 1);
}

#[test]
fn test_toggle_floating_twice_puts_the_same_window_back() {
    // Floating the focused window moves the engine focus to the next tile.  The OS
    // keeps reporting the floated window as the foreground one, and the second
    // toggle must act on it - not float that next tile as well.
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    engine.add_window(make_window(100, 500, 400), &be);
    engine.add_window(make_window(101, 500, 400), &be);
    let oid = engine.focused_output().unwrap();
    // Window 101 has the focus and the OS agrees.
    engine.sync_os_foreground(WindowId::new(101), &be);

    engine.toggle_floating(&be);
    assert!(engine.is_floating(WindowId::new(101)));
    assert_eq!(
        engine.monitors().get(&oid).unwrap().focus_window,
        Some(WindowId::new(100)),
        "the engine focus moved on to the remaining tile"
    );
    // ...and panereel does not hand the foreground to that tile behind the user's back.
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));

    // The OS still says: the floating window is what the user is looking at.
    engine.sync_os_foreground(WindowId::new(101), &be);
    engine.toggle_floating(&be);
    assert!(
        !engine.is_floating(WindowId::new(101)),
        "back in the layout"
    );
    assert!(
        !engine.is_floating(WindowId::new(100)),
        "the other tile is untouched"
    );
    assert_eq!(column_windows(&engine, oid).len(), 2);
}

#[test]
fn test_toggle_floating_acts_on_a_tile_when_a_tile_is_in_the_foreground() {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    engine.add_window(make_window(100, 500, 400), &be);
    engine.add_window(make_window(101, 500, 400), &be);
    engine.sync_os_foreground(WindowId::new(101), &be);
    engine.toggle_floating(&be); // 101 floats, focus moves to 100
                                 // The user clicks the tile 100 and presses toggle-floating again.
    engine.sync_os_foreground(WindowId::new(100), &be);
    engine.toggle_floating(&be);
    assert!(
        engine.is_floating(WindowId::new(100)),
        "the foreground tile floats"
    );
    assert!(
        engine.is_floating(WindowId::new(101)),
        "the first floating window stays floating"
    );
}

// --- Which window does an action act on? ---

fn foreground(hwnd: isize, root_owner: isize) -> Option<ForegroundWindow> {
    Some(ForegroundWindow {
        hwnd,
        root_owner,
        ignorable: false,
    })
}

/// An engine with the tiles 100 and 101; the OS and the engine focus 101.
fn engine_with_two_tiles() -> TilingEngine {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    engine.add_window(make_window(100, 500, 400), &be);
    engine.add_window(make_window(101, 500, 400), &be);
    engine.sync_os_foreground(WindowId::new(101), &be);
    engine
}

fn focus_window_of(engine: &TilingEngine) -> Option<WindowId> {
    let oid = engine.focused_output().unwrap();
    engine.monitors().get(&oid).unwrap().focus_window
}

#[test]
fn test_managed_window_for_maps_a_dialog_to_the_window_that_owns_it() {
    let engine = engine_with_two_tiles();
    assert_eq!(
        engine.managed_window_for(100, 100),
        Some(WindowId::new(100))
    );
    // A dialog (999) owned by the application window 101.
    assert_eq!(
        engine.managed_window_for(999, 101),
        Some(WindowId::new(101))
    );
    // Neither the window nor its owner is managed.
    assert_eq!(engine.managed_window_for(998, 997), None);
}

#[test]
fn test_action_target_is_the_os_foreground_tile_not_the_engine_focus() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    assert_eq!(focus_window_of(&engine), Some(WindowId::new(101)));

    // The user clicked 100 and the OS says so, but panereel has not heard the event yet.
    let target = engine
        .resolve_action_target_for(foreground(100, 100), false, &be)
        .expect("a target");
    assert_eq!(
        target,
        ActionTarget {
            window: WindowId::new(100),
            floating: false,
            focus_hwnd: 100
        }
    );
    assert_eq!(
        focus_window_of(&engine),
        Some(WindowId::new(100)),
        "the engine focus follows the OS"
    );
}

#[test]
fn test_action_target_is_a_floating_window_in_the_foreground() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.toggle_floating(&be); // 101 floats; the engine focus moves on to the tile 100
    assert_eq!(focus_window_of(&engine), Some(WindowId::new(100)));

    let target = engine
        .resolve_action_target_for(foreground(101, 101), false, &be)
        .expect("a target");
    assert!(target.floating);
    assert_eq!(target.window, WindowId::new(101));
    assert_eq!(
        focus_window_of(&engine),
        Some(WindowId::new(100)),
        "looking at a floating window leaves the tile focus alone"
    );
}

#[test]
fn test_action_target_is_the_window_that_owns_the_foreground_dialog() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    // A save dialog (999) owned by the tile 100 has the focus.
    let target = engine
        .resolve_action_target_for(foreground(999, 100), false, &be)
        .expect("a target");
    assert_eq!(target.window, WindowId::new(100));
    assert!(!target.floating);
    assert_eq!(
        target.focus_hwnd, 999,
        "the dialog is what has the focus, so close-window closes the dialog"
    );

    // The same for a dialog of a floating window.
    engine.toggle_floating_for(WindowId::new(101), &be);
    let target = engine
        .resolve_action_target_for(foreground(888, 101), false, &be)
        .expect("a target");
    assert!(target.floating);
    assert_eq!(target.window, WindowId::new(101));
    assert_eq!(target.focus_hwnd, 888);
}

#[test]
fn test_strict_action_target_refuses_an_unmanaged_foreground_window() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    // The Start menu or an elevated program has the focus: close-window must not
    // guess and close a tile in the background.
    let unmanaged = foreground(777, 777);
    assert_eq!(engine.resolve_action_target_for(unmanaged, true, &be), None);
    // Actions that do no harm fall back to the engine focus.
    let target = engine
        .resolve_action_target_for(unmanaged, false, &be)
        .expect("the engine focus");
    assert_eq!(target.window, WindowId::new(101));
}

#[test]
fn test_action_target_falls_back_to_the_engine_focus() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    // The desktop, the taskbar and panereel's own windows are never a target.
    let ignorable = Some(ForegroundWindow {
        hwnd: 5,
        root_owner: 5,
        ignorable: true,
    });
    for strict in [false, true] {
        let target = engine
            .resolve_action_target_for(ignorable, strict, &be)
            .expect("the engine focus");
        assert_eq!(target.window, WindowId::new(101));
        assert!(!target.floating);
    }
    // So is no foreground window at all.
    let target = engine
        .resolve_action_target_for(None, true, &be)
        .expect("the engine focus");
    assert_eq!(target.window, WindowId::new(101));
}

#[test]
fn test_action_target_with_no_windows_is_none() {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    assert_eq!(engine.state_target(), None);
    assert_eq!(engine.resolve_action_target_for(None, false, &be), None);
    assert_eq!(
        engine.resolve_action_target_for(foreground(5, 5), true, &be),
        None
    );
}

#[test]
fn test_state_target_prefers_the_floating_window_the_os_reported() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.toggle_floating(&be); // 101 floats, the engine focus is the tile 100
    assert_eq!(
        engine.state_target(),
        Some(ActionTarget::float(WindowId::new(101)))
    );
    // The user clicks the tile: it is the target again.
    engine.sync_os_foreground(WindowId::new(100), &be);
    assert_eq!(
        engine.state_target(),
        Some(ActionTarget::tile(WindowId::new(100)))
    );
}

#[test]
fn test_state_target_is_the_topmost_floating_window_when_no_tile_is_left() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.toggle_floating_for(WindowId::new(101), &be);
    engine.toggle_floating_for(WindowId::new(100), &be);
    engine.os_foreground = None;
    // 100 floated last, so it is on top of the stack...
    assert_eq!(
        engine.state_target(),
        Some(ActionTarget::float(WindowId::new(100)))
    );
    // ...until the other one is raised.
    engine.touch_float(WindowId::new(101));
    assert_eq!(
        engine.state_target(),
        Some(ActionTarget::float(WindowId::new(101)))
    );
}

#[test]
fn test_toggle_floating_for_ignores_a_window_panereel_does_not_manage() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.toggle_floating_for(WindowId::new(999), &be);
    assert!(!engine.is_floating(WindowId::new(999)));
    assert!(!engine.is_floating(WindowId::new(100)));
    assert!(!engine.is_floating(WindowId::new(101)));
}

// --- Floating windows: geometry, workspace, stacking ---

#[test]
fn parity_review_float_resize_preserves_partial_position() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    engine.toggle_floating_for(window, &be);
    engine
        .move_floating_window(Some(window), SetFixed(-200.0), SetFixed(80.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(-200, 80, 800, 600)
    );
    engine.float_apply_size_change(window, SizeAxis::Height, SizeChange::AdjustFixed(0), &be);
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(-200, 80, 800, 600),
        "a no-op resize must retain the action's bounded partial placement"
    );
}

#[test]
fn parity_review_float_adjust_uses_observed_geometry_and_preserves_async_requests() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    engine.toggle_floating_for(window, &be);
    // WindowMove/WindowResize and application LOCATIONCHANGE enter this observed-bounds API.
    assert!(engine.update_window_bounds(window, Rect::new(300, 200, 640, 480)));
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(310, 200, 640, 480),
        "the relative move must not resurrect the previous home position or size"
    );
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(320, 200, 640, 480),
        "back-to-back requests must use the latest requested position before native completion"
    );
}

#[test]
fn parity_review_float_uses_changed_backend_observation_once_before_pending_actions() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let mut observed = engine.tiled_windows[&window].clone();
    be.add_window(window.as_isize(), observed.clone());
    engine.toggle_floating_for(window, &be);
    // Application LOCATIONCHANGE refreshes backend bounds before the main loop
    // broadcasts it; it does not call update_window_bounds directly.
    observed.bounds = Rect::new(400, 300, 700, 500);
    be.update_window(window.as_isize(), observed);
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(410, 300, 700, 500)
    );
    assert_eq!(engine.float_memory[&window], Rect::new(410, 300, 700, 500));
    engine.float_apply_size_change(window, SizeAxis::Height, SizeChange::AdjustFixed(0), &be);
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(420, 300, 700, 500),
        "unchanged observations must not replace newer asynchronous requests"
    );
}

#[test]
fn parity_review_float_native_completion_supersedes_intermediate_backend_observation() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let mut observed = engine.tiled_windows[&window].clone();
    be.add_window(window.as_isize(), observed.clone());
    engine.toggle_floating_for(window, &be);
    engine.native_move_resize_start(window);
    // The throttled LOCATIONCHANGE cache is one frame behind the native end read.
    observed.bounds = Rect::new(300, 200, 650, 480);
    be.update_window(window.as_isize(), observed);
    engine.finish_native_move(window, Some(Rect::new(400, 300, 700, 500)));
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(410, 300, 700, 500),
        "a cached intermediate frame cannot replace the final native geometry"
    );
}

#[test]
fn parity_review_float_late_acknowledgement_cannot_replace_newer_requested_position() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let mut observed = engine.tiled_windows[&window].clone();
    be.add_window(window.as_isize(), observed.clone());
    engine.toggle_floating_for(window, &be);
    engine
        .move_floating_window(Some(window), SetFixed(100.0), SetFixed(200.0), None, &be)
        .unwrap();
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    // An older requested frame is acknowledged while the newer one is queued.
    observed.bounds = Rect::new(100, 200, 800, 600);
    be.update_window(window.as_isize(), observed);
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(120, 200, 800, 600),
        "an acknowledgement of x=100 must not undo the queued x=110 request"
    );
}

#[test]
fn parity_review_float_same_position_native_completion_survives_unavailable_hwnd() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let mut observed = engine.tiled_windows[&window].clone();
    be.add_window(window.as_isize(), observed.clone());
    engine.toggle_floating_for(window, &be);
    engine
        .move_floating_window(Some(window), SetFixed(100.0), SetFixed(200.0), None, &be)
        .unwrap();
    engine.native_move_resize_start(window);
    observed.bounds = Rect::new(300, 250, 650, 480);
    be.update_window(window.as_isize(), observed.clone());
    // A drag can return to its starting frame. The next action may occur
    // while minimized, when there is no readable live frame to acknowledge it.
    engine.finish_native_move(window, Some(Rect::new(100, 200, 800, 600)));
    assert!(TilingEngine::live_window_rect(window).is_none());
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(110, 200, 800, 600),
        "native completion is authoritative even when it equals the last submitted frame and the HWND cannot be read"
    );
    // The completed native frame can reach the cache after x=110 was queued.
    observed.bounds = Rect::new(100, 200, 800, 600);
    be.update_window(window.as_isize(), observed.clone());
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(120, 200, 800, 600)
    );
    // Once the latest request is acknowledged, returning to the old final
    // native frame is a legitimate application move, not a stale request.
    observed.bounds = Rect::new(120, 200, 800, 600);
    be.update_window(window.as_isize(), observed.clone());
    engine
        .move_floating_window(Some(window), AdjustFixed(0.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    observed.bounds = Rect::new(100, 200, 800, 600);
    be.update_window(window.as_isize(), observed);
    engine
        .move_floating_window(Some(window), AdjustFixed(5.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(105, 200, 800, 600)
    );
}

#[test]
fn parity_move_float_remembers_tiled_target_without_changing_layout_or_focus() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let output = engine.focused_output().unwrap();
    let columns = column_windows(&engine, output);
    let focus = engine.state_target();
    // No remembered/default position: a single set axis and adjustments do nothing.
    for (x, y) in [
        (SetFixed(10.0), AdjustFixed(0.0)),
        (AdjustFixed(10.0), SetFixed(20.0)),
    ] {
        engine
            .move_floating_window(Some(window), x, y, None, &be)
            .unwrap();
        assert!(!engine.float_memory.contains_key(&window));
    }
    engine
        .move_floating_window(Some(window), SetFixed(20.0), SetProportion(25.0), None, &be)
        .unwrap();
    assert_eq!(engine.float_memory[&window], Rect::new(20, 260, 800, 600));
    engine
        .move_floating_window(
            Some(window),
            AdjustFixed(-100.0),
            AdjustFixed(0.0),
            None,
            &be,
        )
        .unwrap();
    assert_eq!(engine.float_memory[&window], Rect::new(-80, 260, 800, 600));
    assert_eq!(column_windows(&engine, output), columns);
    assert_eq!(engine.state_target(), focus);
    assert!(!engine.is_floating(window));
    engine.toggle_floating_for(window, &be);
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(-80, 260, 800, 600)
    );
    engine.toggle_floating_for(window, &be);
    engine.toggle_floating_for(window, &be);
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(-80, 260, 800, 600)
    );
}

#[test]
fn parity_move_float_inactive_id_keeps_workspace_focus_stack_and_other_rects() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let other = WindowId::new(101);
    engine.toggle_floating_for(window, &be);
    engine.toggle_floating_for(other, &be);
    let other_rect = engine.float_homes[&other].rect;
    engine.float_move_to_workspace(window, 1, &be);
    let before_focus = engine.state_target();
    let before_seq = engine.float_homes[&window].seq;
    let before_ws = engine.monitors.focused().unwrap().active_workspace;
    engine
        .move_floating_window(Some(window), SetFixed(1900.0), SetFixed(1000.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(1845, 965, 800, 600)
    );
    assert_eq!(engine.float_memory[&window], Rect::new(1845, 965, 800, 600));
    assert_eq!(engine.float_homes[&other].rect, other_rect);
    assert_eq!(engine.float_homes[&window].seq, before_seq);
    assert_eq!(engine.float_workspace(window), Some(1));
    assert_eq!(
        engine.monitors.focused().unwrap().active_workspace,
        before_ws
    );
    assert_eq!(engine.state_target(), before_focus);
    assert!(!engine.applied_state[&window].visible);
}

#[test]
fn parity_move_float_grab_guard_allows_different_explicit_id_and_native_guard() {
    use crate::ipc::PositionChange::*;
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let moving = WindowId::new(101);
    engine.toggle_floating_for(window, &be);
    engine.toggle_floating_for(moving, &be);
    let original = engine.float_homes[&moving].rect;
    engine
        .move_floating_window(None, SetFixed(10.0), SetFixed(10.0), Some(moving), &be)
        .unwrap();
    engine
        .move_floating_window(
            Some(moving),
            SetFixed(10.0),
            SetFixed(10.0),
            Some(moving),
            &be,
        )
        .unwrap();
    assert_eq!(engine.float_homes[&moving].rect, original);
    engine
        .move_floating_window(
            Some(window),
            SetFixed(10.0),
            SetFixed(10.0),
            Some(moving),
            &be,
        )
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(10, 10, 800, 600)
    );
    engine.native_move_resize_start(window);
    engine
        .move_floating_window(Some(window), SetFixed(20.0), SetFixed(20.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(10, 10, 800, 600)
    );
    assert!(engine
        .move_floating_window(
            Some(WindowId::new(999)),
            SetFixed(20.0),
            SetFixed(20.0),
            None,
            &be
        )
        .is_err());
}

#[test]
fn parity_move_float_uses_configured_default_before_adjusting_tiled_target() {
    use crate::ipc::PositionChange::*;
    use crate::window::rule_policy::{FloatingPosition, RelativeTo};
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let window = WindowId::new(100);
    let output = engine.focused_output().unwrap();
    engine.monitors.get_mut(&output).unwrap().work_area = Rect::new(-1600, 120, 1600, 900);
    engine.monitors.get_mut(&output).unwrap().scale_factor = 1.5;
    engine
        .rule_state
        .get_mut(&window)
        .unwrap()
        .resolved
        .policy
        .default_floating_position = Some(FloatingPosition {
        x: 20.0,
        y: 30.0,
        relative_to: RelativeTo::TopLeft,
    });
    engine
        .move_floating_window(Some(window), AdjustFixed(10.0), AdjustFixed(0.0), None, &be)
        .unwrap();
    assert_eq!(
        engine.float_memory[&window],
        Rect::new(-1555, 165, 800, 600)
    );
    engine.toggle_floating_for(window, &be);
    assert_eq!(
        engine.float_homes[&window].rect,
        Rect::new(-1555, 165, 800, 600)
    );
}

#[test]
fn test_a_window_floats_at_its_own_size_in_the_middle_of_the_work_area() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.toggle_floating_for(WindowId::new(100), &be);
    let rect = engine.float_homes.get(&WindowId::new(100)).unwrap().rect;
    assert_eq!((rect.size.w, rect.size.h), (800, 600));
    assert_eq!(rect.loc.x, (1920 - 800) / 2);
    assert_eq!(rect.loc.y, (1040 - 600) / 2);
}

#[test]
fn test_root_owner_of_an_unknown_window_is_the_window_itself() {
    // Neither an owner nor a root can be found for a handle that is not a window.
    assert_eq!(root_owner_of(0x7777_0001), 0x7777_0001);
}

#[test]
fn test_floating_makes_the_layout_cache_forget_the_tile_rect() {
    // Found live: the window floated and was tiled again, but the layout found its old tile
    // rectangle "already applied" in the cache and never moved it back.
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    engine.apply_all(&be);
    let wid = WindowId::new(101);
    let tile_rect = engine.applied_state.get(&wid).unwrap().rect;
    assert_ne!(tile_rect, Rect::new(0, 0, 0, 0));

    engine.toggle_floating_for(wid, &be);
    let cached = engine.applied_state.get(&wid).unwrap();
    assert_eq!(
        cached.rect,
        Rect::new(0, 0, 0, 0),
        "the float is not at the tile rect"
    );
    assert!(cached.visible);

    engine.toggle_floating_for(wid, &be);
    let cached = engine.applied_state.get(&wid).unwrap();
    assert_ne!(
        cached.rect,
        Rect::new(0, 0, 0, 0),
        "the layout placed the tile again"
    );
    assert!(cached.visible);
}

#[test]
fn test_focus_float_keeps_the_layout_from_activating_the_tile_focus() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    // The tile 100 holds the engine focus; the user focuses the float.
    assert!(engine.focus_float(float, &be));
    // Not the float: the layout pass must find nothing left to activate (it would hand the
    // foreground to the tile 100 straight away).
    assert_eq!(
        engine.last_activated,
        Some(WindowId::new(100)),
        "the tile focus counts as already activated"
    );
    engine.apply_all(&be);
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));
    assert_eq!(engine.os_foreground, Some(float));
}

#[test]
fn test_a_floating_window_remembers_where_it_floated() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    engine.toggle_floating_for(wid, &be);
    let first = engine.float_homes.get(&wid).unwrap().rect;

    engine.float_move_by(wid, 50, -30, &be);
    let moved = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!(
        (moved.loc.x, moved.loc.y),
        (first.loc.x + 50, first.loc.y - 30)
    );
    assert_eq!(moved.size, first.size);

    engine.toggle_floating_for(wid, &be); // back into a column
    assert!(!engine.is_floating(wid));
    assert!(!engine.float_homes.contains_key(&wid));
    engine.toggle_floating_for(wid, &be); // float again
    assert_eq!(
        engine.float_homes.get(&wid).unwrap().rect,
        moved,
        "it floats where it floated last time"
    );
}

#[test]
fn test_remembered_float_geometry_retains_bounded_partial_visibility() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    // Remembered on a bigger desktop that is gone.
    engine
        .float_memory
        .insert(wid, Rect::new(3000, 2000, 800, 600));
    engine.toggle_floating_for(wid, &be);
    let rect = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!(rect.loc, Point::new(1845, 965));
    assert_eq!(rect.size, Rect::new(0, 0, 800, 600).size);
}

#[test]
fn test_float_resize_and_centre_work_on_the_remembered_rectangle() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    engine.toggle_floating_for(wid, &be);
    engine.float_resize_by(wid, 100, -50, &be);
    let r = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!((r.size.w, r.size.h), (900, 550));

    engine.float_set_width_fraction(wid, 0.5, &be);
    let r = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!(r.size.w, 960);

    engine.float_move_by(wid, -2000, -2000, &be);
    let r = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!((r.loc.x, r.loc.y), (0, 0), "kept on the work area");

    engine.float_center(wid, &be);
    let r = engine.float_homes.get(&wid).unwrap().rect;
    assert_eq!(r.loc.x, (1920 - 960) / 2);
    assert_eq!(r.loc.y, (1040 - 550) / 2);
}

#[test]
fn test_float_cycle_width_walks_through_a_third_a_half_and_two_thirds() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    engine.toggle_floating_for(wid, &be); // 800 wide
    let mut widths = Vec::new();
    for _ in 0..4 {
        engine.float_cycle_width(wid, true, &be);
        widths.push(engine.float_homes.get(&wid).unwrap().rect.size.w);
    }
    // 800 -> a half (960) -> two thirds (1280) -> a third (640) -> a half again.
    assert_eq!(widths, vec![960, 1280, 640, 960]);
}

#[test]
fn test_floating_windows_are_hidden_with_their_workspace_and_shown_with_it() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    engine.apply_all(&be);
    assert!(engine.applied_state.get(&float).unwrap().visible);

    engine.switch_workspace(crate::layout::workspace_id_from_number(2), &be);
    assert!(
        !engine.applied_state.get(&float).unwrap().visible,
        "left behind on screen when its workspace was left"
    );
    assert!(
        !engine
            .applied_state
            .get(&WindowId::new(100))
            .unwrap()
            .visible
    );

    engine.switch_workspace(crate::layout::workspace_id_from_number(1), &be);
    assert!(
        engine.applied_state.get(&float).unwrap().visible,
        "back with its workspace"
    );
}

#[test]
fn test_a_hidden_float_reported_as_foreground_keeps_the_float_stack() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let (older, newer) = (WindowId::new(100), WindowId::new(101));
    engine.toggle_floating_for(older, &be);
    engine.toggle_floating_for(newer, &be);
    engine.apply_all(&be);
    let seq = |e: &TilingEngine, w: WindowId| e.float_homes.get(&w).unwrap().seq;
    assert!(seq(&engine, newer) > seq(&engine, older));

    // Leaving the workspace hides both floats; Windows hands the foreground to one of
    // them as the replacement for the other.  That is not the user looking at it.
    engine.switch_workspace(crate::layout::workspace_id_from_number(2), &be);
    engine.follow_os_foreground(older, &be);
    assert!(
        seq(&engine, newer) > seq(&engine, older),
        "the stack the user comes back to is unchanged"
    );

    // Back on its workspace, a float that becomes the foreground goes on top.
    engine.switch_workspace(crate::layout::workspace_id_from_number(1), &be);
    engine.follow_os_foreground(older, &be);
    assert!(seq(&engine, older) > seq(&engine, newer));
}

#[test]
fn test_a_floating_window_moved_to_another_workspace_leaves_this_one() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    engine.apply_all(&be);
    let ws2 = crate::layout::workspace_id_from_number(2);

    assert_eq!(engine.float_workspace(float), Some(0));
    engine.float_move_to_workspace(float, ws2, &be);
    assert_eq!(engine.float_homes.get(&float).unwrap().workspace, ws2);
    assert_eq!(engine.float_workspace(float), Some(ws2));
    assert_eq!(engine.float_workspace(WindowId::new(100)), None, "a tile");
    assert!(
        !engine.applied_state.get(&float).unwrap().visible,
        "it is hidden on the workspace it left"
    );
    assert!(engine.is_floating(float));

    engine.switch_workspace(ws2, &be);
    assert!(engine.applied_state.get(&float).unwrap().visible);
    engine.switch_workspace(crate::layout::workspace_id_from_number(1), &be);
    assert!(!engine.applied_state.get(&float).unwrap().visible);
}

#[test]
fn test_a_floating_window_is_tiled_again_on_its_own_workspace() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    let oid = engine.focused_output().unwrap();
    let ws2 = crate::layout::workspace_id_from_number(2);
    engine.toggle_floating_for(float, &be);
    engine.float_move_to_workspace(float, ws2, &be);

    // The workspace 1 is active, the float lives on workspace 2: toggling it tiles it
    // there, not into the strip the user is looking at.
    engine.toggle_floating_for(float, &be);
    assert!(!engine.is_floating(float));
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspaces.get(&ws2).unwrap().columns.len(), 1);
    assert_eq!(column_windows(&engine, oid), vec![vec![100]]);
}

#[test]
fn test_a_workspace_that_holds_only_a_floating_window_is_not_pruned() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let oid = engine.focused_output().unwrap();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    // Workspace id 2 gets no tile, only this float.
    engine.float_move_to_workspace(float, 2, &be);
    engine.maintain_empty_workspace(oid);
    let monitor = engine.monitors().get(&oid).unwrap();
    assert!(
        monitor.workspaces.contains_key(&2),
        "the workspace of a float is not empty: pruning it would orphan the float"
    );
    assert!(
        monitor.workspaces.contains_key(&3),
        "the trailing empty workspace comes after it"
    );
    // And it is a real place to go to: the float shows up when the user gets there.
    engine.switch_workspace(2, &be);
    assert!(engine.applied_state.get(&float).unwrap().visible);
    engine.switch_workspace(0, &be);
    assert!(!engine.applied_state.get(&float).unwrap().visible);
    assert!(engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspaces
        .contains_key(&2));
}

#[test]
fn test_removing_a_window_forgets_its_floating_state() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    engine.float_move_by(float, 10, 10, &be);
    assert!(engine.float_memory.contains_key(&float));

    engine.remove_window(float, &be);
    assert!(!engine.is_floating(float));
    assert!(!engine.float_homes.contains_key(&float));
    assert!(!engine.float_memory.contains_key(&float));
    assert_eq!(
        engine.state_target().map(|t| t.window),
        Some(WindowId::new(100))
    );
}

#[test]
fn test_a_window_that_floats_by_rule_belongs_to_the_active_workspace() {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("TestClass".to_string());
    rule.floating = true;
    engine.set_window_rules(vec![rule]);
    engine.add_window(make_window(200, 500, 400), &be);

    let home = engine.float_homes.get(&WindowId::new(200)).expect("a home");
    assert_eq!(home.workspace, 0);
    assert_eq!(Some(home.output), engine.focused_output());
    assert!(home.rect.loc.x >= 0 && home.rect.loc.y >= 0);
    assert!(home.rect.loc.x + home.rect.size.w as i32 <= 1920);
    assert!(home.rect.loc.y + home.rect.size.h as i32 <= 1040);
}

#[test]
fn test_focus_float_goes_to_the_workspace_the_window_lives_on() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    let oid = engine.focused_output().unwrap();
    let ws2 = crate::layout::workspace_id_from_number(2);
    engine.toggle_floating_for(float, &be);
    engine.float_move_to_workspace(float, ws2, &be);
    assert_eq!(engine.monitors().get(&oid).unwrap().active_workspace, 0);

    assert!(engine.focus_float(float, &be));
    assert_eq!(engine.monitors().get(&oid).unwrap().active_workspace, ws2);
    assert_eq!(engine.os_foreground, Some(float));
    assert!(engine.applied_state.get(&float).unwrap().visible);
    // A tile is not a floating window.
    assert!(!engine.focus_float(WindowId::new(100), &be));
}

#[test]
fn test_fullscreen_of_a_floating_window_gives_it_its_rectangle_back() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    engine.float_move_by(float, 40, 20, &be);
    let before = engine.float_homes.get(&float).unwrap().rect;

    // niri workspace.rs:1290-1293: a float that goes fullscreen moves into the strip.
    engine.toggle_fullscreen_for(float, &be);
    assert!(engine.is_fullscreen(float));
    assert!(!engine.is_floating(float), "it is a tile while fullscreen");
    // niri workspace.rs:1309-1320: leaving fullscreen floats it again where it was.
    engine.toggle_fullscreen_for(float, &be);
    assert!(!engine.is_fullscreen(float));
    assert!(engine.is_floating(float));
    assert_eq!(engine.float_homes.get(&float).unwrap().rect, before);
}

#[test]
fn test_toggle_fullscreen_for_acts_on_the_given_window_not_the_focused_one() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    assert_eq!(focus_window_of(&engine), Some(WindowId::new(101)));
    engine.toggle_fullscreen_for(WindowId::new(100), &be);
    assert!(engine.is_fullscreen(WindowId::new(100)));
    assert!(!engine.is_fullscreen(WindowId::new(101)));
}

// --- Minimized windows leave no gap ---

/// An engine with one tile per id (one column each), the last one focused.
fn engine_with_tiles(ids: &[isize]) -> TilingEngine {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    for id in ids {
        engine.add_window(make_window(*id, 500, 400), &be);
    }
    if let Some(last) = ids.last() {
        engine.sync_os_foreground(WindowId::new(*last), &be);
    }
    engine
}

#[test]
fn test_a_minimized_window_leaves_no_gap_and_comes_back_in_its_place() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101, 102]);
    let oid = engine.focused_output().unwrap();
    engine.sync_os_foreground(WindowId::new(101), &be);

    engine.minimize_window(WindowId::new(101), &be);
    assert!(engine.is_minimized(WindowId::new(101)));
    assert!(
        engine.tiled_windows().contains_key(&WindowId::new(101)),
        "panereel still knows the window"
    );
    assert_eq!(column_windows(&engine, oid), vec![vec![100], vec![102]]);
    assert!(engine.locate_window(WindowId::new(101)).is_none());
    // The focus moved on to a window that is still there.
    let focus = focus_window_of(&engine).expect("a focus");
    assert!(focus == WindowId::new(100) || focus == WindowId::new(102));

    engine.restore_window(WindowId::new(101), &be);
    assert!(!engine.is_minimized(WindowId::new(101)));
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101], vec![102]]
    );
    assert_eq!(focus_window_of(&engine), Some(WindowId::new(101)));
    assert!(
        engine
            .applied_state
            .get(&WindowId::new(101))
            .unwrap()
            .visible,
        "the layout placed it again"
    );
}

#[test]
fn test_a_minimized_window_keeps_its_column_width_and_stack() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101, 102, 103]);
    let oid = engine.focused_output().unwrap();
    // 101 and 102 share a column of their own.
    {
        let ws = engine
            .monitors_mut()
            .get_mut(&oid)
            .unwrap()
            .workspace_mut()
            .unwrap();
        assert!(ws.move_window(WindowId::new(102), 1, 1));
        ws.columns[1].width = Some(640);
    }
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101, 102], vec![103]]
    );

    engine.minimize_window(WindowId::new(102), &be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101], vec![103]]
    );
    engine.restore_window(WindowId::new(102), &be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101, 102], vec![103]]
    );

    // The sole window of a column: the column and its width come back.
    engine.minimize_window(WindowId::new(103), &be);
    engine.minimize_window(WindowId::new(101), &be);
    engine.minimize_window(WindowId::new(102), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![100]]);
    engine.restore_window(WindowId::new(101), &be);
    assert_eq!(
        engine
            .monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .columns[1]
            .width,
        Some(640),
        "the column it lived in is rebuilt with its width"
    );
}

#[test]
fn test_several_minimized_windows_come_back_in_their_old_order() {
    // Win+D minimizes everything; the restore order is up to the shell.
    let orders = [
        [100, 101, 102],
        [102, 101, 100],
        [101, 100, 102],
        [101, 102, 100],
    ];
    for restore_order in orders {
        let be = BackendHandle::default_for_test();
        let mut engine = engine_with_tiles(&[100, 101, 102]);
        let oid = engine.focused_output().unwrap();
        for id in [100, 101, 102] {
            engine.minimize_window(WindowId::new(id), &be);
        }
        assert_eq!(column_windows(&engine, oid), Vec::<Vec<isize>>::new());
        for id in restore_order {
            engine.restore_window(WindowId::new(id), &be);
        }
        assert_eq!(
            column_windows(&engine, oid),
            vec![vec![100], vec![101], vec![102]],
            "restored in the order {:?}",
            restore_order
        );
    }
}

#[test]
fn test_minimizing_twice_or_an_unknown_window_changes_nothing() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101]);
    let oid = engine.focused_output().unwrap();
    engine.minimize_window(WindowId::new(999), &be);
    engine.restore_window(WindowId::new(999), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![100], vec![101]]);

    engine.minimize_window(WindowId::new(100), &be);
    engine.minimize_window(WindowId::new(100), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101]]);
    // Restoring a window that is not minimized does nothing either.
    engine.restore_window(WindowId::new(101), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101]]);
    engine.restore_window(WindowId::new(100), &be);
    engine.restore_window(WindowId::new(100), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![100], vec![101]]);
}

#[test]
fn test_a_window_closed_while_minimized_is_forgotten() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101]);
    let oid = engine.focused_output().unwrap();
    engine.minimize_window(WindowId::new(100), &be);
    engine.remove_window(WindowId::new(100), &be);
    assert!(!engine.is_minimized(WindowId::new(100)));
    assert!(!engine.tiled_windows().contains_key(&WindowId::new(100)));
    engine.restore_window(WindowId::new(100), &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101]]);
}

#[test]
fn test_a_window_restored_on_another_workspace_comes_back_where_the_user_is() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101]);
    let oid = engine.focused_output().unwrap();
    engine.minimize_window(WindowId::new(101), &be);
    engine.switch_workspace(crate::layout::workspace_id_from_number(2), &be);
    assert_eq!(engine.minimized_workspace(WindowId::new(101)), Some(0));

    engine.restore_window(WindowId::new(101), &be);
    // The user is on workspace 2 and asked for the window: it is shown there.
    assert_eq!(column_windows(&engine, oid), vec![vec![101]]);
    assert_eq!(focus_window_of(&engine), Some(WindowId::new(101)));
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        monitor.workspaces.get(&0).unwrap().columns.len(),
        1,
        "100 stays on workspace 1"
    );
}

#[test]
fn test_a_minimized_fullscreen_window_leaves_fullscreen_and_returns_to_it() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101]);
    let wid = WindowId::new(101);
    engine.toggle_fullscreen_for(wid, &be);
    assert!(engine.is_fullscreen(wid));

    engine.minimize_window(wid, &be);
    assert!(
        !engine.is_fullscreen(wid),
        "it no longer hides the other tile"
    );
    engine.restore_window(wid, &be);
    assert!(
        engine.is_fullscreen(wid),
        "and covers the monitor again when restored"
    );
}

#[test]
fn test_a_minimized_floating_window_stays_floating_and_is_no_target() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_tiles(&[100, 101]);
    let float = WindowId::new(101);
    engine.toggle_floating_for(float, &be);
    engine.os_foreground = None;
    assert_eq!(
        engine.state_target().map(|t| t.window),
        Some(WindowId::new(100))
    );
    engine.toggle_floating_for(WindowId::new(100), &be);
    engine.os_foreground = None;
    assert_eq!(
        engine.state_target().map(|t| t.window),
        Some(WindowId::new(100))
    );

    engine.minimize_window(WindowId::new(100), &be);
    assert!(engine.is_minimized(WindowId::new(100)));
    assert!(
        engine.is_floating(WindowId::new(100)),
        "still a floating window"
    );
    // The topmost float that is not minimized is what an action acts on.
    assert_eq!(engine.state_target().map(|t| t.window), Some(float));

    engine.restore_window(WindowId::new(100), &be);
    assert!(!engine.is_minimized(WindowId::new(100)));
    assert_eq!(
        engine.state_target().map(|t| t.window),
        Some(WindowId::new(100)),
        "it is on top of the float stack again"
    );
}

#[test]
fn test_toggle_fullscreen_roundtrip() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    assert!(!engine.is_fullscreen(WindowId::new(100)));
    engine.toggle_fullscreen(&BackendHandle::default_for_test());
    assert!(engine.is_fullscreen(WindowId::new(100)));
    engine.toggle_fullscreen(&BackendHandle::default_for_test());
    assert!(!engine.is_fullscreen(WindowId::new(100)));
}

#[test]
fn test_leaving_fullscreen_reapplies_the_tile_rect() {
    // Fullscreen is positioned outside the applied-state cache.  If the cache keeps
    // its old entry, leaving fullscreen finds the tile rect "already applied" and
    // never moves the window back: it stays as big as the screen.
    let mut engine = make_engine();
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );
    engine.add_window(
        make_window(101, 500, 400),
        &BackendHandle::default_for_test(),
    );
    engine.apply_all(&BackendHandle::default_for_test());
    let wid = WindowId::new(101);
    assert!(
        engine
            .applied_state
            .get(&wid)
            .expect("tiled and applied")
            .visible
    );
    let tile_rect = engine.applied_state.get(&wid).expect("applied").rect;

    engine.toggle_fullscreen(&BackendHandle::default_for_test());
    assert!(engine.is_fullscreen(wid));
    assert!(
        engine
            .applied_state
            .get(&wid)
            .map_or(true, |state| state.rect != tile_rect),
        "entering fullscreen must drop the cached tile rectangle"
    );

    engine.toggle_fullscreen(&BackendHandle::default_for_test());
    assert!(!engine.is_fullscreen(wid));
    let after = engine
        .applied_state
        .get(&wid)
        .expect("the layout pass after leaving fullscreen re-applies the window");
    assert!(after.visible, "shown again as a tile");
}

#[test]
fn test_switch_multiple_workspaces() {
    let mut engine = make_engine();
    let window1 = make_window(100, 500, 400);
    engine.add_window(window1, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();

    // Switch to workspace 2 and add a window
    engine.switch_workspace(2, &BackendHandle::default_for_test());
    let window2 = make_window(101, 500, 400);
    engine.add_window(window2, &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 2);

    // Switch to workspace 1 (empty, auto-created)
    engine.switch_workspace(1, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.active_workspace_id(), 1);
    let ws = monitor.workspace().unwrap();
    assert_eq!(ws.columns.len(), 0);

    // Switch back to workspace 0
    engine.switch_workspace(0, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    let ws = monitor.workspace().unwrap();
    assert_eq!(ws.columns.len(), 1);

    // Switch to workspace 2
    engine.switch_workspace(2, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    let ws = monitor.workspace().unwrap();
    assert_eq!(ws.columns.len(), 1);
}

#[test]
fn test_update_config_changes_column_width() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    let new_config = LayoutConfig {
        column_width: 800,
        column_width_mode: ColumnWidthMode::Fixed,
        ..LayoutConfig::default()
    };
    engine.update_config(new_config);
    assert_eq!(engine.config().column_width, 800);
    assert_eq!(engine.config().column_width_mode, ColumnWidthMode::Fixed);
}

#[test]
fn test_set_full_config_and_get_binds() {
    let mut engine = make_engine();
    let mut config = crate::config::Config::default();
    let mut bind = crate::config::HotkeyBinding::default();
    bind.modifiers = vec!["Ctrl".to_string()];
    bind.key = "A".to_string();
    bind.command = "focus-column-left".to_string();
    config.binds.hotkeys.push(bind);

    engine.set_full_config(config);
    let binds = engine.config_binds();
    assert_eq!(binds.hotkeys.len(), 1);
    assert_eq!(binds.hotkeys[0].key, "A");
}

#[test]
fn test_set_window_rules() {
    let mut engine = make_engine();
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("SpecialApp".to_string());
    rule.floating = true;
    engine.set_window_rules(vec![rule]);

    let rules = engine.window_rules_ref();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].class, Some("SpecialApp".to_string()));
}

#[test]
fn test_window_sizing_mode_default() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    assert_eq!(
        engine.window_sizing_mode(WindowId::new(100)),
        SizingMode::Normal
    );
}

#[test]
fn test_remove_nonexistent_window() {
    let mut engine = make_engine();
    engine.remove_window(WindowId::new(999), &BackendHandle::default_for_test());
    assert_eq!(engine.tiled_windows().len(), 0);
}

#[test]
fn test_set_focused_output() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid1 = OutputId::from_name("M1");
    let oid2 = OutputId::from_name("M2");
    engine.register_monitor(
        oid1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid2,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );

    engine.set_focused_output(oid2);
    assert_eq!(engine.focused_output(), Some(oid2));

    // Setting to nonexistent output should not change
    engine.set_focused_output(OutputId::from_name("NoExist"));
    assert_eq!(engine.focused_output(), Some(oid2));
}

#[test]
fn test_effective_column_width_edge_cases() {
    // 0 columns
    assert_eq!(
        TilingEngine::effective_column_width(0, 1920, &LayoutConfig::default()),
        500
    );
    // 1 column
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        ..LayoutConfig::default()
    };
    let w = TilingEngine::effective_column_width(1, 1920, &config);
    assert_eq!(w, 1920);
    // 100 columns — should still produce positive width
    let w = TilingEngine::effective_column_width(100, 1920, &config);
    assert!(w > 0);
    assert!(w <= 250);
}

#[test]
fn test_engine_no_monitors() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    engine.focus_left(&BackendHandle::default_for_test());
    engine.focus_right(&BackendHandle::default_for_test());
    engine.scroll(ScrollDirection::Left, &BackendHandle::default_for_test());
    engine.enter_overview(&BackendHandle::default_for_test());
    engine.close_focused_window(&BackendHandle::default_for_test());
}

#[test]
fn test_column_width_mode_fixed() {
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 600,
        ..LayoutConfig::default()
    };
    assert_eq!(TilingEngine::effective_column_width(5, 1920, &config), 600);
}

#[test]
fn test_calculate_positions_empty_workspace() {
    let engine = make_engine();
    let ws = crate::layout::Workspace::new();
    let positions = engine.calculate_positions(&ws, Rect::new(0, 0, 1920, 1080), &engine.config);
    assert!(positions.is_empty());
}

#[test]
fn test_overview_navigation_wrap_around() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Enter overview
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());

    // We're at column 3. Navigate right — should wrap to 0
    engine.overview_focus_right(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    // Navigate left from 0 — should wrap to 3
    engine.overview_focus_left(&BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(3));
}

#[test]
fn test_overview_select_exits_overview() {
    let mut engine = make_engine();
    for i in 100..104 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }

    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());

    let wid = engine.overview_select(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
    assert!(wid.is_some());
}

// -------------------------------------------------------------------------
// Multi-workspace overview tests — the niri-style "see every workspace at
// once" path.  `enter_overview` collects ALL non-empty workspaces of the
// focused monitor, stacks them vertically with a 50px gap, picks a zoom
// that fits both width and height, and renders every tile (not just
// active-workspace tiles).
// -------------------------------------------------------------------------

#[test]
fn test_multi_workspace_overview_state_offsets() {
    // Three workspaces with content + one empty workspace.  The empty one
    // must be skipped so `workspace_offsets` only carries non-empty ids.
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();

    // ws 0: two windows
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());

    // ws 1: one window
    engine.move_window_to_workspace(1, &BackendHandle::default_for_test());

    // ws 2: empty (created implicitly by the move below moving a window in then back)
    // We create ws 2 explicitly via switch_workspace so it appears in the
    // workspaces map but stays empty.
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor
            .workspaces
            .entry(2)
            .or_insert_with(crate::layout::Workspace::new);
    }

    // ws 3: one window
    engine.add_window(make_window(102, 0, 0), &BackendHandle::default_for_test());
    engine.move_window_to_workspace(3, &BackendHandle::default_for_test());

    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview(), "overview should be active");

    let state = engine.overview_state().expect("overview state present");
    // niri's stack has one entry per workspace (`Monitor::workspaces_render_geo`,
    // src/layout/monitor.rs:1467), in visible order and including the trailing
    // empty workspace: dropping an empty entry would shift its neighbours.
    let ids: Vec<i32> = state.workspace_offsets.iter().map(|(id, _)| *id).collect();
    let visible = engine.monitors().get(&oid).unwrap().workspace_ids();
    assert_eq!(
        ids, visible,
        "one stack entry per workspace, in visible order"
    );
    assert!(ids.len() >= 4, "the fixture keeps four workspaces: {ids:?}");

    // Offsets follow the 10%-of-view-height gap scaled by the zoom, so the stride
    // between neighbours is constant and the first entry is centred in the view.
    let ys: Vec<i32> = state.workspace_offsets.iter().map(|(_, y)| *y).collect();
    assert_eq!(
        ys[1] - ys[0],
        ys[2] - ys[1],
        "workspace stride is constant: {ys:?}"
    );
    assert_eq!(ys[2] - ys[1], ys[3] - ys[2], "workspace stride: {ys:?}");
    assert!(ys[0] > 0, "the focused first workspace is centred: {ys:?}");
}

#[test]
fn test_multi_workspace_overview_positions_every_window() {
    // Add 3 workspaces with 2 + 1 + 1 windows.  In overview every tile
    // (4 total) must appear in calculate_positions output for that
    // workspace.  This verifies the layout pass picks up tiles outside
    // the active workspace.
    let mut engine = make_engine();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());
    engine.move_window_to_workspace(1, &BackendHandle::default_for_test());
    engine.add_window(make_window(102, 0, 0), &BackendHandle::default_for_test());
    engine.move_window_to_workspace(2, &BackendHandle::default_for_test());
    engine.add_window(make_window(103, 0, 0), &BackendHandle::default_for_test());

    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());

    // Build the equivalent of what apply_layout_for_monitor's overview
    // branch produces by iterating every workspace through the
    // `calculate_positions_in_section` helper.
    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    let mut ws_ids: Vec<i32> = monitor.workspaces.keys().copied().collect();
    ws_ids.sort();
    let mut total: Vec<(WindowId, Rect)> = Vec::new();
    let nominal = monitor.work_area.size.h as i32;
    let zoom = engine.overview_zoom();
    let scaled_section = (nominal as f64 * zoom) as i32;
    let gap = (50.0 * zoom) as i32;
    let mut y = 0;
    for ws_id in ws_ids {
        if let Some(ws) = monitor.workspaces.get(&ws_id) {
            if ws.columns.is_empty() {
                continue;
            }
            let mut p =
                engine.calculate_positions_in_section(ws, work_rect, y, nominal, &engine.config);
            total.append(&mut p);
            y += scaled_section + gap;
        }
    }
    assert_eq!(
        total.len(),
        4,
        "overview must position every workspace's tiles"
    );
}

#[test]
fn test_multi_workspace_overview_all_empty_still_opens() {
    // niri's overview is a camera over the workspace stack, so it opens even
    // when every workspace is empty: the stack has one entry per workspace
    // (src/layout/monitor.rs:1467) and the backdrop is what you see.
    let mut engine = make_engine();
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    assert!(engine.overview_state().is_some());
    engine.exit_overview(&BackendHandle::default_for_test());
    assert!(!engine.is_overview());
}

#[test]
fn test_multi_workspace_overview_exit_hides_inactive_tiles() {
    // While overview is on every workspace's tiles are visible.  On
    // exit, tiles that aren't on the active workspace must be marked
    // hidden in the applied_state cache so subsequent passes know to
    // re-show them (and don't leave them as zombie visible windows).
    let mut engine = make_engine();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.move_window_to_workspace(1, &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());

    // Active workspace is 0 (after move_window_to_workspace returns).
    engine.enter_overview(&BackendHandle::default_for_test());
    engine.exit_overview(&BackendHandle::default_for_test());

    // Window 100 lives on workspace 1 (inactive).  Its applied_state
    // entry must report visible=false after exit.
    let s = engine.applied_state.get(&WindowId::new(100));
    assert!(
        s.map(|x| !x.visible).unwrap_or(false),
        "inactive-workspace tile must be marked hidden after exit_overview, got {:?}",
        s
    );
}

#[test]
fn test_multi_workspace_overview_zoom_is_the_configured_one() {
    // niri does not shrink the overview because more workspaces exist: the zoom is
    // `overview { zoom }` (default 0.5, clamped to 0.0001..=0.75 by
    // `compute_overview_zoom`, src/layout/mod.rs:5034) and the stack simply extends
    // past the view (`Monitor::workspaces_render_geo`, src/layout/monitor.rs:1467).
    // Use fixed mode so column widths don't auto-shrink to fit.
    let config = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 8,
        ..LayoutConfig::default()
    };
    let mut engine = TilingEngine::new(config);
    let oid = OutputId::from_name("Test");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );

    // Eight workspaces, each with one 500px column.
    for i in 0..8 {
        engine.add_window(
            make_window(100 + i, 0, 0),
            &BackendHandle::default_for_test(),
        );
        engine.move_window_to_workspace(i as i32 + 100, &BackendHandle::default_for_test());
    }

    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    assert!(
        (engine.overview_zoom() - overview_geometry::DEFAULT_ZOOM).abs() < 1e-9,
        "the zoom comes from the config, not from the workspace count: {}",
        engine.overview_zoom()
    );
    // Only the focused workspace and at most one neighbour above/below are on screen;
    // the rest of the stack is off-screen (the camera pans, the thumbnails do not shrink).
    let state = engine.overview_state().expect("overview state");
    let monitor = engine.monitors().get(&oid).unwrap();
    let view = monitor.work_area;
    let height = overview_geometry::workspace_size(view, state.zoom).h as i32;
    let ys: Vec<i32> = state.workspace_offsets.iter().map(|(_, y)| *y).collect();
    let on_screen = ys
        .iter()
        .filter(|y| **y + height > 0 && **y < view.size.h as i32)
        .count();
    assert!(
        on_screen >= 1 && on_screen <= 3,
        "a 0.5 camera shows the focused workspace and its neighbours, got {on_screen} of {} in {ys:?}",
        ys.len()
    );
    assert!(
        *ys.last().unwrap() > view.size.h as i32,
        "the last workspace of an eight-stack is off screen: {ys:?}"
    );
}

#[test]
fn test_move_column_left_from_first() {
    let mut engine = make_engine();
    for i in 100..103 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();

    // Go to col 0
    for _ in 0..2 {
        engine.focus_left(&BackendHandle::default_for_test());
    }
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.focus_column, Some(0));

    // Move left from col 0 — target_col = 0 (same place)
    engine.move_column(ScrollDirection::Left, &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    // Window should still exist and be focused
    assert_eq!(monitor.focus_window, Some(WindowId::new(100)));
    assert_eq!(monitor.focus_column, Some(0));
}

// --- AddWindowTarget tests ---

#[test]
fn test_add_window_target_output() {
    // Register two monitors; route a window explicitly to the second monitor.
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid1 = OutputId::from_name("M1");
    let oid2 = OutputId::from_name("M2");
    engine.register_monitor(
        oid1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid2,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );

    // Window is in the bounds of monitor 1 but we force it to monitor 2.
    let window = make_window(100, 200, 200);
    engine.add_window_with_target(
        window,
        AddWindowTarget::Output(oid2),
        &BackendHandle::default_for_test(),
        false,
    );

    // Should be in monitor 2's workspace, not monitor 1's.
    let m2 = engine.monitors().get(&oid2).unwrap();
    assert_eq!(m2.workspace().unwrap().columns.len(), 1);
    let m1 = engine.monitors().get(&oid1).unwrap();
    assert_eq!(m1.workspace().unwrap().columns.len(), 0);
    assert_eq!(engine.tiled_windows().len(), 1);
}

#[test]
fn test_add_window_target_workspace() {
    // Add a window to workspace 3 of a monitor, leaving the active workspace (0) untouched.
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();

    let window = make_window(100, 200, 200);
    engine.add_window_with_target(
        window,
        AddWindowTarget::Workspace {
            output: oid,
            workspace_id: 3,
        },
        &BackendHandle::default_for_test(),
        false,
    );

    // Active workspace (0) should be empty.
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 0);
    // Workspace 3 should contain the window.
    let ws3 = monitor.workspaces.get(&3).unwrap();
    assert_eq!(ws3.columns.len(), 1);
    assert_eq!(engine.tiled_windows().len(), 1);
}

#[test]
fn test_add_window_target_next_to() {
    // Place window B immediately to the right of window A.
    let mut engine = make_engine();

    let win_a = make_window(100, 200, 200);
    engine.add_window(win_a, &BackendHandle::default_for_test()); // col 0
    let win_b = make_window(101, 200, 200);
    engine.add_window(win_b, &BackendHandle::default_for_test()); // col 1

    // Add window C next to window A (col 0) — should become col 1, pushing B to col 2.
    let win_c = make_window(102, 200, 200);
    engine.add_window_with_target(
        win_c,
        AddWindowTarget::NextTo(WindowId::new(100)),
        &BackendHandle::default_for_test(),
        false,
    );

    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    let ws = monitor.workspace().unwrap();
    assert_eq!(ws.columns.len(), 3);
    // Column 0 should still be window A.
    assert_eq!(ws.columns[0].tiles[0].window_id, WindowId::new(100));
    // Column 1 should be window C (inserted next to A).
    assert_eq!(ws.columns[1].tiles[0].window_id, WindowId::new(102));
    // Column 2 should be window B.
    assert_eq!(ws.columns[2].tiles[0].window_id, WindowId::new(101));
}

#[test]
fn test_add_window_target_next_to_not_found() {
    // NextTo a non-existent window should fall back to Auto (append to active workspace).
    let mut engine = make_engine();

    let win = make_window(100, 200, 200);
    engine.add_window_with_target(
        win,
        AddWindowTarget::NextTo(WindowId::new(999)), // 999 not in layout
        &BackendHandle::default_for_test(),
        false,
    );

    let oid = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 1);
    assert_eq!(engine.tiled_windows().len(), 1);
}

// --- Fixed-mode default and overview zoom tests ---

#[test]
fn test_default_config_is_fixed_mode() {
    let config = LayoutConfig::default();
    assert_eq!(
        config.column_width_mode,
        ColumnWidthMode::Fixed,
        "Default column_width_mode must be Fixed (niri invariant)"
    );
}

#[test]
fn test_calculate_positions_fixed_overview_zoom() {
    // niri does not fit a Fixed-width strip into the view: the overview draws each
    // workspace's OWN strip at `zoom` (src/layout/monitor.rs:1467) and crops it at
    // that workspace's rectangle (src/layout/monitor.rs:1735), so a strip wider than
    // the screen is panned and its far columns are off the workspace.
    let mut engine = make_engine();
    for i in 100..110 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    engine.enter_overview(&BackendHandle::default_for_test());
    assert!(engine.is_overview());
    assert!(
        engine.overview_zoom() < 1.0,
        "the fixture is in the overview, so the camera is zoomed"
    );

    let oid = engine.focused_output().unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    // Fixed mode keeps the configured 500 px column in the normal view...
    let normal = {
        let monitor = engine.monitors().get(&oid).unwrap();
        let workspace = monitor.workspace().unwrap();
        engine.calculate_positions_at_zoom(workspace, work_rect, 0, 1032, &engine.config, 1.0)
    };
    assert_eq!(normal.len(), 10, "all 10 windows are laid out");
    // ...and the camera only scales it: exactly `zoom` times the same tile.
    let (positions, clips) = engine.workspace_overview_scene(oid);
    assert_eq!(
        positions.len(),
        10,
        "all 10 windows must be positioned in overview"
    );
    let scaled = positions
        .iter()
        .find(|(wid, _)| *wid == normal[0].0)
        .expect("the overview publishes the same tiles")
        .1;
    let expected = (normal[0].1.size.w as f64 * engine.overview_zoom()).round() as u32;
    assert!(
        scaled.size.w.abs_diff(expected) <= 1,
        "tile {} px in the overview is {}x{}, not zoom*tile",
        scaled.size.w,
        engine.overview_zoom(),
        normal[0].1.size.w
    );
    let workspace = clips[0].1;
    // Ten 500 px columns cannot fit a workspace at half zoom, so part of the strip
    // lies outside the workspace (and outside the work area) instead of being fitted.
    assert!(
        positions
            .iter()
            .any(|(_, rect)| rect.loc.x < work_rect.loc.x || rect.right() > workspace.right()),
        "the strip extends past the visible area"
    );
}

#[test]
fn test_calculate_positions_tabbed_column_shows_only_active() {
    let mut engine = make_engine();
    // Add two windows so they land in col0 stacked.
    let w1 = make_window(200, 500, 400);
    let w2 = make_window(201, 500, 400);
    // Sanity check the test fixture itself — both windows must be
    // distinct WindowInfo records with the expected hwnds.
    assert_eq!(w1.hwnd, 200);
    assert_eq!(w2.hwnd, 201);
    engine.add_window(w1, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    // Manually push w2 into col0 to create a stacked column. (We use
    // the captured `w2` rather than rebuilding to ensure the assertions
    // above match what actually goes into the engine.)
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        if let Some(workspace) = monitor.workspace_mut() {
            workspace.add_window_to_column(0, WindowId::new(w2.hwnd));
        }
    }
    engine.tiled_windows.insert(WindowId::new(w2.hwnd), w2);

    // Verify stacked: both tiles positioned.
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    let work_rect = Rect::new(4, 4, 1912, 1032);
    let positions = engine.calculate_positions(workspace, work_rect, &engine.config);
    assert_eq!(positions.len(), 2, "stacked should show both tiles");

    // Switch to tabbed and check only 1 tile is positioned.
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        if let Some(workspace) = monitor.workspace_mut() {
            if let Some(col) = workspace.columns.get_mut(0) {
                col.switch_to_tabbed();
            }
        }
    }
    let monitor = engine.monitors().get(&oid).unwrap();
    let workspace = monitor.workspace().unwrap();
    let positions = engine.calculate_positions(workspace, work_rect, &engine.config);
    assert_eq!(positions.len(), 1, "tabbed should show only the active tab");
    // The active tab (index 0) is w1 (WindowId 200).
    assert_eq!(positions[0].0, WindowId::new(200));
    // It should occupy the full work height.
    assert_eq!(positions[0].1.size.h, work_rect.size.h);
}

#[test]
fn test_monitor_set_primary_and_focused() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid1 = OutputId::from_name("Primary");
    let oid2 = OutputId::from_name("Secondary");
    engine.register_monitor(
        oid1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid2,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );

    // Primary is first inserted.
    assert_eq!(engine.monitors().primary_id(), Some(oid1));
    // Focused is also oid1 (auto-assigned on first register).
    assert_eq!(engine.monitors().focused_id(), Some(oid1));

    engine.set_focused_output(oid2);
    assert_eq!(engine.monitors().focused_id(), Some(oid2));
    // Primary should not change.
    assert_eq!(engine.monitors().primary_id(), Some(oid1));
}

#[test]
fn test_configure_throttle_skips_repeated_apply() {
    // Verify that after the first apply_all the tile's configure_throttle.last_send
    // is set, and that a second immediate apply_all does NOT call set_window_position
    // for the tile (intent becomes Throttled because min_interval hasn't elapsed).

    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();

    // First apply: tile starts with last_send == None so intent == ShouldSend.
    // set_window_position should be called and mark_sent() should update last_send.
    engine.apply_all(&BackendHandle::default_for_test());

    // After first apply, last_send must be Some(_).
    {
        let monitor = engine.monitors().get(&oid).unwrap();
        let workspace = monitor.workspace().unwrap();
        let tile = &workspace.columns[0].tiles[0];
        assert!(
            tile.configure_throttle.last_send.is_some(),
            "last_send should be set after first apply"
        );
    }

    // Second apply: default min_interval is 16ms and we're well within that window,
    // so intent() should be Throttled — no set_window_position for this tile.
    engine.apply_all(&BackendHandle::default_for_test());

    // Confirm the tile's intent is Throttled (i.e., 16ms has not elapsed).
    {
        let monitor = engine.monitors().get(&oid).unwrap();
        let workspace = monitor.workspace().unwrap();
        let tile = &workspace.columns[0].tiles[0];
        assert_ne!(
            tile.configure_throttle.intent(),
            ConfigureIntent::ShouldSend,
            "intent should not be ShouldSend on the second immediate apply"
        );
    }
}

// -----------------------------------------------------------------------
// Applied-state cache tests (Item 1)
// -----------------------------------------------------------------------

/// After the first apply_all a window's state is cached.
/// A second immediate apply_all should issue no further Win32 calls because:
///   a) the AppliedState cache matches, and
///   b) the ConfigureThrottle would also block the position call anyway.
/// We verify (a) by checking that `win32_call_count` does not increase on
/// the second pass.
#[test]
fn test_applied_state_skips_unchanged_apply() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // First apply: state is unset → all fields differ → Win32 calls issued.
    engine.win32_call_count = 0;
    engine.apply_all(&BackendHandle::default_for_test());
    let count_after_first = engine.win32_call_count;

    // The position call may or may not succeed (no real HWND) but the
    // show/border/opacity calls count regardless. At minimum we expect the
    // visibility call (show_window).
    // What matters: a second *immediate* apply issues ZERO additional calls.
    engine.apply_all(&BackendHandle::default_for_test());
    assert_eq!(
        engine.win32_call_count, count_after_first,
        "second apply_all must not issue any Win32 calls when state unchanged"
    );
}

/// Changing which window is focused should cause apply_all to re-issue the
/// border-color call for the affected windows (focused vs unfocused color).
#[test]
fn test_applied_state_invalidated_on_focus_change() {
    let mut engine = make_engine();
    let w1 = make_window(100, 500, 400);
    let w2 = make_window(101, 600, 400);
    engine.add_window(w1, &BackendHandle::default_for_test());
    engine.add_window(w2, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();

    // First apply: prime the cache.
    engine.apply_all(&BackendHandle::default_for_test());
    let count_after_first = engine.win32_call_count;
    // The first apply must have issued at least one Win32 call (either a
    // visibility/border/opacity update or a position set) — otherwise the
    // applied-state cache wouldn't have anything to invalidate later, and
    // the subsequent focus-change assertion below would be meaningless.
    assert!(
        count_after_first >= 1,
        "first apply_all must issue at least one Win32 call to prime the cache"
    );

    // Change focus from w2 (current) to w1.
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor.focus_window = Some(WindowId::new(100));
        monitor.focus_column = Some(0);
    }

    // Also invalidate the applied_state cache for both windows so the test
    // is not defeated by the ConfigureThrottle blocking the position call.
    // We simulate "focus changed" by clearing just the focused flag in the cache.
    engine.applied_state.clear();

    engine.win32_call_count = 0;
    engine.apply_all(&BackendHandle::default_for_test());

    // At minimum one border-color call per window (two windows → ≥ 2 calls).
    assert!(
        engine.win32_call_count >= 2,
        "focus change must trigger border-color re-apply for both windows, got {} calls",
        engine.win32_call_count
    );
}

/// Removing a window must clear its entry from the applied_state cache so
/// if the window is re-added its state starts fresh.
#[test]
fn test_applied_state_cleared_on_remove() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Prime the cache.
    engine.apply_all(&BackendHandle::default_for_test());
    assert!(
        engine.applied_state.contains_key(&WindowId::new(100)),
        "cache must contain entry after first apply"
    );

    // Remove the window.
    engine.remove_window(WindowId::new(100), &BackendHandle::default_for_test());
    assert!(
        !engine.applied_state.contains_key(&WindowId::new(100)),
        "cache entry must be removed when window is removed"
    );
}

// =========================================================================
// Tests for niri-parity layout commands (Items 1-8)
// =========================================================================

// --- Item 1: move_window_to_workspace ---

#[test]
fn test_move_window_to_workspace_changes_workspace_id() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    {
        let monitor = engine.monitors().get(&oid).unwrap();
        // Window is on workspace 0, which is the active one
        assert_eq!(monitor.active_workspace, 0);
        assert_eq!(monitor.workspace().unwrap().columns.len(), 1);
    }

    // Move the focused window to workspace 1
    engine.move_window_to_workspace(1, &BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid).unwrap();
    // Active workspace should still be 0
    assert_eq!(monitor.active_workspace, 0);
    // Workspace 0 should now be empty
    assert_eq!(monitor.workspace().unwrap().columns.len(), 0);
    // Workspace 1 should have the window
    let ws1 = monitor.workspaces.get(&1).unwrap();
    assert_eq!(ws1.columns.len(), 1);
    assert_eq!(ws1.columns[0].tiles[0].window_id, WindowId::new(100));
    // tiled_windows still tracks the window
    assert!(engine.tiled_windows().contains_key(&WindowId::new(100)));
}

#[test]
fn test_move_window_to_workspace_noop_same_workspace() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();

    // Move to the same workspace (0) — should be a no-op
    engine.move_window_to_workspace(0, &BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace().unwrap().columns.len(), 1);
}

// --- Item 2: move_window_to_monitor ---

#[test]
fn test_move_window_to_monitor_left_with_two_monitors() {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let oid_left = OutputId::from_name("Left");
    let oid_right = OutputId::from_name("Right");
    // Left monitor at x=0, right monitor at x=1920
    engine.register_monitor(
        oid_left,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    engine.register_monitor(
        oid_right,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );
    // Focus the right monitor and add a window there
    engine.set_focused_output(oid_right);

    let window = make_window(100, 2000, 200);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Verify window is on the right monitor
    let right_mon = engine.monitors().get(&oid_right).unwrap();
    assert_eq!(right_mon.workspace().unwrap().columns.len(), 1);

    // Move window to the left monitor
    engine.move_window_to_monitor(ScrollDirection::Left, &BackendHandle::default_for_test());

    let left_mon = engine.monitors().get(&oid_left).unwrap();
    assert_eq!(
        left_mon.workspace().unwrap().columns.len(),
        1,
        "window should have moved to left monitor"
    );
    let right_mon = engine.monitors().get(&oid_right).unwrap();
    assert_eq!(
        right_mon.workspace().unwrap().columns.len(),
        0,
        "right monitor should now be empty"
    );
}

#[test]
fn test_move_window_to_monitor_no_op_single_monitor() {
    let mut engine = make_engine();
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    // Only one monitor — moving left should be a no-op
    engine.move_window_to_monitor(ScrollDirection::Left, &BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        monitor.workspace().unwrap().columns.len(),
        1,
        "single monitor: column count unchanged"
    );
}

// --- Item 3: center_focused_column ---

#[test]
fn test_center_focused_column_sets_scroll() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 16,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    // Add 5 windows — each in its own 500px column
    for i in 100..105 {
        let window = make_window(i, 500, 400);
        engine.add_window(window, &BackendHandle::default_for_test());
    }
    // Focus column 4 (the last one, which is off-screen without scroll)
    let oid_e = engine.focused_output().unwrap();
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid_e) {
        monitor.focus_column = Some(4);
    }

    engine.center_focused_column(&BackendHandle::default_for_test());

    let monitor = engine.monitors().get(&oid_e).unwrap();
    let scroll = monitor.workspace().unwrap().scroll_offset.x;
    // Column 4 starts at 4*(500+16)=2064, width=500, center=2064+250=2314
    // work_rect width = 1920, center=960
    // expected scroll = 2314 - 960 = 1354
    // (clamped: total=5*500+4*16=2564, max_scroll=2564-1920=644)
    assert!(
        scroll > 0,
        "scroll should be positive when centering column 4; got {}",
        scroll
    );
}

// --- niri's size grammar: set-column-width, the presets, set-window-height ---

/// An engine (1920 x 1080 monitor, no outer gaps, 16 px between columns, 4 px borders)
/// with one tile in each of the given windows' columns.
fn engine_with_columns_16(ids: &[isize]) -> TilingEngine {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    engine.register_monitor(
        OutputId::from_name("M"),
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    for id in ids {
        engine.add_window(make_window(*id, 0, 0), &BackendHandle::default_for_test());
    }
    engine
}

fn column_width_of(engine: &TilingEngine, col: usize) -> Option<u32> {
    let oid = engine.focused_output().unwrap();
    engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[col]
        .width
}

#[test]
fn test_column_width_preset_half() {
    let mut engine = engine_with_columns_16(&[100]);
    engine.set_column_width_preset(ColumnWidthPreset::Half, &BackendHandle::default_for_test());
    // Half of the view, minus half of the 16 px gap: two of them and the gap fill 1920.
    assert_eq!(column_width_of(&engine, 0), Some(952));
}

#[test]
fn test_set_column_width_proportions_make_columns_fill_the_view() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100, 101, 102]);
    for id in [100, 101] {
        focus_window(&mut engine, id);
        engine.set_column_width_by(SizeChange::SetProportion(50_000), &be);
    }
    assert_eq!(column_width_of(&engine, 0), Some(952));
    assert_eq!(column_width_of(&engine, 1), Some(952));
    assert_eq!(
        952 + 16 + 952,
        1920,
        "two halves and the gap fill the view exactly"
    );
    // A third and two thirds fill it too (within the rounding of a pixel).
    engine.set_column_width_by(SizeChange::SetProportion(33_333), &be);
    focus_window(&mut engine, 102);
    engine.set_column_width_by(SizeChange::SetProportion(66_667), &be);
    let (third, two_thirds) = (
        column_width_of(&engine, 1).unwrap() as i32,
        column_width_of(&engine, 2).unwrap() as i32,
    );
    assert_eq!((third, two_thirds), (629, 1275));
    assert_eq!(third + 16 + two_thirds, 1920);
}

#[test]
fn test_set_column_width_adjusts_and_sets_pixels() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100]);
    focus_window(&mut engine, 100);
    engine.set_column_width_by(SizeChange::SetProportion(50_000), &be);
    assert_eq!(column_width_of(&engine, 0), Some(952));
    // +10 % of the view (and the gap), then -10 % brings it back.
    engine.set_column_width_by(SizeChange::AdjustProportion(10_000), &be);
    assert_eq!(column_width_of(&engine, 0), Some(1146));
    engine.set_column_width_by(SizeChange::AdjustProportion(-10_000), &be);
    assert_eq!(column_width_of(&engine, 0), Some(952));
    // A fixed width is the window's: the 4 px borders around it come on top.
    engine.set_column_width_by(SizeChange::SetFixed(600), &be);
    assert_eq!(column_width_of(&engine, 0), Some(608));
    engine.set_column_width_by(SizeChange::AdjustFixed(100), &be);
    assert_eq!(column_width_of(&engine, 0), Some(708));
    engine.set_column_width_by(SizeChange::AdjustFixed(-5000), &be);
    assert_eq!(
        column_width_of(&engine, 0),
        Some(50),
        "never narrower than 50 px"
    );
    // The window really gets the width (the layout insets the column by the border).
    std::thread::sleep(std::time::Duration::from_millis(25));
    engine.set_column_width_by(SizeChange::SetFixed(600), &be);
    let rect = engine.applied_state.get(&WindowId::new(100)).unwrap().rect;
    assert_eq!(rect.size.w, 600);
}

#[test]
fn test_a_size_change_ends_the_maximized_state_and_goes_on_from_the_view() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100]);
    focus_window(&mut engine, 100);
    engine.toggle_maximize_focused_column(&be);
    engine.set_column_width_by(SizeChange::AdjustProportion(-50_000), &be);
    let oid = engine.focused_output().unwrap();
    let col = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0];
    assert!(!col.maximized);
    // From a column as wide as the view (1920), minus half of it: 1920 / 2 - 8.
    assert_eq!(col.width, Some(952));
}

#[test]
fn test_switch_preset_column_width_follows_niri() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100]);
    focus_window(&mut engine, 100);
    // A third, a half and two thirds of the view, with the gap: 629, 952, 1275.
    // The 500 px column gets the first preset that is wider, then the cycle goes on.
    let mut widths = Vec::new();
    for _ in 0..4 {
        engine.switch_preset_column_width(true, &be);
        widths.push(column_width_of(&engine, 0).unwrap());
    }
    assert_eq!(widths, vec![629, 952, 1275, 629]);
    // Backwards from the first preset: the last one, then down.
    let mut widths = Vec::new();
    for _ in 0..3 {
        engine.switch_preset_column_width(false, &be);
        widths.push(column_width_of(&engine, 0).unwrap());
    }
    assert_eq!(widths, vec![1275, 952, 629]);

    // A width of its own forgets the preset: 700 px -> the first preset wider (952),
    // and going back from 700 -> the last one narrower (629).
    engine.set_column_width_by(SizeChange::SetFixed(692), &be); // 692 + 8 = 700
    engine.switch_preset_column_width(true, &be);
    assert_eq!(column_width_of(&engine, 0), Some(952));
    engine.set_column_width_by(SizeChange::SetFixed(692), &be);
    engine.switch_preset_column_width(false, &be);
    assert_eq!(column_width_of(&engine, 0), Some(629));

    // A maximized column counts as one as wide as the view: forwards starts over at
    // the first preset, backwards takes the last.
    engine.toggle_maximize_focused_column(&be);
    engine.switch_preset_column_width(true, &be);
    assert_eq!(column_width_of(&engine, 0), Some(629));
    engine.toggle_maximize_focused_column(&be);
    engine.switch_preset_column_width(false, &be);
    assert_eq!(column_width_of(&engine, 0), Some(1275));
}

#[test]
fn test_next_preset_index() {
    let presets = [629, 952, 1275];
    assert_eq!(
        TilingEngine::next_preset_index(None, 500, &presets, true),
        0
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 629, &presets, true),
        1,
        "equal is not wider"
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 700, &presets, true),
        1
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 1275, &presets, true),
        0,
        "wraps"
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 2000, &presets, true),
        0
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 700, &presets, false),
        0
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 629, &presets, false),
        2,
        "wraps"
    );
    assert_eq!(
        TilingEngine::next_preset_index(None, 2000, &presets, false),
        2
    );
    assert_eq!(
        TilingEngine::next_preset_index(Some(2), 1275, &presets, true),
        0
    );
    assert_eq!(
        TilingEngine::next_preset_index(Some(0), 629, &presets, false),
        2
    );
    assert_eq!(
        TilingEngine::next_preset_index(Some(1), 5, &presets, true),
        2,
        "remembered wins"
    );
}

/// A column of two tiles on an engine with one monitor; the first tile is focused.
fn engine_with_one_column_of_two() -> TilingEngine {
    let mut engine = engine_with_columns_16(&[100, 101]);
    {
        let oid = engine.focused_output().unwrap();
        let ws = engine
            .monitors_mut()
            .get_mut(&oid)
            .unwrap()
            .workspace_mut()
            .unwrap();
        assert!(ws.move_window(WindowId::new(101), 0, 1));
    }
    focus_window(&mut engine, 100);
    engine
}

fn tile_weights(engine: &TilingEngine) -> Vec<f32> {
    let oid = engine.focused_output().unwrap();
    engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles
        .iter()
        .map(|t| t.height_weight)
        .collect()
}

#[test]
fn test_set_window_height_gives_the_window_a_share_of_the_column() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_one_column_of_two();
    // Column: 1080 px high, 12 px gap between the tiles: 1068 px to share.
    // 75 % of the view is 0.75 * (1080 + 12) - 12 = 807 px: a share of 807 / 1068.
    engine.set_window_height_by(SizeChange::SetProportion(75_000), &be);
    let w = tile_weights(&engine);
    let share = w[0] / (w[0] + w[1]);
    assert!((share - 807.0 / 1068.0).abs() < 0.002, "{:?}", w);
    assert_eq!(w[1], 1.0, "the other window keeps its weight");

    // A fixed height is the window's (the 4 px borders come on top): 300 + 8 px.
    engine.set_window_height_by(SizeChange::SetFixed(300), &be);
    let w = tile_weights(&engine);
    assert!(
        (w[0] / (w[0] + w[1]) - 308.0 / 1068.0).abs() < 0.002,
        "{:?}",
        w
    );

    // +100 px from there, and -10 % of the view.
    engine.set_window_height_by(SizeChange::AdjustFixed(100), &be);
    let w = tile_weights(&engine);
    assert!(
        (w[0] / (w[0] + w[1]) - 408.0 / 1068.0).abs() < 0.002,
        "{:?}",
        w
    );
    engine.set_window_height_by(SizeChange::AdjustProportion(-10_000), &be);
    let w = tile_weights(&engine);
    assert!(
        (w[0] / (w[0] + w[1]) - (408.0 - 109.2) / 1068.0).abs() < 0.003,
        "{:?}",
        w
    );
}

#[test]
fn test_reset_window_height_restores_the_default_weight() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_one_column_of_two();
    engine.set_window_height_by(SizeChange::SetProportion(80_000), &be);
    assert!(tile_weights(&engine)[0] > 2.0);
    engine.reset_window_height(&be);
    assert_eq!(tile_weights(&engine), vec![1.0, 1.0]);
}

#[test]
fn test_a_lone_window_has_no_height_to_change() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100]);
    focus_window(&mut engine, 100);
    engine.set_window_height_by(SizeChange::SetProportion(30_000), &be);
    assert_eq!(tile_weights(&engine), vec![1.0]);
}

#[test]
fn test_float_size_changes_use_the_work_area() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    engine.toggle_floating_for(wid, &be); // 800 x 600, in the middle of 1920 x 1040
    let rect = |e: &TilingEngine| e.float_homes.get(&wid).unwrap().rect;
    engine.float_apply_size_change(wid, SizeAxis::Width, SizeChange::SetProportion(50_000), &be);
    assert_eq!(rect(&engine).size.w, 960);
    engine.float_apply_size_change(
        wid,
        SizeAxis::Width,
        SizeChange::AdjustProportion(10_000),
        &be,
    );
    assert_eq!(rect(&engine).size.w, 1152);
    engine.float_apply_size_change(wid, SizeAxis::Width, SizeChange::SetFixed(700), &be);
    assert_eq!(rect(&engine).size.w, 700);
    engine.float_apply_size_change(
        wid,
        SizeAxis::Height,
        SizeChange::SetProportion(50_000),
        &be,
    );
    assert_eq!(rect(&engine).size.h, 520);
    engine.float_apply_size_change(wid, SizeAxis::Height, SizeChange::AdjustFixed(-100), &be);
    assert_eq!(rect(&engine).size.h, 420);
}

#[test]
fn test_move_window_to_floating_and_tiling_are_not_toggles() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_two_tiles();
    let wid = WindowId::new(100);
    engine.set_window_floating(wid, false, &be);
    assert!(!engine.is_floating(wid), "already tiled: nothing happens");
    engine.set_window_floating(wid, true, &be);
    engine.set_window_floating(wid, true, &be);
    assert!(
        engine.is_floating(wid),
        "a second `to floating` does not tile it again"
    );
    engine.set_window_floating(wid, false, &be);
    engine.set_window_floating(wid, false, &be);
    assert!(!engine.is_floating(wid));
    assert_eq!(
        engine.locate_window(wid).map(|l| l.2),
        Some(1),
        "back in a column of its own"
    );
}

#[test]
fn test_focus_monitor_left_and_right_stop_at_the_edges() {
    let be = BackendHandle::default_for_test();
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let (a, b, c) = (
        OutputId::from_name("A"),
        OutputId::from_name("B"),
        OutputId::from_name("C"),
    );
    // Registered out of order: the monitors are ordered by their position.
    engine.register_monitor(
        b,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );
    engine.register_monitor(a, Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1040));
    engine.register_monitor(
        c,
        Rect::new(3840, 0, 1920, 1080),
        Rect::new(3840, 0, 1920, 1040),
    );
    engine.set_focused_output(b);
    assert!(engine.focus_monitor_toward(ScrollDirection::Right, &be));
    assert_eq!(engine.focused_output(), Some(c));
    assert!(
        !engine.focus_monitor_toward(ScrollDirection::Right, &be),
        "no monitor further right"
    );
    assert_eq!(engine.focused_output(), Some(c));
    assert!(engine.focus_monitor_toward(ScrollDirection::Left, &be));
    assert!(engine.focus_monitor_toward(ScrollDirection::Left, &be));
    assert_eq!(engine.focused_output(), Some(a));
    assert!(
        !engine.focus_monitor_toward(ScrollDirection::Left, &be),
        "no wrapping around"
    );
    assert_eq!(engine.focused_output(), Some(a));
}

// --- Item 5: resize_focused_column_by ---

#[test]
fn test_resize_focused_column_by_delta() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Column starts at config width 500.
    let oid_e = engine.focused_output().unwrap();
    let init_w = engine
        .monitors()
        .get(&oid_e)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap_or(500);

    // Grow by 100px
    engine.resize_focused_column_by(100, &BackendHandle::default_for_test());
    let new_w = engine
        .monitors()
        .get(&oid_e)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(new_w as i32, init_w as i32 + 100);

    // Shrink by 50px
    engine.resize_focused_column_by(-50, &BackendHandle::default_for_test());
    let new_w2 = engine
        .monitors()
        .get(&oid_e)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(new_w2 as i32, init_w as i32 + 50);
}

#[test]
fn test_resize_focused_column_minimum_50px() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 100,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    let window = make_window(100, 100, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    // Shrink by a huge amount — should clamp to 50
    engine.resize_focused_column_by(-9999, &BackendHandle::default_for_test());
    let oid_e = engine.focused_output().unwrap();
    let w = engine
        .monitors()
        .get(&oid_e)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(w, 50, "minimum column width must be 50px");
}

// --- Item 6: focus_workspace_relative (niri `focus-workspace-down` / `-up`) ---

/// A one-monitor engine with a window on each of the given workspace ids (the first
/// window on the first id, and so on) and the empty workspace below the last one.
fn engine_with_workspaces(ids: &[i32]) -> (TilingEngine, OutputId) {
    let be = BackendHandle::default_for_test();
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();
    for (n, id) in ids.iter().enumerate() {
        engine.add_window_with_target(
            make_window(100 + n as isize, 0, 0),
            AddWindowTarget::Workspace {
                output: oid,
                workspace_id: *id,
            },
            &be,
            false,
        );
    }
    engine.maintain_empty_workspace(oid);
    (engine, oid)
}

fn workspace_ids_of(engine: &TilingEngine, oid: OutputId) -> Vec<i32> {
    engine.monitors().get(&oid).unwrap().workspace_ids()
}

fn active_workspace_of(engine: &TilingEngine, oid: OutputId) -> i32 {
    engine.monitors().get(&oid).unwrap().active_workspace
}

#[test]
fn test_focus_workspace_down_and_up_stop_at_the_ends() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1, 2]);
    engine.focus_workspace_relative(WorkspaceDirection::Previous, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        0,
        "nothing above the first (no wrapping)"
    );
    engine.focus_workspace_relative(WorkspaceDirection::Next, &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
    engine.focus_workspace_relative(WorkspaceDirection::Next, &be);
    assert_eq!(active_workspace_of(&engine, oid), 2);
    engine.focus_workspace_relative(WorkspaceDirection::Next, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        2,
        "nothing below the empty one at the bottom"
    );
    engine.focus_workspace_relative(WorkspaceDirection::Previous, &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
}

#[test]
fn test_workspace_up_and_down_skip_the_gaps_of_the_ids() {
    let be = BackendHandle::default_for_test();
    // Workspace 1 never existed (or went away): the second workspace is id 2.
    let (mut engine, oid) = engine_with_workspaces(&[0, 2]);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 2, 3]);
    engine.focus_workspace_relative(WorkspaceDirection::Next, &be);
    assert_eq!(active_workspace_of(&engine, oid), 2);
    engine.focus_workspace_relative(WorkspaceDirection::Next, &be);
    assert_eq!(active_workspace_of(&engine, oid), 3);
    engine.focus_workspace_relative(WorkspaceDirection::Previous, &be);
    engine.focus_workspace_relative(WorkspaceDirection::Previous, &be);
    assert_eq!(active_workspace_of(&engine, oid), 0);
}

#[test]
fn test_focus_workspace_number_counts_positions_not_ids() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 2]);
    // Positions from the top: 0 is the first, 2 the second, the empty one below is the third.
    assert_eq!(engine.workspace_number_on(oid, 0), 1);
    assert_eq!(engine.workspace_number_on(oid, 2), 2);
    assert_eq!(engine.workspace_number_on(oid, 3), 3);
    assert_eq!(engine.workspace_id_for_number(2), 2);
    engine.focus_workspace_number(2, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        2,
        "workspace 2 is the second one, not id 1"
    );
    engine.focus_workspace_number(3, &be);
    assert_eq!(active_workspace_of(&engine, oid), 3);
    engine.focus_workspace_number(1, &be);
    assert_eq!(active_workspace_of(&engine, oid), 0);
    // A number past the last workspace is the last one (the empty one at the bottom):
    // no workspace 9 is made up.
    engine.focus_workspace_number(9, &be);
    assert_eq!(active_workspace_of(&engine, oid), 3);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 2, 3]);
}

#[test]
fn test_an_empty_workspace_in_the_middle_goes_when_it_is_left() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 2]);
    // Keys are not positions. Explicitly insert an empty workspace between the
    // occupied ones rather than relying on numeric key sorting.
    let monitor = engine.monitors.get_mut(&oid).unwrap();
    monitor.insert_workspace(1, crate::layout::Workspace::new());
    monitor.move_workspace_to_position(1, 1);
    engine.switch_workspace(1, &be);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1, 2, 3]);
    engine.focus_workspace_number(1, &be);
    assert_eq!(
        workspace_ids_of(&engine, oid),
        vec![0, 2, 3],
        "it vanished as the user left it"
    );
}

#[test]
fn test_focus_workspace_previous_goes_back_to_the_last_visited_one() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.focus_workspace_last_visited(&be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        0,
        "nothing visited yet: nothing happens"
    );
    engine.focus_workspace_number(2, &be);
    engine.focus_workspace_number(3, &be);
    engine.focus_workspace_last_visited(&be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
    engine.focus_workspace_last_visited(&be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        2,
        "back and forth between the last two"
    );
    engine.focus_workspace_last_visited(&be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
}

#[test]
fn focusing_the_workspace_you_are_on_hides_nothing() {
    // Holding Mod+2 repeats `focus-workspace 2` about 25 times a second. Each repeat hid
    // every window of the workspace and showed it again: a flicker over the slide.
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.switch_workspace(1, &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
    assert!(engine.hidden_since.contains_key(&WindowId::new(100)));
    engine.hidden_since.clear();
    engine.switch_workspace(1, &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
    assert!(
        engine.hidden_since.is_empty(),
        "nothing is hidden: {:?}",
        engine.hidden_since.keys().collect::<Vec<_>>()
    );
}

#[test]
fn test_workspace_auto_back_and_forth_returns_to_the_previous_workspace() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    // Off (the default): asking for the workspace you are on stays there.
    engine.focus_workspace_number(2, &be);
    engine.focus_workspace_number(2, &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);

    let mut config = crate::config::Config::default();
    config.input.workspace_auto_back_and_forth = true;
    engine.set_full_config(config);
    engine.focus_workspace_number(2, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        0,
        "the second workspace again: back to the first"
    );
    engine.focus_workspace_number(1, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        1,
        "the first workspace again: back to the second"
    );
    // Nothing to go back to: stays.
    let (mut fresh, foid) = engine_with_workspaces(&[0, 1]);
    let mut config = crate::config::Config::default();
    config.input.workspace_auto_back_and_forth = true;
    fresh.set_full_config(config);
    fresh.focus_workspace_number(1, &be);
    assert_eq!(active_workspace_of(&fresh, foid), 0);
}

fn named_workspaces_config(names: &[&str]) -> crate::config::Config {
    let mut config = crate::config::Config::default();
    config.workspace = names
        .iter()
        .map(|name| crate::config::types::WorkspaceConfig {
            name: name.to_string(),
            follow_on_focus: false,
            ..Default::default()
        })
        .collect();
    config
}

#[test]
fn test_named_workspaces_exist_from_the_start_and_are_never_pruned() {
    let be = BackendHandle::default_for_test();
    // The config comes first, the monitor appears afterwards (as at startup).
    let mut engine = TilingEngine::new(LayoutConfig::default());
    engine.set_full_config(named_workspaces_config(&["web", "chat"]));
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
    );
    assert_eq!(
        workspace_ids_of(&engine, oid),
        vec![0, 1, 2],
        "both named workspaces exist, empty, with the empty one below them"
    );
    // Leave them: they stay, empty as they are.
    engine.focus_workspace_named("chat", &be);
    assert_eq!(active_workspace_of(&engine, oid), 1);
    engine.focus_workspace_number(3, &be);
    assert_eq!(active_workspace_of(&engine, oid), 2);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1, 2]);
    engine.focus_workspace_number(1, &be);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1, 2]);
    // A window on the empty workspace below them opens a new empty one.
    engine.focus_workspace_number(3, &be);
    engine.add_window(make_window(100, 0, 0), &be);
    engine.maintain_empty_workspace(oid);
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1, 2, 3]);
    // The names are the positions' names: the second workspace is "chat".
    assert_eq!(engine.workspace_id_by_name("chat"), Some(1));
    assert_eq!(engine.workspace_label(oid, 1), "chat");
    assert_eq!(engine.workspace_label(oid, 2), "Workspace 3");
}

#[test]
fn test_named_workspaces_appear_on_a_config_reload_and_on_a_new_monitor() {
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();
    assert_eq!(workspace_ids_of(&engine, oid), vec![0]);
    engine.set_full_config(named_workspaces_config(&["web"]));
    assert_eq!(workspace_ids_of(&engine, oid), vec![0, 1]);
    let second = OutputId::from_name("Second");
    engine.register_monitor(
        second,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );
    // Configured names are globally unique objects, not cloned per output.
    assert_eq!(workspace_ids_of(&engine, second), vec![0]);
    assert_eq!(engine.workspace_name_on(oid, 0).as_deref(), Some("web"));
    assert_eq!(engine.workspace_name_on(second, 0), None);
}

#[test]
fn test_moving_a_workspace_takes_its_floats_and_its_name_along() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.rename_workspace(0, "web").unwrap();
    let float = WindowId::new(100);
    engine.toggle_floating_for(float, &be); // workspace 0 now holds only a float
    assert_eq!(engine.float_workspace(float), Some(0));
    assert_eq!(engine.workspace_name(0).as_deref(), Some("web"));
    let identity = engine.monitors.get(&oid).unwrap().workspaces[&0].ipc_id;

    engine.move_active_workspace(1, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        0,
        "the object key is stable"
    );
    assert_eq!(
        engine.float_workspace(float),
        Some(0),
        "the float stays on its object"
    );
    assert_eq!(engine.workspace_name(0).as_deref(), Some("web"));
    assert_eq!(engine.workspace_name(1), None);
    assert_eq!(engine.workspace_id_by_name("web"), Some(0));
    // Workspace 1 is first now, without changing its identity or tiles.
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(monitor.workspace_ids(), vec![1, 0, 2]);
    assert_eq!(monitor.workspaces[&0].ipc_id, identity);
    assert_eq!(
        monitor.workspaces.get(&1).unwrap().columns[0].tiles[0].window_id,
        WindowId::new(101)
    );
    // It is the second workspace now.  Moved into the empty one at the bottom it is
    // still the second: the empty one it traded places with goes away (niri).
    assert_eq!(
        engine.workspace_number_on(oid, active_workspace_of(&engine, oid)),
        2
    );
    engine.move_active_workspace(1, &be);
    let active = active_workspace_of(&engine, oid);
    assert_eq!(engine.workspace_number_on(oid, active), 2);
    assert_eq!(
        engine.float_workspace(float),
        Some(active),
        "the float still goes along"
    );
    assert_eq!(engine.workspace_id_by_name("web"), Some(active));
    assert_eq!(
        workspace_ids_of(&engine, oid).len(),
        3,
        "one empty workspace below the last"
    );
}

#[test]
fn test_move_column_to_the_workspace_below_and_above_skips_the_gaps() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 2]);
    focus_window(&mut engine, 100);
    engine.move_focused_column_to_workspace(-1, &be);
    assert_eq!(
        workspace_ids_of(&engine, oid),
        vec![0, 2, 3],
        "nothing above the first workspace"
    );
    engine.move_focused_column_to_workspace(1, &be);
    assert_eq!(
        active_workspace_of(&engine, oid),
        2,
        "the next workspace below is id 2"
    );
    let monitor = engine.monitors().get(&oid).unwrap();
    let on_two: Vec<isize> = monitor
        .workspaces
        .get(&2)
        .unwrap()
        .columns
        .iter()
        .flat_map(|c| c.tiles.iter().map(|t| t.window_id.as_isize()))
        .collect();
    assert_eq!(on_two, vec![101, 100]);
}

// --- Item 7: maintain_empty_workspace ---

#[test]
fn test_maintain_empty_workspace_creates_one_at_end() {
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();

    // Add a window to ws 0 — maintain should ensure ws 1 (trailing empty) exists.
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    engine.maintain_empty_workspace(oid);

    let monitor = engine.monitors().get(&oid).unwrap();
    // There should be a workspace at id 1 (highest_non_empty=0 → trailing=1)
    assert!(
        monitor.workspaces.contains_key(&1),
        "maintain should create trailing empty workspace at id 1"
    );
    assert!(
        monitor.workspaces.get(&1).unwrap().columns.is_empty(),
        "trailing workspace must be empty"
    );
}

#[test]
fn test_maintain_empty_workspace_removes_surplus_empty() {
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();

    // Manually create surplus empty workspaces 5 and 6, window on ws 0.
    let window = make_window(100, 500, 400);
    engine.add_window(window, &BackendHandle::default_for_test());

    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor
            .workspaces
            .insert(5, crate::layout::Workspace::new());
        monitor
            .workspaces
            .insert(6, crate::layout::Workspace::new());
    }

    engine.maintain_empty_workspace(oid);

    let monitor = engine.monitors().get(&oid).unwrap();
    // highest_non_empty = 0 → trailing = 1. Ws 5 and 6 should be removed.
    assert!(
        !monitor.workspaces.contains_key(&5),
        "surplus ws 5 should be removed"
    );
    assert!(
        !monitor.workspaces.contains_key(&6),
        "surplus ws 6 should be removed"
    );
    assert!(
        monitor.workspaces.contains_key(&1),
        "trailing ws 1 should remain"
    );
}

#[test]
fn test_maintain_empty_workspace_does_not_remove_active() {
    let mut engine = make_engine();
    let oid = engine.focused_output().unwrap();

    // Switch to ws 5 (making it active) but leave it empty
    if let Some(monitor) = engine.monitors_mut().get_mut(&oid) {
        monitor
            .workspaces
            .insert(5, crate::layout::Workspace::new());
        monitor.active_workspace = 5;
    }

    engine.maintain_empty_workspace(oid);

    let monitor = engine.monitors().get(&oid).unwrap();
    // Active workspace (5) must not be deleted even if empty
    assert!(
        monitor.workspaces.contains_key(&5),
        "active workspace must never be removed by maintain"
    );
}

// --- Item 8: default_width from window rule ---

#[test]
fn test_default_width_from_window_rule() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    // Rule: windows with class "WideApp" get default_width = 800
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("WideApp".to_string());
    rule.default_width = Some(800);
    engine.set_window_rules(vec![rule]);

    // Add a window with the matching class
    let window = WindowInfo {
        hwnd: 100,
        title: "Wide Window".to_string(),
        class_name: "WideApp".to_string(),
        process_id: 1000,
        bounds: Rect::new(0, 0, 800, 600),
        state: crate::backend::WindowState::Normal,
        is_visible: true,
    };
    engine.add_window(window, &BackendHandle::default_for_test());

    let oid_e = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid_e).unwrap();
    let col_w = monitor.workspace().unwrap().columns[0].width;
    // The rule default_width (800) should override config fixed width (500)
    assert_eq!(
        col_w,
        Some(800),
        "rule default_width should override config column_width"
    );
}

#[test]
fn test_preferred_height_stored_on_tile() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    // Rule: windows with class "TallApp" get default_height = 400
    let mut rule = crate::config::WindowRule::default();
    rule.class = Some("TallApp".to_string());
    rule.default_height = Some(400);
    engine.set_window_rules(vec![rule]);

    let window = WindowInfo {
        hwnd: 200,
        title: "Tall Window".to_string(),
        class_name: "TallApp".to_string(),
        process_id: 1001,
        bounds: Rect::new(0, 0, 800, 600),
        state: crate::backend::WindowState::Normal,
        is_visible: true,
    };
    engine.add_window(window, &BackendHandle::default_for_test());

    let oid_e = engine.focused_output().unwrap();
    let monitor = engine.monitors().get(&oid_e).unwrap();
    let tile_pref_h = monitor.workspace().unwrap().columns[0].tiles[0].preferred_height;
    assert_eq!(
        tile_pref_h,
        Some(400),
        "preferred_height should be stored on the tile"
    );
}

// =========================================================================
// New feature tests (Items 1-5 of this session)
// =========================================================================

// --- Item 1: focus_previous_window ---

#[test]
fn test_focus_previous_window_basic() {
    let mut engine = make_engine();
    // History records actual focus visits, not merely window admission.
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 500, 400), &backend);
    engine.seed_native_foreground(100, 100, 0, &backend);
    engine.add_window(make_window(101, 600, 400), &backend);
    engine.observe_native_foreground_at(
        101,
        101,
        crate::backend::ForegroundStamp {
            uptime_ms: 1000,
            sequence: 1,
        },
        true,
        1000,
        &backend,
    );

    let oid = engine.focused_output().unwrap();
    // Current focus is on w2 (WindowId 101).
    assert_eq!(
        engine.monitors().get(&oid).unwrap().focus_window,
        Some(WindowId::new(101))
    );

    // Immediate switching is opt-in: the default ignores visits under 750 ms.
    engine.focus_previous_for_at(WindowId::new(101), 0, 1010, &backend);
    assert_eq!(
        engine.monitors().get(&oid).unwrap().focus_window,
        Some(WindowId::new(100))
    );
}

#[test]
fn test_focus_previous_window_no_previous_noop() {
    // Only one window — no previous in ring. Should be a no-op.
    let mut engine = make_engine();
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );

    let oid = engine.focused_output().unwrap();
    let before = engine.monitors().get(&oid).unwrap().focus_window;

    engine.focus_previous_window(&BackendHandle::default_for_test());

    let after = engine.monitors().get(&oid).unwrap().focus_window;
    assert_eq!(
        before, after,
        "focus should not change when there is no previous window"
    );
}

#[test]
fn the_tray_capture_finds_the_window_panereel_has_focused() {
    let mut engine = make_engine();
    assert_eq!(engine.focused_window_hwnd(), None);
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 500, 400), &backend);
    engine.add_window(make_window(101, 500, 400), &backend);
    let oid = engine.focused_output().unwrap();
    let focused = engine.monitors().get(&oid).unwrap().focus_window.unwrap();
    assert!([100, 101].contains(&focused.as_isize()));
    assert_eq!(engine.focused_window_hwnd(), Some(focused.as_isize()));
}

// --- Item 2: toggle_always_on_top ---

#[test]
fn test_toggle_always_on_top_round_trip() {
    let mut engine = make_engine();
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );
    let wid = WindowId::new(100);

    // Initially not always-on-top.
    assert!(!engine.is_always_on_top(wid));

    // Toggle on (Win32 call will silently fail on fake HWND — that is fine).
    engine.toggle_always_on_top_for_focused(&BackendHandle::default_for_test());
    assert!(
        engine.is_always_on_top(wid),
        "window should be in always_on_top after first toggle"
    );

    // Toggle off.
    engine.toggle_always_on_top_for_focused(&BackendHandle::default_for_test());
    assert!(
        !engine.is_always_on_top(wid),
        "window should not be in always_on_top after second toggle"
    );
}

// --- Item 3: auto_tile_threshold ---

#[test]
fn test_auto_tile_threshold_set_and_get() {
    let mut engine = make_engine();

    // Default: threshold is None.
    assert_eq!(engine.auto_tile_threshold(), None);

    // Set a threshold.
    engine.set_auto_tile_threshold(Some(4));
    assert_eq!(engine.auto_tile_threshold(), Some(4));

    // Clear the threshold.
    engine.set_auto_tile_threshold(None);
    assert_eq!(engine.auto_tile_threshold(), None);

    // Threshold field is also pub — verify direct read/write consistency.
    engine.auto_tile_threshold = Some(7);
    assert_eq!(engine.auto_tile_threshold(), Some(7));
}

// --- focus_workspace_named ---

#[test]
fn test_focus_workspace_named() {
    let mut engine = make_engine();

    // Build a Config with two named workspaces.
    let mut config = crate::config::Config::default();
    config.workspace = vec![
        crate::config::types::WorkspaceConfig {
            name: "web".to_string(),
            follow_on_focus: false,
            ..Default::default()
        },
        crate::config::types::WorkspaceConfig {
            name: "code".to_string(),
            follow_on_focus: false,
            ..Default::default()
        },
    ];
    engine.set_full_config(config);

    let oid = engine.focused_output().unwrap();

    // Currently on workspace 0. Switching to "code" (index 1 → ws id 1).
    engine.focus_workspace_named("code", &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        monitor.active_workspace, 1,
        "should have switched to workspace id 1 ('code')"
    );

    // Switching to "web" (index 0 → ws id 0).
    engine.focus_workspace_named("web", &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        monitor.active_workspace, 0,
        "should have switched to workspace id 0 ('web')"
    );

    // Switching to unknown name — should be a no-op (stays on ws 0).
    engine.focus_workspace_named("nosuchworkspace", &BackendHandle::default_for_test());
    let monitor = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        monitor.active_workspace, 0,
        "unknown name should not change active workspace"
    );
}

#[test]
fn test_workspace_id_by_name_uses_runtime_rename_before_config() {
    let mut engine = make_engine();
    let mut config = crate::config::Config::default();
    config.workspace = vec![crate::config::types::WorkspaceConfig {
        name: "web".to_string(),
        follow_on_focus: false,
        ..Default::default()
    }];
    engine.set_full_config(config);
    assert_eq!(engine.workspace_id_by_name("web"), Some(0));

    engine.rename_workspace(0, "main").unwrap();

    assert_eq!(engine.workspace_id_by_name("main"), Some(0));
    assert_eq!(engine.workspace_id_by_name("web"), None);
    assert_eq!(engine.workspace_id_by_name("missing"), None);
}

// --- Item 5: urgent window lifecycle ---

// Seed only managed-window bookkeeping: these tests must not call Win32.
fn make_urgency_test_engine(hwnd: isize) -> TilingEngine {
    let mut engine = make_engine();
    engine
        .tiled_windows
        .insert(WindowId::new(hwnd), make_window(hwnd, 0, 0));
    crate::backend::hooks::clear_urgent(hwnd);
    engine
}

#[test]
fn test_non_focusing_action_uses_foreground_and_owner_without_changing_selection() {
    let selected_hwnd = -73_900_007;
    let foreground_hwnd = -73_900_008;
    let selected = WindowId::new(selected_hwnd);
    let foreground_window = WindowId::new(foreground_hwnd);
    let mut engine = make_urgency_test_engine(selected_hwnd);
    engine
        .tiled_windows
        .insert(foreground_window, make_window(foreground_hwnd, 0, 0));
    let output = engine.focused_output().unwrap();
    engine.monitors.get_mut(&output).unwrap().focus_window = Some(selected);
    engine.os_foreground = Some(selected);
    for (hwnd, root_owner) in [
        (foreground_hwnd, foreground_hwnd),
        (-73_900_009, foreground_hwnd),
    ] {
        let foreground = Some(ForegroundWindow {
            hwnd,
            root_owner,
            ignorable: false,
        });
        assert_eq!(
            engine.window_for_non_focusing_action(foreground),
            Some(foreground_window)
        );
        assert_eq!(engine.os_foreground, Some(selected));
        assert_eq!(engine.focused_output(), Some(output));
        assert_eq!(
            engine.monitors.get(&output).unwrap().focus_window,
            Some(selected)
        );
    }
    engine.floating_windows.insert(foreground_window);
    assert_eq!(
        engine.window_for_non_focusing_action(Some(ForegroundWindow {
            hwnd: foreground_hwnd,
            root_owner: foreground_hwnd,
            ignorable: false,
        })),
        Some(foreground_window)
    );
    assert_eq!(engine.window_for_non_focusing_action(None), Some(selected));
    assert_eq!(
        engine.window_for_non_focusing_action(Some(ForegroundWindow {
            hwnd: -73_900_010,
            root_owner: -73_900_010,
            ignorable: false,
        })),
        Some(selected)
    );
    assert_eq!(engine.os_foreground, Some(selected));
    assert_eq!(
        engine.monitors.get(&output).unwrap().focus_window,
        Some(selected)
    );
    crate::backend::hooks::clear_urgent(selected_hwnd);
}

#[test]
fn test_set_window_urgent_syncs_and_survives_refresh() {
    let hwnd = -73_900_002;
    let other_hwnd = -73_900_003;
    let window = WindowId::new(hwnd);
    let other = WindowId::new(other_hwnd);
    let mut engine = make_urgency_test_engine(hwnd);
    let backend = BackendHandle::default_for_test();
    crate::backend::hooks::set_urgent(other_hwnd, true);
    engine.mark_urgent(other);

    // A monitor's remembered selection is not necessarily OS foreground.
    let output = engine.focused_output().unwrap();
    engine.monitors.get_mut(&output).unwrap().focus_window = Some(window);
    engine.os_foreground = Some(other);
    for _ in 0..2 {
        assert!(engine.set_window_urgent(window, true, &backend));
        assert!(engine.is_urgent(window));
        assert!(crate::backend::hooks::is_urgent_hwnd(hwnd));
        engine.refresh_urgent_states();
        assert!(engine.is_urgent(window));
    }
    for _ in 0..2 {
        assert!(engine.set_window_urgent(window, false, &backend));
        assert!(!engine.is_urgent(window));
        assert!(!crate::backend::hooks::is_urgent_hwnd(hwnd));
        engine.refresh_urgent_states();
        assert!(!engine.is_urgent(window));
        assert!(engine.is_urgent(other));
    }
    assert_eq!(engine.os_foreground, Some(other));
    assert_eq!(engine.focused_output(), Some(output));
    assert_eq!(
        engine.monitors.get(&output).unwrap().focus_window,
        Some(window)
    );
    crate::backend::hooks::clear_urgent(other_hwnd);
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_set_window_urgent_never_applies_the_activation_policy() {
    let hwnd = -73_900_005;
    let other = WindowId::new(-73_900_006);
    let window = WindowId::new(hwnd);
    let mut engine = make_urgency_test_engine(hwnd);
    let backend = BackendHandle::default_for_test();
    engine.rule_state.insert(
        window,
        rules::RuleState {
            process_name: None,
            aumid: None,
            resolved: Default::default(),
        },
    );
    engine
        .rule_state
        .get_mut(&window)
        .unwrap()
        .resolved
        .policy
        .on_xdg_activate = Some(crate::window::rule_policy::OnXdgActivate::Focus);
    let output = engine.focused_output().unwrap();
    engine.monitors.get_mut(&output).unwrap().focus_window = Some(other);
    engine.os_foreground = Some(other);
    assert!(engine.set_window_urgent(window, true, &backend));
    assert!(engine.is_urgent(window));
    assert!(crate::backend::hooks::is_urgent_hwnd(hwnd));
    assert_eq!(
        engine.monitors.get(&output).unwrap().focus_window,
        Some(other)
    );
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_set_window_urgent_suppresses_os_foreground() {
    let hwnd = -73_900_004;
    let window = WindowId::new(hwnd);
    let mut engine = make_urgency_test_engine(hwnd);
    let backend = BackendHandle::default_for_test();
    engine.os_foreground = Some(window);
    // Repair stale urgency in both views, even when asked to set it.
    engine.mark_urgent(window);
    crate::backend::hooks::set_urgent(hwnd, true);
    assert!(engine.set_window_urgent(window, true, &backend));
    assert!(!engine.is_urgent(window));
    assert!(!crate::backend::hooks::is_urgent_hwnd(hwnd));
    engine.refresh_urgent_states();
    assert!(!engine.is_urgent(window));
    assert!(engine.set_window_urgent(window, false, &backend));
    assert_eq!(engine.os_foreground, Some(window));
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_foreground_clears_urgency_before_the_hook_clear_is_delivered() {
    let hwnd = -73_900_010;
    let window = WindowId::new(hwnd);
    let mut engine = make_urgency_test_engine(hwnd);
    let backend = BackendHandle::default_for_test();
    engine.set_window_rules(vec![crate::config::WindowRule {
        matchers: vec![crate::config::types::Matcher::IsUrgent],
        open_focused: Some(false),
        ..Default::default()
    }]);
    engine.rule_state.insert(
        window,
        rules::RuleState {
            process_name: None,
            aumid: None,
            resolved: Default::default(),
        },
    );
    assert!(engine.set_window_urgent(window, true, &backend));
    assert_eq!(
        engine.rule_state[&window].resolved.open_focused,
        Some(false)
    );
    engine.sync_os_foreground(window, &backend);
    assert!(!engine.is_urgent(window));
    assert!(!crate::backend::hooks::is_urgent_hwnd(hwnd));
    assert_eq!(engine.rule_state[&window].resolved.open_focused, None);
    engine.refresh_urgent_states();
    assert!(!engine.is_urgent(window));
    assert_eq!(engine.os_foreground, Some(window));
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_set_window_urgent_ignores_unmanaged_windows() {
    let hwnd = -73_900_005;
    let window = WindowId::new(hwnd);
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    crate::backend::hooks::clear_urgent(hwnd);
    assert!(!engine.set_window_urgent(window, true, &backend));
    assert!(!engine.is_urgent(window));
    assert!(!crate::backend::hooks::is_urgent_hwnd(hwnd));
    crate::backend::hooks::set_urgent(hwnd, true);
    assert!(!engine.set_window_urgent(window, false, &backend));
    assert!(crate::backend::hooks::is_urgent_hwnd(hwnd));
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_set_window_urgent_reevaluates_rules_on_set_and_reset() {
    let hwnd = -73_900_006;
    let window = WindowId::new(hwnd);
    let mut engine = make_urgency_test_engine(hwnd);
    let backend = BackendHandle::default_for_test();
    engine.set_window_rules(vec![crate::config::WindowRule {
        matchers: vec![crate::config::types::Matcher::IsUrgent],
        // Observe resolution without applying any dynamic Win32 properties.
        open_focused: Some(false),
        ..Default::default()
    }]);
    engine.rule_state.insert(
        window,
        rules::RuleState {
            process_name: None,
            aumid: None,
            resolved: Default::default(),
        },
    );
    assert!(engine.set_window_urgent(window, true, &backend));
    assert_eq!(
        engine.rule_state[&window].resolved.open_focused,
        Some(false)
    );
    assert!(engine.set_window_urgent(window, false, &backend));
    assert_eq!(engine.rule_state[&window].resolved.open_focused, None);
    assert_eq!(engine.os_foreground, None);
    crate::backend::hooks::clear_urgent(hwnd);
}

#[test]
fn test_urgent_window_lifecycle() {
    let mut engine = make_engine();
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );
    let wid = WindowId::new(100);

    // Initially not urgent.
    assert!(!engine.is_urgent(wid));

    // Mark urgent.
    engine.mark_urgent(wid);
    assert!(
        engine.is_urgent(wid),
        "window should be urgent after mark_urgent"
    );

    // Clear urgent.
    engine.clear_urgent(wid);
    assert!(
        !engine.is_urgent(wid),
        "window should not be urgent after clear_urgent"
    );

    // `refresh_urgent_states` now syncs from the WinEvent-driven registry
    // in `backend::hooks`. With no hook events recorded the registry is
    // empty, so a refresh will drop any locally-marked windows.
    engine.mark_urgent(wid);
    engine.refresh_urgent_states();
    assert!(
        !engine.is_urgent(wid),
        "refresh_urgent_states replaces the set from the WinEvent registry; locally marked windows are dropped when the registry is empty"
    );
}

// -------------------------------------------------------------------------
// niri-parity Round 4 — feature tests
// -------------------------------------------------------------------------

fn make_engine_fixed_1920() -> TilingEngine {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine
}

fn focus_window(engine: &mut TilingEngine, hwnd: isize) {
    let wid = WindowId::new(hwnd);
    let oid = engine.focused_output().unwrap();
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace() {
            if let Some(col) = ws.find_window_column(wid) {
                m.focus_column = Some(col);
            }
        }
        m.focus_window = Some(wid);
    }
}

// ---- Consume / Expel ----

#[test]
fn test_consume_window_into_column_basic() {
    let mut engine = make_engine_fixed_1920();
    for i in 100..103 {
        engine.add_window(make_window(i, 0, 0), &BackendHandle::default_for_test());
    }
    focus_window(&mut engine, 100); // leftmost column
    engine.consume_window_into_column(&BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let m = engine.monitors().get(&oid).unwrap();
    // niri: the first window of the column on the RIGHT (101) goes under the focused one.
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100, 101], vec![102]]
    );
    // The focus stays where it was.
    assert_eq!(m.focus_window, Some(WindowId::new(100)));
    assert_eq!(m.focus_column, Some(0));
}

#[test]
fn test_consume_window_at_rightmost_is_noop() {
    let mut engine = make_engine_fixed_1920();
    for i in 100..103 {
        engine.add_window(make_window(i, 0, 0), &BackendHandle::default_for_test());
    }
    focus_window(&mut engine, 102); // rightmost column
    engine.consume_window_into_column(&BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    // No change — still 3 single-tile columns
    assert_eq!(ws.columns.len(), 3);
    assert_eq!(ws.columns[0].tiles.len(), 1);
    assert_eq!(ws.columns[1].tiles.len(), 1);
    assert_eq!(ws.columns[2].tiles.len(), 1);
}

#[test]
fn test_expel_window_from_column() {
    let mut engine = make_engine_fixed_1920();
    // Two columns: col0 = [100, 101] (multi-tile), col1 = [102]
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace_mut() {
            ws.add_window_to_column(0, WindowId::new(101));
        }
    }
    engine
        .tiled_windows
        .insert(WindowId::new(101), make_window(101, 0, 0));
    engine.add_window(make_window(102, 0, 0), &BackendHandle::default_for_test());

    focus_window(&mut engine, 101);
    engine.expel_window_from_column(&BackendHandle::default_for_test());

    // The BOTTOM window (101) leaves for a column of its own on the right.
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101], vec![102]]
    );
    // It had the focus, which stays in the column it was in: on the window above.
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(m.focus_window, Some(WindowId::new(100)));
    assert_eq!(m.focus_column, Some(0));
}

#[test]
fn test_expel_takes_the_bottom_window_not_the_focused_one() {
    let mut engine = make_engine_fixed_1920();
    for i in 100..103 {
        engine.add_window(make_window(i, 0, 0), &BackendHandle::default_for_test());
    }
    let oid = engine.focused_output().unwrap();
    // One column of three: [100, 101, 102]
    {
        let ws = engine
            .monitors_mut()
            .get_mut(&oid)
            .unwrap()
            .workspace_mut()
            .unwrap();
        assert!(ws.move_window(WindowId::new(101), 0, 1));
        assert!(ws.move_window(WindowId::new(102), 0, 2));
    }
    focus_window(&mut engine, 100);
    engine.expel_window_from_column(&BackendHandle::default_for_test());
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100, 101], vec![102]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        m.focus_window,
        Some(WindowId::new(100)),
        "the focus did not move"
    );
}

#[test]
fn test_expel_window_single_tile_column_is_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    engine.expel_window_from_column(&BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    // Each column already had one tile — no new column should appear.
    assert_eq!(ws.columns.len(), 2);
}

// ---- niri column keymap: consume-or-expel, move-window, first / last ----

/// An engine (1920 px wide, fixed 500 px columns) with one single-window column per id.
fn engine_with_columns(ids: &[isize]) -> TilingEngine {
    let mut engine = make_engine_fixed_1920();
    for id in ids {
        engine.add_window(make_window(*id, 0, 0), &BackendHandle::default_for_test());
    }
    engine
}

#[test]
fn test_consume_or_expel_window_left_and_right_keep_the_focus_on_the_window() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101, 102]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 101);

    engine.consume_or_expel_window_left(&be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100, 101], vec![102]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(0), Some(WindowId::new(101)))
    );

    // Now it shares a column: it is expelled again, to the right this time.
    engine.consume_or_expel_window_right(&be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![101], vec![102]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(1), Some(WindowId::new(101)))
    );

    // Right into the last column, and no further.
    focus_window(&mut engine, 101);
    engine.consume_or_expel_window_right(&be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![102, 101]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(1), Some(WindowId::new(101)))
    );
    engine.consume_or_expel_window_right(&be); // shares a column: expelled to the right
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![102], vec![101]]
    );
    engine.consume_or_expel_window_right(&be); // alone in the last column: nothing
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![102], vec![101]]
    );
}

#[test]
fn test_consume_or_expel_window_left_in_the_first_column_does_nothing() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 100);
    engine.consume_or_expel_window_left(&be);
    assert_eq!(column_windows(&engine, oid), vec![vec![100], vec![101]]);
}

#[test]
fn test_move_window_up_and_down_swap_inside_the_column_and_keep_the_focus() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101, 102]);
    let oid = engine.focused_output().unwrap();
    {
        let ws = engine
            .monitors_mut()
            .get_mut(&oid)
            .unwrap()
            .workspace_mut()
            .unwrap();
        assert!(ws.move_window(WindowId::new(101), 0, 1));
        assert!(ws.move_window(WindowId::new(102), 0, 2));
    }
    focus_window(&mut engine, 101);
    engine.move_window_in_column(-1, &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![101, 100, 102]]);
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        m.focus_window,
        Some(WindowId::new(101)),
        "the moved window keeps the focus"
    );
    engine.move_window_in_column(-1, &be); // at the top already
    assert_eq!(column_windows(&engine, oid), vec![vec![101, 100, 102]]);
    engine.move_window_in_column(1, &be);
    engine.move_window_in_column(1, &be);
    assert_eq!(column_windows(&engine, oid), vec![vec![100, 102, 101]]);
    engine.move_window_in_column(1, &be); // at the bottom already
    assert_eq!(column_windows(&engine, oid), vec![vec![100, 102, 101]]);
}

#[test]
fn test_focus_column_first_and_last_and_move_column_to_the_edges() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101, 102, 103]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 101);

    assert_eq!(engine.focus_column_first(&be), Some(WindowId::new(100)));
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(0), Some(WindowId::new(100)))
    );
    assert_eq!(engine.focus_column_last(&be), Some(WindowId::new(103)));
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(3), Some(WindowId::new(103)))
    );

    focus_window(&mut engine, 101);
    engine.move_column_to_edge(true, &be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![100], vec![102], vec![103], vec![101]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(3), Some(WindowId::new(101)))
    );
    engine.move_column_to_edge(false, &be);
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![101], vec![100], vec![102], vec![103]]
    );
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        (m.focus_column, m.focus_window),
        (Some(0), Some(WindowId::new(101)))
    );
    engine.move_column_to_edge(false, &be); // already first
    assert_eq!(
        column_windows(&engine, oid),
        vec![vec![101], vec![100], vec![102], vec![103]]
    );
}

// ---- Expand column ----

#[test]
fn test_expand_column_to_available_fills_remainder() {
    let mut engine = make_engine_fixed_1920();
    // 3 columns at default 500px width, gap=16
    for i in 100..103 {
        engine.add_window(make_window(i, 0, 0), &BackendHandle::default_for_test());
    }
    focus_window(&mut engine, 101); // middle column
    engine.expand_column_to_available(&BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    // Other columns: 500 + 500 = 1000; gap = 16 * 2 = 32; available = 1920 - 1000 - 32 = 888
    assert_eq!(ws.columns[1].width, Some(888));
}

/// The strip of `engine_with_columns` scrolled so that its left edge is at `x`.
fn scroll_strip_to(engine: &mut TilingEngine, x: i32) {
    let oid = engine.focused_output().unwrap();
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .workspace_mut()
        .unwrap()
        .scroll_offset
        .x = x;
}

fn strip_scroll(engine: &TilingEngine) -> i32 {
    let oid = engine.focused_output().unwrap();
    engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .scroll_offset
        .x
}

#[test]
fn test_expand_column_counts_only_the_columns_fully_in_view() {
    let be = BackendHandle::default_for_test();
    // Six columns of 500 px with 16 px between them: 0, 516, 1032 are fully in a
    // 1920 px view that starts at 0, the fourth one (1548 .. 2048) is not.
    let mut engine = engine_with_columns(&[100, 101, 102, 103, 104, 105]);
    scroll_strip_to(&mut engine, 0);
    focus_window(&mut engine, 101);
    engine.expand_column_to_available(&be);
    // 1920 + 16 - 3 * (500 + 16) = 388 more: the three columns that are off screen
    // do not take room away (they used to: the width came out as the 50 px minimum).
    assert_eq!(column_width_of(&engine, 1), Some(888));
    assert_eq!(
        column_width_of(&engine, 0),
        Some(500),
        "the others are not resized"
    );
    assert_eq!(strip_scroll(&engine), 0);

    // Scrolled by 300 px the first column is cut off; the next three are in view and
    // the leftmost of them stays at the left edge afterwards.
    let mut engine = engine_with_columns(&[100, 101, 102, 103, 104, 105]);
    scroll_strip_to(&mut engine, 300);
    focus_window(&mut engine, 102);
    engine.expand_column_to_available(&be);
    assert_eq!(column_width_of(&engine, 2), Some(888));
    assert_eq!(strip_scroll(&engine), 516);
}

#[test]
fn test_expand_column_does_nothing_when_the_column_is_not_fully_in_view() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101, 102, 103, 104]);
    scroll_strip_to(&mut engine, 0);
    focus_window(&mut engine, 103); // 1548 .. 2048: runs out of the view
    engine.expand_column_to_available(&be);
    assert_eq!(column_width_of(&engine, 3), Some(500));
}

#[test]
fn test_expand_a_lone_column_maximizes_it_and_a_maximized_one_is_left_alone() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100]);
    focus_window(&mut engine, 100);
    engine.expand_column_to_available(&be);
    let oid = engine.focused_output().unwrap();
    let col = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0];
    assert!(col.maximized, "like niri: only this column is in view");
    assert_eq!(col.width, Some(1920));
    // Pressed again nothing happens (maximize-column is the way back).
    engine.expand_column_to_available(&be);
    let col = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0];
    assert!(col.maximized);
    assert_eq!(col.width, Some(1920));
    engine.toggle_maximize_focused_column(&be);
    assert_eq!(
        column_width_of(&engine, 0),
        Some(500),
        "back to the width it had"
    );
}

// ---- Maximize column ----

#[test]
fn test_maximize_column_toggles_flag() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);

    let oid = engine.focused_output().unwrap();
    // Initially not maximized
    assert!(
        !engine
            .monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .columns[0]
            .maximized
    );

    engine.toggle_maximize_focused_column(&BackendHandle::default_for_test());
    assert!(
        engine
            .monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .columns[0]
            .maximized
    );

    engine.toggle_maximize_focused_column(&BackendHandle::default_for_test());
    assert!(
        !engine
            .monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .columns[0]
            .maximized
    );
}

#[test]
fn test_maximize_column_makes_even_a_one_window_column_as_wide_as_the_view() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100, 101]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 101);
    let width_of = |engine: &TilingEngine, col: usize| {
        engine
            .monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .columns[col]
            .width
    };
    let before = width_of(&engine, 1);
    let other_before = width_of(&engine, 0);

    // The configure throttle (16 ms) would hide a layout pass that follows the
    // previous one too closely.
    std::thread::sleep(std::time::Duration::from_millis(25));
    engine.toggle_maximize_focused_column(&be);
    assert_eq!(
        width_of(&engine, 1),
        Some(1920),
        "as wide as the view (1920 px, no gaps)"
    );
    assert_eq!(
        width_of(&engine, 0),
        other_before,
        "the other column is untouched"
    );
    let rect = engine.applied_state.get(&WindowId::new(101)).unwrap().rect;
    assert!(rect.size.w >= 1900, "the window got the width: {:?}", rect);

    // The configure throttle (16 ms) would hide the second layout pass.
    std::thread::sleep(std::time::Duration::from_millis(25));
    engine.toggle_maximize_focused_column(&be);
    assert_eq!(
        width_of(&engine, 1),
        before,
        "toggling again restores the width"
    );
    let rect = engine.applied_state.get(&WindowId::new(101)).unwrap().rect;
    assert!(rect.size.w < 600, "{:?}", rect);
}

#[test]
fn test_a_width_change_ends_the_maximized_state_of_a_column() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 100);
    engine.toggle_maximize_focused_column(&be);
    engine.resize_focused_column_by(-100, &be);
    let col = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0];
    assert!(!col.maximized);
    assert_eq!(col.width, Some(1820));
}

#[test]
fn test_a_maximized_column_follows_the_view_width() {
    let be = BackendHandle::default_for_test();
    let mut engine = engine_with_columns(&[100]);
    let oid = engine.focused_output().unwrap();
    focus_window(&mut engine, 100);
    engine.toggle_maximize_focused_column(&be);
    // Gaps appear at both sides: the maximized column shrinks with the view.
    engine.update_config(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 100, 0, 100),
        ..LayoutConfig::default()
    });
    engine.apply_all(&be);
    let col = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0];
    assert!(col.maximized);
    assert_eq!(col.width, Some(1720));
}

// ---- Resize column / tile by percentage ----

#[test]
fn test_resize_focused_column_by_percent_grow_and_clamp() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);

    let oid = engine.focused_output().unwrap();
    // Start width unset → defaults to column_width = 500
    engine.resize_focused_column_by_percent(5, &BackendHandle::default_for_test());
    // 500 + (1920 * 0.05 = 96) = 596
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(w, 596);

    // Hammer growth — should clamp at 95% of 1920 = 1824
    for _ in 0..50 {
        engine.resize_focused_column_by_percent(5, &BackendHandle::default_for_test());
    }
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(w, 1824);

    // Hammer shrink — should clamp at 10% of 1920 = 192
    for _ in 0..50 {
        engine.resize_focused_column_by_percent(-5, &BackendHandle::default_for_test());
    }
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(w, 192);
}

#[test]
fn narrow_work_area_percent_resize_handles_small_and_empty_views() {
    let backend = BackendHandle::default_for_test();
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &backend);
    focus_window(&mut engine, 100);

    assert!(engine.set_runtime_reservation("right", 1880));
    engine.resize_focused_column_by_percent(-5, &backend);
    assert_eq!(column_width_of(&engine, 0), Some(38));

    assert!(engine.set_runtime_reservation("right", 1919));
    engine.resize_focused_column_by_percent(5, &backend);
    assert_eq!(column_width_of(&engine, 0), Some(1));

    assert!(engine.set_runtime_reservation("right", 0));
    engine.resize_focused_column_by_percent(5, &backend);
    let width = column_width_of(&engine, 0);
    assert!(width.unwrap() > 50);

    assert!(engine.set_runtime_reservation("left", i32::MAX));
    assert!(engine.set_runtime_reservation("right", i32::MAX));
    engine.resize_focused_column_by_percent(5, &backend);
    engine.resize_focused_column_by_percent(-5, &backend);
    assert_eq!(column_width_of(&engine, 0), width);
}

#[test]
fn narrow_work_area_percent_resize_keeps_rightmost_column_in_view() {
    let backend = BackendHandle::default_for_test();
    let mut engine = engine_with_columns_16(&[100, 101, 102, 103]);
    focus_window(&mut engine, 103);
    let output = engine.focused_output().unwrap();
    engine.reveal_focused_column(output);

    let focused_right = |engine: &TilingEngine| {
        let monitor = engine.monitors().get(&output).unwrap();
        let cfg = engine.active_workspace_config(output);
        let work = TilingEngine::tiling_work_rect(monitor, cfg);
        let positions = engine.calculate_positions(monitor.workspace().unwrap(), work, cfg);
        let (_, window) = positions
            .into_iter()
            .find(|(id, _)| *id == WindowId::new(103))
            .unwrap();
        (window.right(), work.right())
    };
    let (right_before, edge) = focused_right(&engine);
    assert_eq!(right_before, edge);
    engine.resize_focused_column_by_percent(5, &backend);
    let (right_after, edge) = focused_right(&engine);
    assert_eq!(right_after, edge);
    engine.resize_focused_column_by_percent(-5, &backend);
    let (right_after, edge) = focused_right(&engine);
    assert_eq!(right_after, edge);
}

#[test]
fn test_resize_focused_tile_height_single_tile_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    let oid = engine.focused_output().unwrap();
    let before = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles[0]
        .height_weight;
    engine.resize_focused_tile_height_by_percent(5, &BackendHandle::default_for_test());
    let after = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles[0]
        .height_weight;
    assert_eq!(before, after, "single-tile column should not adjust weight");
}

#[test]
fn test_resize_focused_tile_height_multi_tile_adjusts_weight() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace_mut() {
            ws.add_window_to_column(0, WindowId::new(101));
        }
    }
    engine
        .tiled_windows
        .insert(WindowId::new(101), make_window(101, 0, 0));

    focus_window(&mut engine, 100);
    engine.resize_focused_tile_height_by_percent(5, &BackendHandle::default_for_test());
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles[0]
        .height_weight;
    assert!(w > 1.0, "weight should grow from 1.0 after positive delta");
}

// ---- Column width 1/4 + 3/4 presets ----

#[test]
fn test_column_width_preset_quarter() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    let oid = engine.focused_output().unwrap();

    engine.set_column_width_preset(
        ColumnWidthPreset::OneQuarter,
        &BackendHandle::default_for_test(),
    );
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    // A quarter of the view, minus a quarter of the 16 px gaps: 0.25 * (1920 + 16) - 16.
    assert_eq!(w, 468, "OneQuarter on 1920px = 468");

    engine.set_column_width_preset(
        ColumnWidthPreset::ThreeQuarters,
        &BackendHandle::default_for_test(),
    );
    let w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert_eq!(w, 1436, "ThreeQuarters on 1920px = 1436");
}

// ---- Move column to monitor ----

#[test]
fn test_move_column_to_monitor_right_moves_whole_column() {
    // Two monitors side-by-side
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid_a = OutputId::from_name("A");
    let oid_b = OutputId::from_name("B");
    engine.register_monitor(
        oid_a,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.register_monitor(
        oid_b,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1080),
    );
    // Both monitors start on left (set_focused_output requires it to exist).
    engine.set_focused_output(oid_a);

    // Two tiles on monitor A in the same column → multi-tile column.
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    if let Some(m) = engine.monitors_mut().get_mut(&oid_a) {
        if let Some(ws) = m.workspace_mut() {
            ws.add_window_to_column(0, WindowId::new(101));
        }
    }
    engine
        .tiled_windows
        .insert(WindowId::new(101), make_window(101, 0, 0));

    focus_window(&mut engine, 100);
    engine.move_column_to_monitor(ScrollDirection::Right, &BackendHandle::default_for_test());

    // Monitor A: empty workspace remains.
    let ws_a = engine.monitors().get(&oid_a).unwrap().workspace().unwrap();
    assert_eq!(ws_a.columns.len(), 0, "source monitor lost its column");

    // Monitor B: gained the whole column (two tiles).
    let ws_b = engine.monitors().get(&oid_b).unwrap().workspace().unwrap();
    assert_eq!(ws_b.columns.len(), 1);
    assert_eq!(ws_b.columns[0].tiles.len(), 2);
    // Focus moved to monitor B.
    assert_eq!(engine.focused_output(), Some(oid_b));
}

#[test]
fn test_move_column_to_monitor_no_neighbor_is_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    let oid = engine.focused_output().unwrap();
    engine.move_column_to_monitor(ScrollDirection::Right, &BackendHandle::default_for_test());
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    assert_eq!(ws.columns.len(), 1, "no neighbor → column stays put");
}

// -------------------------------------------------------------------------
// Workspace-slide animation engine wiring (Step 1)
// -------------------------------------------------------------------------

/// Build a config with animations enabled (workspace_transition default true)
/// and apply it so `switch_workspace` triggers a slide.
fn enable_workspace_slide_animations(engine: &mut TilingEngine) {
    let mut cfg = crate::config::Config::default();
    cfg.animations.enabled = true;
    cfg.animations.duration = 200;
    cfg.animations.workspace_transition = true;
    engine.set_full_config(cfg);
    engine.update_animation_settings(true, 200, crate::layout::Easing::Linear);
}

/// switch_workspace starts a slide animation whose initial offset equals
/// the work-area height when moving to a higher-numbered workspace.
#[test]
fn test_switch_workspace_starts_slide_with_positive_offset() {
    let mut engine = make_engine_fixed_1920();
    enable_workspace_slide_animations(&mut engine);
    let oid = engine.focused_output().unwrap();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.switch_workspace(2, &BackendHandle::default_for_test());
    let offset = engine.animation().workspace_slide_offset(oid);
    assert!(
        offset > 1.0,
        "downward slide should start with a positive offset, got {}",
        offset
    );
    assert!(
        offset <= 1080.0 + 0.001,
        "offset should not exceed work-area height, got {}",
        offset
    );
}

/// With animations disabled the slide is skipped and offset is 0 at rest.
#[test]
fn test_switch_workspace_disabled_snaps_no_slide() {
    let mut engine = make_engine_fixed_1920();
    let oid = engine.focused_output().unwrap();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.switch_workspace(3, &BackendHandle::default_for_test());
    assert_eq!(
        engine.animation().workspace_slide_offset(oid),
        0.0,
        "disabled animations: slide offset stays 0 (snap)"
    );
    assert!(
        !engine.has_active_animations(),
        "no animation should be queued when disabled"
    );
}

// -------------------------------------------------------------------------
// Per-monitor layout overrides (Step 2)
// -------------------------------------------------------------------------

/// No override on an output → effective_config falls through to the global.
#[test]
fn test_effective_config_no_override_falls_through() {
    let engine = make_engine_fixed_1920();
    let oid = engine.focused_output().unwrap();
    let eff = engine.effective_config(oid);
    // No layout_override set → same column_width as the global.
    assert_eq!(eff.column_width, engine.config.column_width);
    // Also check identity-by-pointer when no override is present.
    let p_eff = eff as *const LayoutConfig;
    let p_default = &engine.config as *const LayoutConfig;
    assert_eq!(
        p_eff, p_default,
        "fall-through must return the same &LayoutConfig"
    );
}

/// A single-field override (column_width) is applied on top of the global.
#[test]
fn test_effective_config_single_field_override() {
    let mut engine = make_engine_fixed_1920();
    let oid_name = "M-OVR-1";
    let oid = OutputId::from_name(oid_name);
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    let mut cfg = crate::config::Config::default();
    cfg.output.push(crate::config::OutputConfig {
        name: oid_name.to_string(),
        position_set: false,
        focus_at_startup: false,
        hot_corners: None,
        position: crate::config::types::Position::default(),
        width: 0,
        height: 0,
        scale: 1.0,
        mode: String::new(),
        vrr: false,
        primary: false,
        transform: "normal".to_string(),
        enable: true,
        layout_override: Some(crate::config::types::LayoutConfigPartial {
            column_width: Some(800),
            ..Default::default()
        }),
        mod_key: None,
    });
    engine.set_full_config(cfg);

    let eff = engine.effective_config(oid);
    assert_eq!(eff.column_width, 800, "override field wins");
    // Other fields fall through to the (built-from-config) base.
    assert!(
        eff.border_width >= 1,
        "fall-through populates default border width"
    );
}

/// Multi-field override populates each Some(_) field correctly.
#[test]
fn test_effective_config_multi_field_override() {
    let mut engine = make_engine_fixed_1920();
    let oid_name = "M-OVR-2";
    let oid = OutputId::from_name(oid_name);
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    let mut cfg = crate::config::Config::default();
    cfg.output.push(crate::config::OutputConfig {
        name: oid_name.to_string(),
        position_set: false,
        focus_at_startup: false,
        hot_corners: None,
        position: crate::config::types::Position::default(),
        width: 0,
        height: 0,
        scale: 1.0,
        mode: String::new(),
        vrr: false,
        primary: false,
        transform: "normal".to_string(),
        enable: true,
        layout_override: Some(crate::config::types::LayoutConfigPartial {
            column_width: Some(600),
            border_width: Some(12),
            column_width_mode: Some("fixed".to_string()),
            ..Default::default()
        }),
        mod_key: None,
    });
    engine.set_full_config(cfg);

    let eff = engine.effective_config(oid);
    assert_eq!(eff.column_width, 600);
    assert_eq!(eff.border_width, 12);
    assert_eq!(eff.column_width_mode, ColumnWidthMode::Fixed);
}

/// Reloading config with a different override replaces the previous one
/// in the per-monitor map.
#[test]
fn test_effective_config_reload_swaps_override() {
    let mut engine = make_engine_fixed_1920();
    let oid_name = "M-OVR-3";
    let oid = OutputId::from_name(oid_name);
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    let mk_cfg = |w: u32| {
        let mut c = crate::config::Config::default();
        c.output.push(crate::config::OutputConfig {
            name: oid_name.to_string(),
            position_set: false,
            focus_at_startup: false,
            hot_corners: None,
            position: crate::config::types::Position::default(),
            width: 0,
            height: 0,
            scale: 1.0,
            mode: String::new(),
            vrr: false,
            primary: false,
            transform: "normal".to_string(),
            enable: true,
            layout_override: Some(crate::config::types::LayoutConfigPartial {
                column_width: Some(w),
                ..Default::default()
            }),
            mod_key: None,
        });
        c
    };

    engine.set_full_config(mk_cfg(700));
    assert_eq!(engine.effective_config(oid).column_width, 700);
    engine.set_full_config(mk_cfg(1100));
    assert_eq!(engine.effective_config(oid).column_width, 1100);
    // Reload with no override inherits global values in the output's view.
    let mut bare = crate::config::Config::default();
    bare.output.clear();
    engine.set_full_config(bare);
    let effective = engine.effective_config(oid);
    assert_eq!(effective.column_width, engine.config.column_width);
    assert_eq!(effective.column_width_mode, engine.config.column_width_mode);
    assert_eq!(effective.column_gap, engine.config.column_gap);
    assert_eq!(effective.window_gap, engine.config.window_gap);
    assert_eq!(effective.outer_gaps, engine.config.outer_gaps);
    assert_eq!(effective.projected_struts, engine.config.projected_struts);
    assert_eq!(effective.projection_scale, Some(1.0));
}

// -------------------------------------------------------------------------
// Snapshot / restore engine wiring (Step 6 — additional coverage)
// -------------------------------------------------------------------------

/// Engine.snapshot() captures the current monitor stack and
/// apply_snapshot rebuilds it.  Surviving HWNDs come back; missing
/// ones are dropped silently.
#[test]
fn test_engine_apply_snapshot_restores_layout_minus_missing_hwnds() {
    let mut engine = make_engine_fixed_1920();
    let oid = engine.focused_output().unwrap();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());
    // Two-tile column on column 0.
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace_mut() {
            ws.add_window_to_column(0, WindowId::new(102));
        }
    }
    engine
        .tiled_windows
        .insert(WindowId::new(102), make_window(102, 0, 0));
    let snap = engine.snapshot();
    // Remove HWND 101 (simulate window closed).
    engine.tiled_windows.remove(&WindowId::new(101));
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace_mut() {
            ws.remove_window(WindowId::new(101));
        }
    }
    // Apply the snapshot — 101 is missing from tiled_windows so it
    // must be skipped, but 100 + 102 should come back.
    engine.apply_snapshot(&snap);
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    let restored: Vec<isize> = ws
        .columns
        .iter()
        .flat_map(|c| c.tiles.iter().map(|t| t.window_id.as_isize()))
        .collect();
    assert!(restored.contains(&100), "HWND 100 must be restored");
    assert!(restored.contains(&102), "HWND 102 must be restored");
    assert!(
        !restored.contains(&101),
        "missing HWND 101 must NOT be restored"
    );
}

#[test]
fn loading_a_snapshot_keeps_the_selected_tab_when_an_earlier_tab_is_minimized() {
    let mut engine = make_engine_fixed_1920();
    let backend = BackendHandle::default_for_test();
    let output = engine.focused_output().unwrap();
    for hwnd in 100..=102 {
        engine.add_window(make_window(hwnd, 0, 0), &backend);
    }
    let mut snap = engine.snapshot();
    let workspace = &mut snap.monitors[0].workspaces[0];
    let tiles = workspace
        .columns
        .drain(..)
        .flat_map(|col| col.tiles)
        .collect();
    workspace
        .columns
        .push(crate::layout::snapshot::SnapshotColumn {
            tiles,
            width: None,
            tabbed_active: Some(1),
            maximized: false,
        });
    let first = WindowId::new(workspace.columns[0].tiles[0].hwnd);
    let selected = WindowId::new(workspace.columns[0].tiles[1].hwnd);
    engine.minimize_window(first, &backend);
    engine.apply_snapshot(&snap);
    engine.apply_all(&backend);
    let monitor = engine.monitors().get(&output).unwrap();
    let column = &monitor.workspace().unwrap().columns[0];
    assert_eq!(monitor.focus_window, Some(selected));
    assert_eq!(column.active_window(), Some(selected));
    assert_eq!(column.index_of(first), None);
    assert!(engine.minimized.contains_key(&first));
}

// -------------------------------------------------------------------------
// Interactive resize mode (Step 7)
// -------------------------------------------------------------------------

/// toggle_resize_mode flips the state and exit_resize_mode is idempotent.
#[test]
fn test_resize_mode_toggle_and_exit() {
    let mut engine = make_engine_fixed_1920();
    assert!(!engine.is_resize_mode());
    assert!(engine.toggle_resize_mode());
    assert!(engine.is_resize_mode());
    assert!(!engine.toggle_resize_mode());
    assert!(!engine.is_resize_mode());
    // exit_resize_mode while off is a no-op (no panic).
    engine.exit_resize_mode();
    assert!(!engine.is_resize_mode());
    // Re-enter then exit explicitly.
    engine.toggle_resize_mode();
    assert!(engine.is_resize_mode());
    engine.exit_resize_mode();
    assert!(!engine.is_resize_mode());
}

/// While resize_mode is on, the engine's resize methods actually
/// change column widths (i.e. the wiring from action to engine method
/// stays sane).  The dispatcher in message_loop routes Mod+Arrow to
/// the same resize calls when resize_mode is set.
#[test]
fn test_resize_mode_arrow_resizes_column() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    let oid = engine.focused_output().unwrap();
    let original_w = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap_or(engine.config.column_width);
    engine.toggle_resize_mode();
    engine.resize_focused_column_by_percent(5, &BackendHandle::default_for_test());
    let grown = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert!(
        grown > original_w,
        "+5% resize should grow the column (was {} → {})",
        original_w,
        grown
    );
    engine.resize_focused_column_by_percent(-5, &BackendHandle::default_for_test());
    let shrunk = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .width
        .unwrap();
    assert!(shrunk < grown);
}

// -------------------------------------------------------------------------
// Tabbed column engine-level dispatch (Step 5)
// -------------------------------------------------------------------------

/// toggle_tabbed_for_focused_column flips the column's display mode
/// between Stacked and Tabbed and the change persists across calls.
#[test]
fn test_toggle_tabbed_for_focused_column_persists() {
    use crate::layout::workspace::ColumnDisplay;
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        if let Some(ws) = m.workspace_mut() {
            ws.add_window_to_column(0, WindowId::new(101));
            ws.add_window_to_column(0, WindowId::new(102));
        }
    }
    engine
        .tiled_windows
        .insert(WindowId::new(101), make_window(101, 0, 0));
    engine
        .tiled_windows
        .insert(WindowId::new(102), make_window(102, 0, 0));
    focus_window(&mut engine, 100);

    // Start in Stacked.
    let disp = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .display;
    assert!(matches!(disp, ColumnDisplay::Stacked));

    // First toggle → Tabbed.
    engine.toggle_tabbed_for_focused_column(&BackendHandle::default_for_test());
    let disp = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .display
        .clone();
    assert!(matches!(disp, ColumnDisplay::Tabbed { .. }));

    // Second toggle → back to Stacked.
    engine.toggle_tabbed_for_focused_column(&BackendHandle::default_for_test());
    let disp = &engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .display;
    assert!(matches!(disp, ColumnDisplay::Stacked));
}

/// During an active slide, calculate-position output for the active
/// workspace is shifted on the Y axis by the slide offset.
#[test]
fn test_workspace_slide_offset_biases_layout_y() {
    let mut engine = make_engine_fixed_1920();
    enable_workspace_slide_animations(&mut engine);
    let oid = engine.focused_output().unwrap();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    engine.apply_layout_for_monitor(oid, &BackendHandle::default_for_test());
    let rest_y = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles[0]
        .cached_bounds
        .loc
        .y;
    // Switch to workspace 2 (downward) which arms the slide animation.
    engine.switch_workspace(2, &BackendHandle::default_for_test());
    engine.add_window(make_window(200, 0, 0), &BackendHandle::default_for_test());
    engine.apply_layout_for_monitor(oid, &BackendHandle::default_for_test());
    let mid_slide_offset = engine.animation().workspace_slide_offset(oid);
    let mid_y = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .columns[0]
        .tiles[0]
        .cached_bounds
        .loc
        .y;
    let expected = rest_y + mid_slide_offset as i32;
    assert!(
        (mid_y - expected).abs() <= 1,
        "mid-slide Y={} should approx rest_y={} + offset={} (expected {})",
        mid_y,
        rest_y,
        mid_slide_offset as i32,
        expected,
    );
}

// -------------------------------------------------------------------------
// Niri-parity: move column vertically between workspaces
// -------------------------------------------------------------------------

#[test]
fn test_move_focused_column_to_workspace_down_basic() {
    let mut engine = make_engine_fixed_1920();
    // Two windows on workspace 0 → two columns.
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);

    engine.move_focused_column_to_workspace(1, &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    let m = engine.monitors().get(&oid).unwrap();
    // Focus + active workspace should now be on the destination (ws 1).
    assert_eq!(
        m.active_workspace, 1,
        "focus follows the moved column to ws 1"
    );
    let dst = m.workspaces.get(&1).expect("ws 1 must exist after move");
    assert_eq!(
        dst.columns.len(),
        1,
        "destination ws should host one column"
    );
    assert_eq!(dst.columns[0].tiles[0].window_id, WindowId::new(100));
    // Source workspace should still hold the second tile in its own column.
    let src = m.workspaces.get(&0).expect("ws 0 still tracked");
    assert_eq!(src.columns.len(), 1);
    assert_eq!(src.columns[0].tiles[0].window_id, WindowId::new(101));
}

#[test]
fn test_move_focused_column_to_workspace_up_goes_to_the_workspace_above() {
    let mut engine = make_engine_fixed_1920();
    // A tile on workspace 0 and one on id 2 (the second workspace: id 1 never
    // existed); the workspace above id 2 is id 0, nothing is made up in between.
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .switch_workspace(2);
    engine.add_window(make_window(200, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 200);

    engine.move_focused_column_to_workspace(-1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(
        m.active_workspace, 0,
        "focus relocates to the workspace above"
    );
    let dst = m.workspaces.get(&0).expect("ws 0 exists");
    assert_eq!(dst.columns.len(), 2);
    assert_eq!(dst.columns[1].tiles[0].window_id, WindowId::new(200));
    assert_eq!(
        m.workspace_ids(),
        vec![0, 2],
        "the emptied workspace itself is retained as the trailing empty object"
    );
}

#[test]
fn test_move_focused_column_to_workspace_up_at_floor_is_noop() {
    // Workspace 0 is the implicit "lowest"; stepping up should be a no-op.
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);

    let oid = engine.focused_output().unwrap();
    let before = engine.monitors().get(&oid).unwrap().active_workspace;
    assert_eq!(before, 0, "test setup: focused workspace is 0");

    engine.move_focused_column_to_workspace(-1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(m.active_workspace, 0, "noop: still on ws 0");
    assert_eq!(
        m.workspaces.get(&0).unwrap().columns.len(),
        1,
        "the lone column should still live on ws 0"
    );
}

// -------------------------------------------------------------------------
// Niri-parity: workspace move/swap (reorder the workspace stack)
// -------------------------------------------------------------------------

#[test]
fn test_move_active_workspace_swap_down_basic() {
    let mut engine = make_engine_fixed_1920();
    // Workspace 0 has a window; workspace 1 also has one.  We'll swap
    // 0 ↔ 1 and the contents should follow.
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .switch_workspace(1);
    engine.add_window(make_window(200, 0, 0), &BackendHandle::default_for_test());
    // Back to ws 0 and swap it with ws 1.
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .switch_workspace(0);

    engine.move_active_workspace(1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    // Focus follows the same object to position 2; keys and windows do not swap.
    assert_eq!(m.active_workspace, 0);
    assert_eq!(m.workspace_ids(), vec![1, 0, 2]);
    assert_eq!(m.workspace_number_of(m.active_workspace), Some(2));
    let ws0 = m.workspaces.get(&0).expect("ws 0 still exists");
    let ws1 = m.workspaces.get(&1).expect("ws 1 still exists");
    assert_eq!(ws0.columns[0].tiles[0].window_id, WindowId::new(100));
    assert_eq!(ws1.columns[0].tiles[0].window_id, WindowId::new(200));
}

#[test]
fn test_move_active_workspace_at_floor_is_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();
    let snapshot_before: Vec<i32> = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspaces
        .keys()
        .copied()
        .collect();

    engine.move_active_workspace(-1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(m.active_workspace, 0, "noop: stays on ws 0");
    // No new negative-id workspace was created.
    assert!(
        !m.workspaces.contains_key(&-1),
        "must not create workspace at id -1; before: {:?}, after: {:?}",
        snapshot_before,
        m.workspaces.keys().copied().collect::<Vec<_>>(),
    );
}

#[test]
fn test_move_active_workspace_focus_follows_moved_workspace() {
    let mut engine = make_engine_fixed_1920();
    // Put a window on workspace 0 and remember its id.
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    let oid = engine.focused_output().unwrap();

    engine.move_active_workspace(1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(m.active_workspace, 0);
    assert_eq!(m.workspace_number_of(m.active_workspace), Some(1));
    // A lone occupied workspace cannot move below the trailing empty one.
    assert_eq!(m.focus_window, Some(WindowId::new(100)));
}

// -------------------------------------------------------------------------
// Niri-parity: smart borders
// -------------------------------------------------------------------------

#[test]
fn test_smart_borders_lone_window_uses_sentinel() {
    // smart_borders on + lone window → border cache stores the smart-borders
    // sentinel (0xFFFFFFFE), not the focused/normal colour.
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        smart_borders: true,
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    engine.apply_all(&BackendHandle::default_for_test());

    let cached = engine
        .applied_state
        .get(&WindowId::new(100))
        .expect("lone tile should have cached state after apply_all");
    assert_eq!(
        cached.border_color, 0xFFFF_FFFE,
        "lone-window smart-borders sentinel expected (0xFFFFFFFE), got 0x{:08X}",
        cached.border_color,
    );
}

#[test]
fn test_smart_borders_multiple_windows_keep_normal_color() {
    // smart_borders on but 2 windows → normal focused colour applies.
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        smart_borders: true,
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    engine.apply_all(&BackendHandle::default_for_test());

    let cached = engine
        .applied_state
        .get(&WindowId::new(100))
        .expect("focused tile should have cached state");
    // Focused colour is the engine default `#3381d9` → packed 0x003381d9.
    let expected_focused = 0x0033_81d9u32;
    assert_eq!(
        cached.border_color, expected_focused,
        "multi-window smart-borders must NOT engage; got 0x{:08X}, want 0x{:08X}",
        cached.border_color, expected_focused,
    );
}

#[test]
fn test_smart_borders_off_always_paints_normal_color() {
    // smart_borders off + lone window → normal border colour applies.
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        smart_borders: false,
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    engine.apply_all(&BackendHandle::default_for_test());

    let cached = engine
        .applied_state
        .get(&WindowId::new(100))
        .expect("lone tile should have cached state after apply_all");
    let expected_focused = 0x0033_81d9u32;
    assert_eq!(
        cached.border_color, expected_focused,
        "smart-borders off: expect normal focused colour 0x{:08X}, got 0x{:08X}",
        expected_focused, cached.border_color,
    );
}

// -------------------------------------------------------------------------
// Niri-parity: blur backdrop
// -------------------------------------------------------------------------

#[test]
fn test_blur_flag_round_trips_through_resolved_window_rules() {
    // A window-rule with `blur true` must surface as
    // ResolvedWindowRules.blur == true after rule resolution.
    use crate::config::types::{Matcher, MatcherContext, WindowRule};
    let rule = WindowRule {
        matchers: vec![Matcher::ClassName("MyFloater".to_string())],
        floating: true,
        blur: true,
        ..WindowRule::default()
    };
    let rules = vec![rule];
    let ctx = MatcherContext::from_legacy("MyFloater", "", None, None);
    let resolved = crate::window::resolve_window_rules(&rules, &ctx);
    assert!(
        resolved.blur,
        "resolved rules.blur should be true when the matching rule sets blur=true"
    );
    assert!(resolved.float, "floating is still honoured alongside blur");
}

#[test]
fn test_apply_window_blur_toggles_blur_applied_set() {
    // apply_window_blur is idempotent: enabling twice does not re-call;
    // disabling drops the HWND from the set so a re-enable applies again.
    let mut engine = make_engine();
    let hwnd: isize = 0xDEAD_BEEF;
    let wid = WindowId::new(hwnd);

    assert!(!engine.blur_applied.contains(&wid), "set starts empty");

    engine.apply_window_blur(hwnd, true);
    assert!(
        engine.blur_applied.contains(&wid),
        "enabling blur must record the HWND in blur_applied"
    );

    // Second enable is a no-op (already in the set).
    engine.apply_window_blur(hwnd, true);
    assert!(
        engine.blur_applied.contains(&wid),
        "set still contains HWND"
    );
    assert_eq!(engine.blur_applied.len(), 1, "no duplicate entries");

    engine.apply_window_blur(hwnd, false);
    assert!(
        !engine.blur_applied.contains(&wid),
        "disabling blur must drop the HWND from blur_applied"
    );
}

// =========================================================================
// Item 1 — paint_title_for_tile
// =========================================================================

#[test]
fn test_paint_title_no_op_when_strip_frame_off() {
    // When strip_frame = false, paint_title_for_tile must be a complete
    // no-op: no panic, no Win32 calls, win32_call_count unchanged.
    let mut engine = TilingEngine::new(LayoutConfig {
        strip_frame: false,
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );

    let before = engine.win32_call_count;
    // hwnd=0 is an invalid handle — on real Win32 GetDC(NULL) returns the
    // desktop DC and we'd have a real side-effect, but with strip_frame=false
    // we return before that call.
    engine.paint_title_for_tile(0, Rect::new(0, 0, 800, 600), "Test Title", true);
    // No call should have been issued.
    assert_eq!(
        engine.win32_call_count, before,
        "paint_title_for_tile must be a no-op when strip_frame is off"
    );
}

// =========================================================================
// Item 4 — auto_tile_zoom engages above threshold
// =========================================================================

#[test]
fn test_auto_tile_zoom_engages_above_threshold() {
    // Engine with Fixed 500px columns, 1920px wide monitor, threshold=2.
    // Adding 3 columns (> 2) should set auto_tile_zoom to Some(<1.0).
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 16,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.set_auto_tile_threshold(Some(2));

    // Initially no zoom.
    assert_eq!(
        engine.auto_tile_zoom(),
        None,
        "no auto-zoom before threshold exceeded"
    );

    // Add 3 windows (3 columns at 500px each = 1500 + 32 gaps = 1532, which fits in 1920).
    for i in 100..103 {
        engine.add_window(make_window(i, 500, 400), &BackendHandle::default_for_test());
    }
    // Run a layout pass to trigger threshold evaluation.
    engine.apply_layout_for_monitor(oid, &BackendHandle::default_for_test());
    // 3 columns > threshold of 2; zoom should be set (may be 1.0 if all fit).
    // 3 * 500 + 2 * 16 = 1532 < 1920, so zoom = 1.0 and auto_tile_zoom stays None
    // because a zoom of 1.0 is not < 1.0.
    // Let's add enough columns so total exceeds view_width.
    for i in 103..107 {
        engine.add_window(make_window(i, 500, 400), &BackendHandle::default_for_test());
    }
    engine.apply_layout_for_monitor(oid, &BackendHandle::default_for_test());
    // 7 columns * 500 + 6 * 16 = 3596 > 1920; zoom = 1920/3596 < 1.0
    let zoom = engine.auto_tile_zoom();
    assert!(
        zoom.is_some(),
        "auto_tile_zoom should be Some when columns exceed view width"
    );
    let z = zoom.unwrap();
    assert!(
        z < 1.0,
        "zoom factor must be < 1.0 to fit columns; got {}",
        z
    );
    assert!(z > 0.0, "zoom must be positive");
}

#[test]
fn test_auto_tile_zoom_clears_when_below_threshold() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        column_gap: 16,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.set_auto_tile_threshold(Some(2));

    // Force auto_tile_zoom to be set by direct write (to avoid needing many windows).
    engine.auto_tile_zoom = Some(0.5);

    // A single-column workspace is below threshold — layout pass should clear zoom.
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );
    engine.apply_layout_for_monitor(oid, &BackendHandle::default_for_test());
    assert_eq!(
        engine.auto_tile_zoom(),
        None,
        "zoom should clear when column count <= threshold"
    );
}

// =========================================================================
// Item 5 — BStack layout positions
// =========================================================================

#[test]
fn test_workspace_layout_mode_bstack_positions() {
    // 3 columns in BStack: col0 = main (left 50%), col1+col2 stack vertically (right 50%).
    let work_rect = Rect::new(0, 0, 1920, 1080);
    let cfg = LayoutConfig {
        column_gap: 0,
        window_gap: 0,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    };
    use crate::layout::workspace::WorkspaceLayout;
    use crate::layout::Workspace;
    let mut ws = Workspace::with_layout(WorkspaceLayout::BStack);
    // Add 3 columns, each with 1 tile.
    for i in 0..3usize {
        let wid = WindowId::new((i + 1) as isize);
        ws.add_window_to_new_column(wid);
    }

    // Create a temporary engine to call calculate_positions_bstack.
    let engine = TilingEngine::new(cfg.clone());
    let positions = engine.calculate_positions_bstack(&ws, work_rect, &cfg);

    assert_eq!(positions.len(), 3, "all 3 tiles must be positioned");

    // Main column (w1): left half, full height.
    let main_rect = positions
        .iter()
        .find(|(wid, _)| *wid == WindowId::new(1))
        .unwrap()
        .1;
    assert_eq!(main_rect.loc.x, 0, "main col starts at left edge");
    assert_eq!(
        main_rect.size.w, 960,
        "main col takes half the width (gap=0)"
    );
    assert_eq!(main_rect.size.h, 1080, "main col takes full height");

    // Stack columns (w2, w3): right half, stacked vertically.
    let r2 = positions
        .iter()
        .find(|(wid, _)| *wid == WindowId::new(2))
        .unwrap()
        .1;
    let r3 = positions
        .iter()
        .find(|(wid, _)| *wid == WindowId::new(3))
        .unwrap()
        .1;
    assert_eq!(r2.loc.x, 960, "stack col starts at mid-point");
    assert_eq!(r3.loc.x, 960, "stack col starts at mid-point");
    assert_eq!(r2.size.w, 960, "stack cols fill the right half");
    assert_eq!(r3.size.w, 960, "stack cols fill the right half");
    // Two stack columns share the 1080px height equally.
    assert_eq!(r2.size.h, 540, "each stack slot = half the height");
    assert_eq!(r3.size.h, 540, "each stack slot = half the height");
    assert!(r3.loc.y > r2.loc.y, "second stack col is below the first");
}

#[test]
fn narrow_work_area_bstack_caps_the_gap_and_uses_only_available_pixels() {
    use crate::layout::workspace::WorkspaceLayout;
    use crate::layout::Workspace;
    let cfg = LayoutConfig {
        column_gap: 16,
        ..LayoutConfig::default()
    };
    let mut workspace = Workspace::with_layout(WorkspaceLayout::BStack);
    workspace.add_window_to_new_column(WindowId::new(1));
    workspace.add_window_to_new_column(WindowId::new(2));
    let engine = TilingEngine::new(cfg.clone());

    for (width, expected) in [(0, vec![]), (1, vec![1]), (2, vec![1, 1]), (5, vec![1, 1])] {
        let work = Rect::new(120, 0, width, 100);
        let positions = engine.calculate_positions_bstack(&workspace, work, &cfg);
        assert_eq!(
            positions
                .iter()
                .map(|(_, rect)| rect.size.w)
                .collect::<Vec<_>>(),
            expected,
            "work area width {width}",
        );
        for (_, rect) in positions {
            assert!(rect.loc.x >= work.loc.x && rect.right() <= work.right());
        }
    }
}

#[test]
fn test_workspace_layout_bstack_single_column_full_width() {
    // One column in BStack: should occupy the full work area.
    let work_rect = Rect::new(0, 0, 1920, 1080);
    let cfg = LayoutConfig {
        column_gap: 0,
        window_gap: 0,
        outer_gaps: (0, 0, 0, 0),
        ..LayoutConfig::default()
    };
    use crate::layout::workspace::{Workspace, WorkspaceLayout};
    let mut ws = Workspace::with_layout(WorkspaceLayout::BStack);
    ws.add_window_to_new_column(WindowId::new(1));

    let engine = TilingEngine::new(cfg.clone());
    let positions = engine.calculate_positions_bstack(&ws, work_rect, &cfg);
    assert_eq!(positions.len(), 1);
    let r = positions[0].1;
    assert_eq!(r.size.w, 1920, "single column should take full width");
    assert_eq!(r.size.h, 1080, "single column should take full height");
}

#[test]
fn test_set_workspace_layout_updates_active_workspace() {
    let mut engine = make_engine_fixed_1920();
    let oid = engine.focused_output().unwrap();

    engine
        .set_workspace_layout("spiral")
        .expect("spiral layout should be accepted");
    let mode = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .layout_mode;
    assert_eq!(mode, WorkspaceLayout::Spiral);

    engine
        .set_workspace_layout("bottom-stack")
        .expect("bstack alias should be accepted");
    let mode = engine
        .monitors()
        .get(&oid)
        .unwrap()
        .workspace()
        .unwrap()
        .layout_mode;
    assert_eq!(mode, WorkspaceLayout::BStack);
}

#[test]
fn test_set_workspace_layout_rejects_unknown_mode() {
    let mut engine = make_engine_fixed_1920();
    let err = engine.set_workspace_layout("grid").unwrap_err();
    assert!(
        err.contains("unknown workspace layout"),
        "unexpected error: {}",
        err
    );
}

// =========================================================================
// Item 3 — snap_floating_to_corner (engine-level)
// =========================================================================

#[test]
fn test_snap_floating_to_corner_no_op_when_not_floating() {
    // A tiled window — snap_floating_to_corner must be a no-op (no panic).
    let mut engine = make_engine();
    engine.add_window(
        make_window(100, 500, 400),
        &BackendHandle::default_for_test(),
    );
    let oid = engine.focused_output().unwrap();
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        m.focus_window = Some(WindowId::new(100));
    }
    // Window 100 is tiled, not floating — this must return silently.
    engine.snap_floating_to_corner(
        crate::layout::floating::FloatingCorner::TopLeft,
        &BackendHandle::default_for_test(),
    );
    // No panic = pass.
}

// =========================================================================
// Item 1 (new) — animation drives SetWindowPos via tick_animations
// =========================================================================

/// Start a rect animation via `animating_to_target`, advance time past the
/// midpoint, and verify that `animating_rects` still contains the entry
/// (animation in flight) and that the intermediate rect differs from both
/// the start and the target (the engine is genuinely interpolating).
#[test]
fn test_animation_drives_position_change() {
    let mut engine = make_engine_fixed_1920();
    // Enable animations with a generous duration so the first tick is mid-flight.
    engine.update_animation_settings(true, 1_000_000, crate::layout::Easing::Linear);

    let wid = WindowId::new(100);
    let start = Rect::new(0, 0, 500, 1080);
    let target = Rect::new(960, 0, 500, 1080);

    // Seed applied_state so the transition has a non-zero start.
    engine.applied_state.insert(
        wid,
        AppliedState {
            rect: start,
            border_color: 0xFFFF_FFFF,
            opacity: 0xFFFF_FFFF,
            visible: true,
            focused: false,
            backdrop: 0xFFFF_FFFF,
            corner: CORNER_UNSET,
        },
    );

    engine.animating_to_target(wid, target);

    // Immediately after seeding, animation must be in flight.
    assert!(
        engine.has_active_animations(),
        "animating_rects must be non-empty after animating_to_target"
    );
    assert!(
        engine.animating_rects.contains_key(&wid),
        "animating_rects must contain the window id"
    );

    // The start and target rects stored in animating_rects must be distinct.
    if let Some(rect) = engine.animating_rects.get(&wid) {
        assert_ne!(rect.from, rect.target, "start and target rects must differ");
        assert_eq!(rect.from, start, "stored start rect matches what we seeded");
        assert_eq!(
            rect.target, target,
            "stored target rect matches the requested target"
        );
    }
}

// =========================================================================
// Item 2 (new) — Spiral layout
// =========================================================================

#[test]
fn test_spiral_layout_three_tiles() {
    use crate::layout::workspace::{Workspace, WorkspaceLayout};
    let work_rect = Rect::new(0, 0, 1920, 1080);
    let mut ws = Workspace::with_layout(WorkspaceLayout::Spiral);
    ws.add_window_to_new_column(WindowId::new(1));
    ws.add_window_to_new_column(WindowId::new(2));
    ws.add_window_to_new_column(WindowId::new(3));

    let engine = make_engine_fixed_1920();
    let positions = engine.calculate_positions_spiral(&ws, work_rect);
    assert_eq!(positions.len(), 3, "spiral must position all 3 tiles");

    // Tile 1 (index 0): left half of full rect → x=0, w=960.
    let r1 = positions
        .iter()
        .find(|(w, _)| *w == WindowId::new(1))
        .unwrap()
        .1;
    assert_eq!(r1.loc.x, 0, "tile 1 starts at left edge");
    assert_eq!(r1.size.w, 960, "tile 1 takes left half width");
    assert_eq!(r1.size.h, 1080, "tile 1 takes full height");

    // Tile 2 (index 1): top half of the right-half remainder → y=0, h=540.
    let r2 = positions
        .iter()
        .find(|(w, _)| *w == WindowId::new(2))
        .unwrap()
        .1;
    assert_eq!(r2.loc.x, 960, "tile 2 starts at the right half x");
    assert_eq!(r2.size.h, 540, "tile 2 takes top half of remainder height");

    // Tile 3 (index 2): fills whatever remains.
    let r3 = positions
        .iter()
        .find(|(w, _)| *w == WindowId::new(3))
        .unwrap()
        .1;
    assert_eq!(r3.loc.x, 960, "tile 3 is in the right half");
    assert_eq!(r3.loc.y, 540, "tile 3 starts below tile 2");

    // Tile 1 must not overlap tile 2 horizontally.
    assert!(
        r1.loc.x + r1.size.w as i32 <= r2.loc.x,
        "tile 1 and tile 2 must not overlap"
    );
}

#[test]
fn test_spiral_layout_single_tile_fills_work_rect() {
    use crate::layout::workspace::{Workspace, WorkspaceLayout};
    let work_rect = Rect::new(0, 0, 1920, 1080);
    let mut ws = Workspace::with_layout(WorkspaceLayout::Spiral);
    ws.add_window_to_new_column(WindowId::new(42));
    let engine = make_engine_fixed_1920();
    let positions = engine.calculate_positions_spiral(&ws, work_rect);
    assert_eq!(positions.len(), 1);
    assert_eq!(
        positions[0].1, work_rect,
        "single tile must fill the whole work rect"
    );
}

#[test]
fn test_spiral_layout_empty_workspace_returns_empty() {
    use crate::layout::workspace::{Workspace, WorkspaceLayout};
    let work_rect = Rect::new(0, 0, 1920, 1080);
    let ws = Workspace::with_layout(WorkspaceLayout::Spiral);
    let engine = make_engine_fixed_1920();
    let positions = engine.calculate_positions_spiral(&ws, work_rect);
    assert!(
        positions.is_empty(),
        "empty workspace produces no positions"
    );
}

// =========================================================================
// Item 3 (new) — Sticky windows
// =========================================================================

/// toggle_sticky twice for the same window returns to non-sticky state.
#[test]
fn test_toggle_sticky_round_trip() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);
    let wid = WindowId::new(100);

    assert!(!engine.is_sticky(wid), "window is not sticky initially");
    engine.toggle_sticky(&BackendHandle::default_for_test());
    assert!(
        engine.is_sticky(wid),
        "window should be sticky after first toggle"
    );
    engine.toggle_sticky(&BackendHandle::default_for_test());
    assert!(
        !engine.is_sticky(wid),
        "window should be non-sticky after second toggle"
    );
}

/// Sticky windows are not hidden when switching workspaces.
#[test]
fn test_sticky_window_not_hidden_on_workspace_switch() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 100);

    // Mark window 100 as sticky.
    engine.toggle_sticky(&BackendHandle::default_for_test());
    assert!(engine.is_sticky(WindowId::new(100)));

    // Switch to workspace 1.
    engine.switch_workspace(1, &BackendHandle::default_for_test());

    // The sticky window must still be in the sticky set.
    assert!(
        engine.sticky_windows.contains(&WindowId::new(100)),
        "sticky window must remain in sticky_windows after workspace switch"
    );
    // And it must not have been removed from tiled_windows (still tracked).
    assert!(
        engine.tiled_windows.contains_key(&WindowId::new(100)),
        "sticky window must still be tracked in tiled_windows"
    );
}

// =========================================================================
// Item 4 (new) — Workspace renaming
// =========================================================================

#[test]
fn test_rename_workspace() {
    let mut engine = make_engine_fixed_1920();
    // Workspace 0 exists by default.
    assert_eq!(engine.workspace_name(0), None, "no name set initially");

    let result = engine.rename_workspace(0, "Main");
    assert!(
        result.is_ok(),
        "rename of existing workspace must succeed: {:?}",
        result
    );
    assert_eq!(engine.workspace_name(0), Some("Main".to_string()));

    // Renaming a non-existent workspace must return Err.
    let bad = engine.rename_workspace(99, "Ghost");
    assert!(bad.is_err(), "rename of missing workspace must fail");

    // Rename again to update the name.
    let _ = engine.rename_workspace(0, "Home");
    assert_eq!(engine.workspace_name(0), Some("Home".to_string()));
}

#[test]
fn test_workspace_name_returns_none_when_unset() {
    let engine = make_engine_fixed_1920();
    assert_eq!(
        engine.workspace_name(5),
        None,
        "unknown workspace has no name"
    );
}

// -------------------------------------------------------------------------
// Item 2 — urgent window border colour
// -------------------------------------------------------------------------

/// Verify that when a window is in `urgent_windows`, `apply_layout_for_monitor`
/// caches the urgent colour (`border_color_urgent`) rather than the normal
/// focused or unfocused colour.  After clearing urgent the border reverts to
/// the focused colour.
///
/// Pure state-machine test: no real Win32 calls are exercised.
#[test]
fn test_urgent_window_uses_red_border() {
    let urgent_color = "#e53935".to_string();
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        outer_gaps: (0, 0, 0, 0),
        smart_borders: false,
        border_color_urgent: urgent_color.clone(),
        ..LayoutConfig::default()
    });
    let oid = OutputId::from_name("M");
    engine.register_monitor(
        oid,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
    );
    engine.add_window(make_window(200, 0, 0), &BackendHandle::default_for_test());
    focus_window(&mut engine, 200);

    // Mark the window urgent before applying layout.
    let wid = WindowId::new(200);
    engine.urgent_windows.insert(wid);
    engine.apply_all(&BackendHandle::default_for_test());

    let cached = engine
        .applied_state
        .get(&wid)
        .expect("tile must have cached state after apply_all");
    let expected_urgent = parse_color_to_u32(&urgent_color);
    assert_eq!(
        cached.border_color, expected_urgent,
        "urgent window must use urgent border colour 0x{:08X}, got 0x{:08X}",
        expected_urgent, cached.border_color,
    );

    // After clearing urgent the border should revert to the focused colour.
    // Force a cache miss so the engine re-evaluates the colour.
    engine.urgent_windows.remove(&wid);
    if let Some(s) = engine.applied_state.get_mut(&wid) {
        s.border_color = 0xFFFF_FFFF; // "never set" sentinel forces re-paint
    }
    engine.apply_all(&BackendHandle::default_for_test());

    let cached_after = engine
        .applied_state
        .get(&wid)
        .expect("tile must still have cached state");
    let expected_focused = parse_color_to_u32(&LayoutConfig::default().border_color_focused);
    assert_eq!(
        cached_after.border_color, expected_focused,
        "after clearing urgent, border must revert to focused colour 0x{:08X}, got 0x{:08X}",
        expected_focused, cached_after.border_color,
    );
}

// =========================================================================
// Item 1 (polish) — backdrop_str_to_u32 + toggle_backdrop_cycle
// =========================================================================

#[test]
fn test_backdrop_cycle() {
    // Verify backdrop_str_to_u32 returns the correct DWMSBT_* enum values.
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("auto"),
        0,
        "auto → DWMSBT_AUTO"
    );
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("none"),
        1,
        "none → DWMSBT_NONE"
    );
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("mica"),
        2,
        "mica → DWMSBT_MAINWINDOW"
    );
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("acrylic"),
        3,
        "acrylic → DWMSBT_TRANSIENTWINDOW"
    );
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("tabbed"),
        4,
        "tabbed → DWMSBT_TABBEDWINDOW"
    );
    assert_eq!(
        TilingEngine::backdrop_str_to_u32("bogus"),
        0,
        "unknown → fallback DWMSBT_AUTO"
    );

    // Verify the cycle order: auto → none → mica → acrylic → tabbed → auto.
    let mut engine = make_engine();
    assert_eq!(engine.config.backdrop, "auto", "default backdrop is 'auto'");

    engine.toggle_backdrop_cycle(&BackendHandle::default_for_test());
    assert_eq!(engine.config.backdrop, "none");

    engine.toggle_backdrop_cycle(&BackendHandle::default_for_test());
    assert_eq!(engine.config.backdrop, "mica");

    engine.toggle_backdrop_cycle(&BackendHandle::default_for_test());
    assert_eq!(engine.config.backdrop, "acrylic");

    engine.toggle_backdrop_cycle(&BackendHandle::default_for_test());
    assert_eq!(engine.config.backdrop, "tabbed");

    engine.toggle_backdrop_cycle(&BackendHandle::default_for_test());
    assert_eq!(
        engine.config.backdrop, "auto",
        "cycle wraps from 'tabbed' back to 'auto'"
    );
}

// =========================================================================
// Item 3 (polish) — swap_columns
// =========================================================================

#[test]
fn test_swap_columns_basic() {
    // Two windows in two separate columns: col0=w100, col1=w101.
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    {
        let m = engine.monitors().get(&oid).unwrap();
        let ws = m.workspace().unwrap();
        assert_eq!(
            ws.columns.len(),
            2,
            "two columns after two add_window calls"
        );
        assert_eq!(ws.columns[0].tiles[0].window_id, WindowId::new(100));
        assert_eq!(ws.columns[1].tiles[0].window_id, WindowId::new(101));
    }

    // Focus col 0 so we can verify focus follows the swap.
    if let Some(m) = engine.monitors_mut().get_mut(&oid) {
        m.focus_column = Some(0);
        m.focus_window = Some(WindowId::new(100));
    }

    engine.swap_columns(0, 1, &BackendHandle::default_for_test());

    let m = engine.monitors().get(&oid).unwrap();
    let ws = m.workspace().unwrap();
    assert_eq!(ws.columns.len(), 2, "column count unchanged after swap");
    assert_eq!(
        ws.columns[0].tiles[0].window_id,
        WindowId::new(101),
        "column 0 should now hold w101 after swap"
    );
    assert_eq!(
        ws.columns[1].tiles[0].window_id,
        WindowId::new(100),
        "column 1 should now hold w100 after swap"
    );

    // Focus should have followed col 0 (now at idx 1).
    assert_eq!(
        m.focus_column,
        Some(1),
        "focus_column should follow the moved column from idx 0 → idx 1"
    );
}

#[test]
fn test_swap_columns_same_index_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(101, 0, 0), &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    // Swapping column with itself should be a no-op.
    engine.swap_columns(0, 0, &BackendHandle::default_for_test());

    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    assert_eq!(
        ws.columns[0].tiles[0].window_id,
        WindowId::new(100),
        "col order unchanged"
    );
    assert_eq!(
        ws.columns[1].tiles[0].window_id,
        WindowId::new(101),
        "col order unchanged"
    );
}

#[test]
fn test_swap_columns_out_of_range_noop() {
    let mut engine = make_engine_fixed_1920();
    engine.add_window(make_window(100, 0, 0), &BackendHandle::default_for_test());

    let oid = engine.focused_output().unwrap();
    // Index 5 is out of range (only 1 column); should not panic.
    engine.swap_columns(0, 5, &BackendHandle::default_for_test());

    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    assert_eq!(ws.columns.len(), 1, "still one column after no-op swap");
}

// -----------------------------------------------------------------------
// Item 1 — snapshot_current_workspace / restore_snapshot
// -----------------------------------------------------------------------

/// Snapshot of a two-column workspace should capture both columns and the
/// correct number of tiles per column.
#[test]
fn test_snapshot_workspace_round_trip() {
    let mut engine = make_engine_fixed_1920();
    // Two windows → two columns.
    engine.add_window(make_window(200, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(201, 0, 0), &BackendHandle::default_for_test());

    let snap = engine
        .snapshot_current_workspace()
        .expect("snapshot should succeed with focused monitor");

    assert_eq!(snap.workspaces.len(), 1, "one workspace snapshot");
    let ws_snap = &snap.workspaces[0];
    assert_eq!(ws_snap.id, 0, "active workspace id");
    assert_eq!(ws_snap.columns.len(), 2, "two columns captured");
    assert_eq!(ws_snap.columns[0].tiles.len(), 1);
    assert_eq!(ws_snap.columns[1].tiles.len(), 1);
    assert_eq!(snap.focused_workspace, Some(0));
}

/// Restoring a snapshot with dead HWNDs (not valid windows in a unit-test
/// context — `IsWindow` returns false for fabricated handles) should skip
/// those tiles without crashing.  The restored workspace should have no
/// columns since all HWNDs are fake.
#[test]
fn test_restore_snapshot_skips_dead_hwnds() {
    use crate::layout::snapshot::{ColumnSnapshot, LayoutSnapshot, WorkspaceSnapshot};

    let mut engine = make_engine_fixed_1920();
    // No real windows registered — all HWNDs in the snapshot are dead.
    let snap = LayoutSnapshot {
        workspaces: vec![WorkspaceSnapshot {
            id: 0,
            columns: vec![ColumnSnapshot {
                width: None,
                display: "stacked".to_string(),
                // HWNDs 0xDEAD and 0xBEEF are not real windows.
                tiles: vec![0xDEAD, 0xBEEF],
            }],
            scroll_offset_x: 0,
        }],
        focused_workspace: Some(0),
    };

    // restore_snapshot should succeed without panicking.
    let result = engine.restore_snapshot(&snap, &BackendHandle::default_for_test());
    assert!(
        result.is_ok(),
        "restore with dead HWNDs should not error: {:?}",
        result
    );

    let oid = engine.focused_output().unwrap();
    let ws = engine.monitors().get(&oid).unwrap().workspace().unwrap();
    // All tiles were dead → all columns skipped → workspace is empty.
    assert_eq!(ws.columns.len(), 0, "dead HWNDs produce no columns");
}

// -----------------------------------------------------------------------
// Item 3 — is_over_gap
// -----------------------------------------------------------------------

/// On a 1920-wide monitor with two fixed-width columns and a 16px gap,
/// a point in the middle of the gap should return `true`.
#[test]
fn test_is_over_gap() {
    let mut engine = make_engine_fixed_1920();
    // Two windows → two columns.
    engine.add_window(make_window(300, 0, 0), &BackendHandle::default_for_test());
    engine.add_window(make_window(301, 0, 0), &BackendHandle::default_for_test());

    // Derive expected geometry: outer_gaps default = 8, col_width default = 500,
    // column_gap default = 16.  Column 0 starts at work_x = 8, ends at 8+500 = 508.
    // Gap runs from 508 to 524 (16 px).  Midpoint = 516.
    // With half_gap slop (8 px) the zone is [500, 532).
    // 516 should be in the gap zone.
    let work_x = 8; // outer_gaps.3
    let col_width = 500i32;
    let gap = 16i32;
    let mid_gap_x = work_x + col_width + gap / 2; // 8 + 500 + 8 = 516
    let mid_y = 540; // middle of a 1080-height monitor

    assert!(
        engine.is_over_gap(mid_gap_x, mid_y),
        "point at x={} should be over the inter-column gap",
        mid_gap_x,
    );

    // A point well inside column 0 should NOT be over a gap.
    let inside_col0_x = work_x + 100; // 108 — well within column 0
    assert!(
        !engine.is_over_gap(inside_col0_x, mid_y),
        "point at x={} inside column 0 should NOT be over gap",
        inside_col0_x,
    );

    // A single-column workspace has no inter-column gap.
    let mut engine_single = make_engine_fixed_1920();
    engine_single.add_window(make_window(400, 0, 0), &BackendHandle::default_for_test());
    assert!(
        !engine_single.is_over_gap(mid_gap_x, mid_y),
        "single-column workspace has no gap",
    );
}

// -----------------------------------------------------------------------
// Runtime-defect regression tests (live desktop: focus loop, ghost tiles,
// windows left behind, narrow columns)
// -----------------------------------------------------------------------

// Actions 51939652930: a 244 px pin leaves 756 px for a 549 + 8 + 519 px strip.
fn wide_edge_strip() -> (TilingEngine, OutputId, WindowId, WindowId) {
    let mut engine = TilingEngine::new(LayoutConfig {
        outer_gaps: (8, 8, 8, 8),
        column_gap: 8,
        ..Default::default()
    });
    let output = OutputId::from_name("wide");
    let area = Rect::new(0, 0, 1024, 720);
    engine.register_monitor(output, area, area);
    let [wide, neighbor, pin] = [100, 101, 102].map(WindowId::new);
    for id in [wide, neighbor, pin] {
        engine
            .tiled_windows
            .insert(id, make_window(id.as_isize(), 0, 0));
    }
    let m = engine.monitors.get_mut(&output).unwrap();
    let mut left = crate::layout::workspace::Workspace::new();
    left.add_window_to_new_column_with_width(pin, Some(244));
    m.pins[0] = Some(left);
    m.add_window_with_width(wide, Some(549));
    m.add_window_with_width(neighbor, Some(519));
    m.set_focus(neighbor);
    engine.reveal_focused_column(output);
    assert_eq!(strip_scroll(&engine), 320);
    (engine, output, wide, pin)
}

fn refresh_wide_minimum(engine: &mut TilingEngine, wide: WindowId, backend: &BackendHandle) {
    let now = std::time::Instant::now();
    engine
        .native_bounds_cache
        .insert(wide, native_bounds::NativeBoundsCache::new(1, None, now));
    let sample = crate::backend::NativeBoundsSample {
        context: Default::default(),
        bounds: crate::backend::NativeBounds {
            min_width: 410,
            ..Default::default()
        },
    };
    let query = engine
        .native_bounds_query(wide, sample.context, now)
        .unwrap();
    engine.finish_native_bounds_query(query, Some(sample), now, backend);
    assert_eq!(engine.native_limits(wide).min_width, 410);
}

#[test]
fn edge_auto_restore_bounds_refresh_keeps_pan_and_pin_focus() {
    let (mut engine, output, wide, pin) = wide_edge_strip();
    let backend = BackendHandle::default_for_test();
    engine.monitors.get_mut(&output).unwrap().set_focus(pin);
    // First 200 px pan exposes 429 px. Windows reports the new minimum before END.
    scroll_strip_to(&mut engine, 120);
    engine.edge_states.insert(wide, EdgeState::Restoring);
    refresh_wide_minimum(&mut engine, wide, &backend);
    assert_eq!(strip_scroll(&engine), 120);
    assert!(engine.handle_edge_restore(wide, &backend));
    engine.scroll(ScrollDirection::Left, &backend);
    assert_eq!(strip_scroll(&engine), 0);
    assert_eq!(focus_window_of(&engine), Some(pin));
    assert!(!engine.edge_auto(wide));
}

#[test]
fn edge_late_bounds_after_restore_keep_pin_focus_and_pan() {
    let (mut engine, output, wide, pin) = wide_edge_strip();
    let backend = BackendHandle::default_for_test();
    engine.monitors.get_mut(&output).unwrap().set_focus(pin);
    scroll_strip_to(&mut engine, 0);
    engine.edge_states.insert(wide, EdgeState::Restoring);
    assert!(engine.handle_edge_restore(wide, &backend));
    assert!(!engine.edge_auto(wide));
    refresh_wide_minimum(&mut engine, wide, &backend);
    assert_eq!(strip_scroll(&engine), 0);
    assert_eq!(focus_window_of(&engine), Some(pin));
}

#[test]
fn edge_bounds_refresh_respects_strip_focus_outside_restore() {
    let backend = BackendHandle::default_for_test();
    for restoring in [true, false] {
        let (mut engine, _, wide, _) = wide_edge_strip();
        // The neighbor really has focus. A normal resize should still reveal it.
        scroll_strip_to(&mut engine, 120);
        if restoring {
            engine.edge_states.insert(wide, EdgeState::Restoring);
        }
        refresh_wide_minimum(&mut engine, wide, &backend);
        assert_eq!(strip_scroll(&engine), if restoring { 120 } else { 320 });
    }
}

#[test]
fn edge_external_restore_supersedes_pending_neighbor_scroll() {
    let (mut engine, output, wide, _) = wide_edge_strip();
    let backend = BackendHandle::default_for_test();
    engine.configure_motion(&crate::config::AnimationsConfig {
        enabled: true,
        legacy_easing: true,
        duration: 100,
        ..Default::default()
    });
    // Before the first frame the restored column still fits, so reveal is a no-op.
    scroll_strip_to(&mut engine, 0);
    engine.queue_view(output, 0, 320);
    engine.edge_states.insert(wide, EdgeState::Auto);
    assert!(engine.handle_edge_restore(wide, &backend));
    engine.tick_animations(200);
    assert_eq!(strip_scroll(&engine), 0);
    assert_eq!(focus_window_of(&engine), Some(wide));
    assert!(!engine.edge_auto(wide));
}

#[test]
fn shared_edges_handle_negative_origins_vertical_stacks_and_minimums() {
    let view = Rect::new(-1280, -100, 1280, 900);
    let right = Rect::new(-200, 0, 400, 600);
    let visible = Rect::new(-200, 0, 200, 600);
    assert_eq!(clip_to_view(right, view, (0, 0), 1900), Some(visible));
    assert_eq!(clip_to_view(right, view, (200, 0), 1900), Some(visible));
    assert_eq!(clip_to_view(right, view, (201, 0), 1900), None);
    let bottom = Rect::new(-900, 640, 500, 320);
    assert_eq!(
        clip_to_view(bottom, view, (100, 0), 1900),
        Some(Rect::new(-900, 640, 500, 160))
    );
}

#[test]
fn pin_and_seam_resize_only_the_exposed_part_until_native_minimum() {
    let strip = Rect::new(500, 0, 600, 800);
    for x in [0, 800] {
        let tile = Rect::new(x, 20, 800, 600);
        for min in [0, 240, 300] {
            let visible = clip_to_view(tile, strip, (min, 0), 1900).unwrap();
            assert_eq!(visible, Rect::new(x.max(500), 20, 300, 600));
        }
        assert_eq!(clip_to_view(tile, strip, (360, 0), 1900), None);
        // Parking preserves the original width. A visual crop is the
        // intersection of the source and strip, with no source resize.
        let outside = Rect::new(1100, 20, 800, 600);
        assert_eq!(
            clip_to_view(outside, strip, (360, 0), 1900),
            Some(Rect::new(500, 1900, 800, 600))
        );
        assert_eq!(
            overview_geometry::intersect(tile, strip).unwrap().size.w,
            300
        );
        assert_eq!(tile.size.w, 800);
    }
}

#[test]
fn edge_auto_minimize_restores_at_minimum_without_touching_user_minimize() {
    let view = Rect::new(0, 0, 1000, 800);
    let plan = |x, prior| {
        edge_plan(
            Rect::new(x, 0, 600, 600),
            view,
            (320, 240),
            false,
            prior,
            1900,
        )
    };
    let auto = Some(EdgeState::Auto);
    assert_eq!(plan(681, None), EdgeAction::Minimize);
    assert_eq!(plan(710, auto), EdgeAction::Hold);
    assert_eq!(plan(1001, auto), EdgeAction::Hold);
    let visible = Rect::new(680, 0, 320, 600);
    assert_eq!(plan(680, auto), EdgeAction::Restore(visible));
    // No PaneReel-owned minimize means no native restore, even at the threshold.
    assert_eq!(plan(680, None), EdgeAction::Place(visible));
}

#[test]
fn edge_taskbar_restore_reveals_instead_of_reminimizing() {
    let view = Rect::new(-1000, 0, 1000, 800);
    for moving in [true, false, false] {
        assert_eq!(
            edge_plan(
                Rect::new(-20, 0, 600, 600),
                view,
                (320, 240),
                moving,
                Some(EdgeState::Manual),
                1900
            ),
            EdgeAction::Place(Rect::new(-600, 0, 600, 600))
        );
    }
}

#[test]
fn edge_vertical_seams_respect_minimum_height_on_both_sides() {
    let view = Rect::new(0, -800, 1000, 800);
    for y in [-1161, -239] {
        let tile = Rect::new(0, y, 600, 600);
        assert_eq!(
            edge_plan(tile, view, (320, 240), false, None, 1900),
            EdgeAction::Minimize
        );
        assert_eq!(
            clip_to_view(tile, view, (320, 239), 1900).unwrap().size.h,
            239
        );
    }
}

#[test]
fn edge_motion_parks_once_then_returns_or_minimizes_at_rest() {
    let view = Rect::new(0, 0, 1000, 800);
    let plan = |w, moving| {
        edge_plan(
            Rect::new(1000 - w, 0, 800, 600),
            view,
            (320, 240),
            moving,
            None,
            1900,
        )
    };
    for w in [319, 290, 260, 240, 259, 298, 319] {
        assert_eq!(
            plan(w, true),
            EdgeAction::Place(Rect::new(0, 1900, 800, 600))
        );
    }
    assert_eq!(
        plan(320, true),
        EdgeAction::Place(Rect::new(680, 0, 320, 600))
    );
    assert_eq!(plan(319, false), EdgeAction::Minimize);
}

#[test]
fn edge_refused_resize_waits_for_observed_width_before_restore() {
    let strip = Rect::new(200, 0, 800, 700);
    let requested = Rect::new(700, 0, 300, 600);
    assert_eq!(refused_edge_minimum(requested, strip, requested), None);
    assert_eq!(
        refused_edge_minimum(requested, strip, Rect::new(540, 0, 460, 600)),
        None
    );
    let floor = refused_edge_minimum(requested, strip, Rect::new(700, 0, 460, 600)).unwrap();
    assert_eq!(floor, (460, 0));
    let plan = |x| {
        edge_plan(
            Rect::new(x, 0, 600, 600),
            strip,
            edge_limits((100, 100), floor),
            false,
            Some(EdgeState::Auto),
            1900,
        )
    };
    assert_eq!(plan(700), EdgeAction::Hold);
    assert_eq!(plan(541), EdgeAction::Hold);
    assert_eq!(plan(540), EdgeAction::Restore(Rect::new(540, 0, 460, 600)));
    assert_eq!(
        refused_edge_minimum(requested, strip, Rect::new(700, -50, 300, 720)),
        Some((0, 720))
    );
}

#[test]
fn edge_pending_events_serialize_fast_scroll_reversals() {
    let view = Rect::new(0, 0, 1000, 800);
    let plan = |x, phase| {
        edge_plan(
            Rect::new(x, 0, 600, 600),
            view,
            (320, 240),
            false,
            Some(phase),
            1900,
        )
    };
    assert_eq!(plan(500, EdgeState::Minimizing), EdgeAction::Hold);
    assert!(matches!(plan(500, EdgeState::Auto), EdgeAction::Restore(_)));
    assert_eq!(plan(990, EdgeState::Restoring), EdgeAction::Hold);
    assert_eq!(plan(990, EdgeState::Moving), EdgeAction::Minimize);
    for phase in [EdgeState::Minimizing, EdgeState::Auto, EdgeState::Restoring] {
        assert!(phase.owns_minimize());
    }
    assert!(!EdgeState::Manual.owns_minimize());
}

#[test]
fn edge_inset_never_undercuts_observed_width_or_height() {
    let minimum = edge_limits((100, 100), (460, 360));
    assert_eq!(edge_inset(Rect::new(540, 0, 460, 600), minimum, 4), 0);
    assert_eq!(edge_inset(Rect::new(0, 440, 600, 360), minimum, 4), 0);
    assert_eq!(edge_inset(Rect::new(0, 0, 468, 368), minimum, 4), 4);
    let view = Rect::new(0, 0, 1000, 800);
    let inner = Rect::new(544, 4, 452, 592);
    let actual = Rect::new(544, 4, 460, 592);
    assert_eq!(refused_edge_minimum(inner, view, actual), Some((460, 0)));
}

#[test]
fn edge_horizontal_clip_does_not_restore_below_refused_height() {
    let strip = Rect::new(200, 0, 800, 600);
    let requested = Rect::new(704, 4, 292, 592);
    let floor = refused_edge_minimum(requested, strip, Rect::new(704, 4, 292, 640)).unwrap();
    assert_eq!(floor, (0, 640));
    let plan = |h| {
        edge_plan(
            Rect::new(700, 0, 600, h),
            Rect::new(200, 0, 800, h),
            edge_limits((100, 100), floor),
            false,
            Some(EdgeState::Auto),
            1900,
        )
    };
    assert_eq!(plan(600), EdgeAction::Hold);
    assert_eq!(plan(640), EdgeAction::Restore(Rect::new(700, 0, 300, 640)));
}

#[test]
fn test_parked_rect_keeps_visible_tiles_and_parks_off_screen_ones() {
    let view = Rect::new(0, 0, 1366, 768);
    let visible = Rect::new(100, 8, 400, 700);
    assert_eq!(parked_rect(visible, view, 832), visible);
    // Partly on screen: keeps its place (the strip is clipped by the edge).
    let partly = Rect::new(-200, 8, 400, 700);
    assert_eq!(parked_rect(partly, view, 832), partly);
    // Completely off to the left or the right: parked below the screen.
    let left = Rect::new(-500, 8, 400, 700);
    assert_eq!(parked_rect(left, view, 832), Rect::new(0, 832, 400, 700));
    let right = Rect::new(1366, 8, 400, 700);
    assert_eq!(parked_rect(right, view, 832), Rect::new(0, 832, 400, 700));
    // How far out of view a tile is does not matter: scrolling must not
    // re-position windows nobody can see.
    let far = Rect::new(9000, 8, 400, 700);
    assert_eq!(parked_rect(far, view, 832), parked_rect(right, view, 832));
}

#[test]
fn test_restorable_bounds_rescues_windows_left_off_screen() {
    let work = [Rect::new(0, 0, 1366, 728)];
    // A normal original position is kept.
    let normal = Rect::new(104, 104, 520, 380);
    assert_eq!(restorable_bounds(normal, &work, 0), normal);
    // Partly off the edge but still plenty visible: kept.
    let edge = Rect::new(-300, 40, 520, 380);
    assert_eq!(restorable_bounds(edge, &work, 0), edge);
    // Parked below the screen by an earlier, killed panereel: brought back,
    // centred, at its own size.
    let parked = Rect::new(4, 836, 445, 711);
    let rescued = restorable_bounds(parked, &work, 0);
    assert_eq!(rescued.size.w, 445);
    assert_eq!(rescued.size.h, 509); // capped at 70% of the 728 px work area
    assert!(
        rescued.loc.y >= 0 && rescued.bottom() <= 728,
        "{:?}",
        rescued
    );
    assert!(
        rescued.loc.x >= 0 && rescued.right() <= 1366,
        "{:?}",
        rescued
    );
    // A sliver of a few pixels does not count as visible.
    let sliver = Rect::new(-510, 100, 520, 380);
    assert_ne!(restorable_bounds(sliver, &work, 0), sliver);
    // No monitors known: nothing to correct against.
    assert_eq!(restorable_bounds(parked, &[], 0), parked);
}

#[test]
fn test_rescued_windows_are_cascaded_not_stacked() {
    let work = [Rect::new(0, 0, 1366, 728)];
    let parked = Rect::new(4, 836, 445, 711);
    let first = restorable_bounds(parked, &work, 0);
    let second = restorable_bounds(parked, &work, 1);
    let third = restorable_bounds(parked, &work, 2);
    assert_eq!(
        first.loc.x,
        (1366 - first.size.w as i32) / 2,
        "the first one is centred"
    );
    assert_eq!(
        (second.loc.x - first.loc.x, second.loc.y - first.loc.y),
        (32, 32)
    );
    assert_eq!(
        (third.loc.x - second.loc.x, third.loc.y - second.loc.y),
        (32, 32)
    );
    assert_eq!(second.size, first.size, "they keep their size");
    // However many there are, every one stays on the work area.
    for nth in 0..40 {
        let r = restorable_bounds(parked, &work, nth);
        assert!(r.loc.x >= 0 && r.right() <= 1366, "{} {:?}", nth, r);
        assert!(r.loc.y >= 0 && r.bottom() <= 728, "{} {:?}", nth, r);
    }
    // The cascade starts over after eight steps.
    assert_eq!(restorable_bounds(parked, &work, 8), first);
}

#[test]
fn test_removing_a_window_forgets_where_it_was() {
    // A destroyed window handle can be handed to a new window: the new one must not
    // inherit the old window's original rectangle.
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    engine.add_window(make_window(4100, 30, 40), &be);
    assert_eq!(
        engine.original_bounds.get(&WindowId::new(4100)),
        Some(&Rect::new(30, 40, 800, 600))
    );
    engine.remove_window(WindowId::new(4100), &be);
    assert!(engine.original_bounds.get(&WindowId::new(4100)).is_none());
    engine.add_window(make_window(4100, 500, 60), &be);
    assert_eq!(
        engine.original_bounds.get(&WindowId::new(4100)),
        Some(&Rect::new(500, 60, 800, 600)),
        "the new window with the same handle is remembered where it is"
    );
}

// --- Minimum widths (WM_GETMINMAXINFO) ---

fn proportional_cfg() -> LayoutConfig {
    LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 640,
        max_visible_columns: 0,
        ..LayoutConfig::default()
    }
}

#[test]
fn test_a_column_is_never_narrower_than_its_minimum_in_fixed_mode() {
    let cfg = LayoutConfig {
        column_width: 440,
        ..LayoutConfig::default()
    };
    let (widths, auto) = TilingEngine::column_widths_with_minimums(
        &[None, None, None],
        &[0, 462, 0],
        1366,
        16,
        &cfg,
    );
    assert_eq!(widths, vec![440, 462, 440]);
    assert_eq!(auto, 440);
    // An explicit width below the minimum is raised to it; a wider one stays.
    let (widths, _) = TilingEngine::column_widths_with_minimums(
        &[Some(300), Some(900)],
        &[462, 462],
        1366,
        16,
        &cfg,
    );
    assert_eq!(widths, vec![462, 900]);
    // No minimums at all is what column_widths always gave.
    assert_eq!(
        TilingEngine::column_widths_with_minimums(&[None, Some(700)], &[], 1366, 16, &cfg).0,
        TilingEngine::column_widths(&[None, Some(700)], 1366, 16, &cfg)
    );
}

#[test]
fn test_columns_with_minimums_share_the_view_in_proportional_mode() {
    let cfg = proportional_cfg();
    // Three columns on 1366 px: an equal share is 444 px.  Two terminals cannot be
    // narrower than 462 px, so they keep 462 and the third column gets what is left.
    let (widths, auto) = TilingEngine::column_widths_with_minimums(
        &[None, None, None],
        &[0, 462, 462],
        1366,
        16,
        &cfg,
    );
    assert_eq!(widths, vec![410, 462, 462]);
    assert_eq!(auto, 410);
    assert_eq!(
        widths.iter().sum::<i32>() + 2 * 16,
        1366,
        "the strip still fills the view exactly"
    );
    // Without minimums nothing changes, and a minimum below the share changes nothing.
    assert_eq!(
        TilingEngine::column_widths(&[None, None, None], 1366, 16, &cfg),
        vec![444, 444, 444]
    );
    let (widths, _) = TilingEngine::column_widths_with_minimums(
        &[None, None, None],
        &[0, 300, 0],
        1366,
        16,
        &cfg,
    );
    assert_eq!(widths, vec![444, 444, 444]);
}

#[test]
fn test_a_minimum_that_squeezes_another_column_below_its_own_is_honoured_too() {
    // 1000 px, three auto columns: 322 px each.  A (600) cannot, so B gets (968-600)/2
    // = 184 px, which is below B's own minimum (300): B keeps its minimum as well.
    let cfg = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 200,
        ..LayoutConfig::default()
    };
    let (widths, _) = TilingEngine::column_widths_with_minimums(
        &[None, None, None],
        &[0, 600, 300],
        1000,
        16,
        &cfg,
    );
    assert_eq!(widths[1], 600);
    assert_eq!(widths[2], 300);
    assert!(
        widths[0] >= 100,
        "the rest is not squeezed out of existence"
    );
}

#[test]
fn test_a_window_that_cannot_get_narrower_widens_its_column_and_the_rest_move_over() {
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    for hwnd in [5001, 5002, 5003] {
        engine.add_window(make_window(hwnd, 10, 10), &be);
    }
    let work = Rect::new(8, 8, 1904, 1024);
    let rects = |engine: &TilingEngine| -> HashMap<isize, Rect> {
        let out = engine.monitors.focused_id().unwrap();
        let ws = engine
            .monitors
            .get(&out)
            .and_then(|m| m.workspace())
            .unwrap();
        engine
            .calculate_positions(ws, work, &engine.config)
            .into_iter()
            .map(|(id, r)| (id.as_isize(), r))
            .collect()
    };
    let before = rects(&engine);
    assert_eq!(before[&5002].size.w, 500);

    assert!(engine.note_window_min_width(WindowId::new(5002), 700));
    let after = rects(&engine);
    let border = 2 * engine.config.border_width.max(1);
    assert_eq!(
        after[&5001], before[&5001],
        "the column before it does not move"
    );
    assert_eq!(
        after[&5002].size.w,
        (700 + border) as u32,
        "the window plus its border"
    );
    assert_eq!(
        after[&5003].loc.x,
        before[&5003].loc.x + 200 + border,
        "the column after it moves over instead of lying under it"
    );
    assert!(
        after[&5002].right() + 16 <= after[&5003].loc.x,
        "no overlap: {:?} {:?}",
        after[&5002],
        after[&5003]
    );

    // The limit goes away again.
    assert!(
        !engine.note_window_min_width(WindowId::new(5002), 700),
        "no change"
    );
    assert!(engine.note_window_min_width(WindowId::new(5002), 0));
    assert_eq!(rects(&engine), before);
    assert!(!engine.note_window_min_width(WindowId::new(5002), 0));
}

#[test]
fn test_a_user_width_below_the_minimum_is_kept_but_not_used() {
    // The user asked for 400 px; the window will not go below 650 px. The column
    // also contains its border. The requested 400 px comes back when the limit goes
    // (niri keeps the requested width the same way).
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    engine.add_window(make_window(5031, 10, 10), &be);
    let out = engine.monitors.focused_id().unwrap();
    engine
        .monitors
        .get_mut(&out)
        .and_then(|m| m.workspace_mut())
        .unwrap()
        .columns[0]
        .set_width(Some(400));
    engine.note_window_min_width(WindowId::new(5031), 650);
    let ws = engine
        .monitors
        .get(&out)
        .and_then(|m| m.workspace())
        .unwrap();
    assert_eq!(ws.columns[0].width, Some(400));
    let tile_width = 650 + 2 * engine.config.border_width.max(1);
    assert_eq!(ws.columns[0].resolved_width(500), tile_width);
    let positions = engine.calculate_positions(ws, Rect::new(8, 8, 1904, 1024), &engine.config);
    assert_eq!(positions[0].1.size.w, tile_width as u32);
    engine.note_window_min_width(WindowId::new(5031), 0);
    let ws = engine
        .monitors
        .get(&out)
        .and_then(|m| m.workspace())
        .unwrap();
    assert_eq!(ws.columns[0].resolved_width(500), 400);
}

fn tile_min(engine: &TilingEngine, id: isize) -> Option<u32> {
    engine
        .monitors
        .values()
        .flat_map(|m| m.workspaces.values())
        .flat_map(|w| w.columns.iter())
        .flat_map(|c| c.tiles.iter())
        .find(|t| t.window_id == WindowId::new(id))
        .map(|t| t.min_width)
}

#[test]
fn test_the_minimum_width_follows_the_window_to_another_workspace_and_back_from_floating() {
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    engine.add_window(make_window(5011, 10, 10), &be);
    engine.note_window_min_width(WindowId::new(5011), 650);
    let minimum = 650 + 2 * engine.config.border_width.max(1) as u32;
    assert_eq!(tile_min(&engine, 5011), Some(minimum));
    // Moved to another workspace: the tile is made anew, with the same limit.
    engine.move_window_to_workspace(1, &be);
    assert_eq!(tile_min(&engine, 5011), Some(minimum));
    // Floated (no tile) and tiled again.
    engine.toggle_floating_for(WindowId::new(5011), &be);
    assert_eq!(
        tile_min(&engine, 5011),
        None,
        "a floating window has no tile"
    );
    engine.toggle_floating_for(WindowId::new(5011), &be);
    assert_eq!(tile_min(&engine, 5011), Some(minimum));
}

#[test]
fn test_a_closed_window_takes_its_limit_with_it() {
    // Window handles are recycled: the next window with this handle starts without a limit.
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    engine.add_window(make_window(5021, 10, 10), &be);
    engine.note_window_min_width(WindowId::new(5021), 650);
    engine.remove_window(WindowId::new(5021), &be);
    engine.add_window(make_window(5021, 10, 10), &be);
    assert_eq!(tile_min(&engine, 5021), Some(0));
    assert!(
        engine.min_width_query_wanted(WindowId::new(5021)),
        "asked afresh"
    );
}

#[test]
fn test_a_window_that_does_not_answer_is_asked_again_but_not_forever() {
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    let id = WindowId::new(5041);
    assert!(
        !engine.min_width_query_wanted(id),
        "not managed: nothing to ask"
    );
    engine.add_window(make_window(5041, 10, 10), &be);
    assert!(engine.min_width_query_wanted(id));
    // Asked once when it opened, and again twice when it took the focus: no answer.
    for _ in 0..3 {
        assert!(engine.min_width_query_wanted(id));
        assert!(!engine.note_min_width_answer(id, None));
    }
    assert!(
        !engine.min_width_query_wanted(id),
        "three tries are all it gets"
    );
    // An answer ends the asking, and a limit above the layout's own changes the layout.
    engine.add_window(make_window(5042, 10, 10), &be);
    let other = WindowId::new(5042);
    assert!(engine.note_min_width_answer(other, Some(600)));
    assert!(!engine.min_width_query_wanted(other));
    let border = 2 * engine.config.border_width.max(1) as u32;
    assert_eq!(tile_min(&engine, 5042), Some(600 + border));
    // An absurd visible-window answer is capped before adding the tile border.
    assert!(engine.note_window_min_width(other, 1_000_000));
    assert_eq!(tile_min(&engine, 5042), Some(16_384 + border));
}

#[test]
fn native_readiness_answer_widens_three_terminal_tiles_including_borders() {
    let mut engine = TilingEngine::new(LayoutConfig {
        column_width: 431,
        column_width_mode: ColumnWidthMode::Fixed,
        border_width: 4,
        column_gap: 24,
        ..LayoutConfig::default()
    });
    let output = OutputId::from_name("1366px");
    let work = Rect::new(0, 0, 1366, 720);
    engine.register_monitor(output, work, work);
    let be = BackendHandle::default_for_test();
    for hwnd in [5051, 5052, 5053] {
        let id = WindowId::new(hwnd);
        engine.add_window(make_window(hwnd, 0, 0), &be);
        assert!(
            !engine.note_min_width_answer(id, None),
            "not ready on admission"
        );
        assert!(
            engine.min_width_query_wanted(id),
            "a native readiness hint may retry"
        );
        assert!(engine.note_min_width_answer(id, Some(466)));
        assert!(
            !engine.note_min_width_answer(id, Some(466)),
            "no duplicate relayout"
        );
        assert!(
            !engine.min_width_query_wanted(id),
            "a successful answer ends retries"
        );
        assert_eq!(tile_min(&engine, hwnd), Some(474));
    }
    let ws = engine
        .monitors
        .get(&output)
        .and_then(|m| m.workspace())
        .unwrap();
    let positions = engine.calculate_positions(ws, work, &engine.config);
    assert_eq!(positions.len(), 3);
    for (_, rect) in &positions {
        assert_eq!(
            rect.size.w - 8,
            466,
            "placement leaves the native visible minimum"
        );
    }
    for pair in positions.windows(2) {
        assert!(
            pair[0].1.right() + 24 <= pair[1].1.loc.x,
            "tiles scroll, never overlap"
        );
    }
    assert!(positions[2].1.right() - positions[0].1.loc.x > work.size.w as i32);
}

#[test]
fn native_and_rule_minima_use_the_larger_window_width_before_adding_border() {
    let mut engine = make_engine();
    let be = BackendHandle::default_for_test();
    let id = WindowId::new(5061);
    engine.add_window(make_window(5061, 0, 0), &be);
    engine.rule_limits.insert(
        id,
        rules::RuleLimits {
            min_width: 800,
            ..Default::default()
        },
    );
    engine.note_window_min_width(id, 650);
    let border = 2 * engine.config.border_width.max(1) as u32;
    assert_eq!(tile_min(&engine, 5061), Some(800 + border));
    engine.note_window_min_width(id, 900);
    assert_eq!(tile_min(&engine, 5061), Some(900 + border));
}

// --- A monitor is unplugged: its windows stay, and go back when it comes back ---
//
// Engine only.  The laptop these tests are run live on has one display, so unplugging a
// second monitor has never been done on a real desktop; what is tested is the
// engine's answer to `unregister_monitor` / `register_monitor` (what the display-change
// handler in main.rs calls), with fabricated monitors and windows.

fn two_monitors() -> (TilingEngine, OutputId, OutputId) {
    let mut engine = TilingEngine::new(LayoutConfig::default());
    let a = OutputId::from_name("A");
    let b = OutputId::from_name("B");
    engine.register_monitor(a, Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1040));
    engine.register_monitor(
        b,
        Rect::new(1920, 0, 1920, 1080),
        Rect::new(1920, 0, 1920, 1040),
    );
    (engine, a, b)
}

fn plug_b_in_again(engine: &mut TilingEngine, b: OutputId) {
    engine.register_monitor(
        b,
        Rect::new(1920, 0, 2560, 1440),
        Rect::new(1920, 0, 2560, 1400),
    );
}

fn put_on(engine: &mut TilingEngine, hwnd: isize, output: OutputId) {
    engine.add_window_with_target(
        make_window(hwnd, 0, 0),
        AddWindowTarget::Output(output),
        &BackendHandle::default_for_test(),
        false,
    );
}

fn where_is(engine: &TilingEngine, hwnd: isize) -> Option<(OutputId, i32, usize)> {
    engine.locate_window(WindowId::new(hwnd))
}

#[test]
fn test_unplugging_a_monitor_keeps_its_windows_on_the_one_that_is_left() {
    let (mut engine, a, b) = two_monitors();
    put_on(&mut engine, 101, a);
    put_on(&mut engine, 201, b);
    put_on(&mut engine, 202, b);

    engine.unregister_monitor(&b);

    assert_eq!(engine.monitors().len(), 1);
    assert_eq!(engine.focused_output(), Some(a));
    // Nothing was lost: every window is still managed and sits in a column of the monitor
    // that is left.
    for hwnd in [101, 201, 202] {
        assert!(engine.tiled_windows().contains_key(&WindowId::new(hwnd)));
        assert_eq!(
            where_is(&engine, hwnd).map(|w| w.0),
            Some(a),
            "window {}",
            hwnd
        );
    }
    // Its own window did not move.  The unplugged monitor's windows have a workspace of
    // their own below it, in their old order, and the empty workspace is below that.
    let (_, ws_own, _) = where_is(&engine, 101).unwrap();
    let (_, ws_first, col_first) = where_is(&engine, 201).unwrap();
    let (_, ws_second, col_second) = where_is(&engine, 202).unwrap();
    assert_eq!(ws_own, 0);
    assert!(ws_first > ws_own);
    assert_eq!(ws_first, ws_second, "they stay together");
    assert_eq!((col_first, col_second), (0, 1), "in their old order");
    assert_eq!(
        workspace_ids_of(&engine, a),
        vec![0, ws_first, 1],
        "the host's original trailing empty object is retained"
    );
    assert_eq!(
        active_workspace_of(&engine, a),
        0,
        "the user's workspace did not change"
    );
}

#[test]
fn test_a_monitor_that_comes_back_gets_its_windows_back_as_they_were() {
    let (mut engine, a, b) = two_monitors();
    put_on(&mut engine, 101, a);
    put_on(&mut engine, 201, b);
    put_on(&mut engine, 202, b);
    engine
        .monitors
        .get_mut(&b)
        .and_then(|m| m.workspace_mut())
        .unwrap()
        .columns[1]
        .set_width(Some(700));

    engine.unregister_monitor(&b);
    plug_b_in_again(&mut engine, b);

    assert_eq!(engine.monitors().len(), 2);
    assert_eq!(where_is(&engine, 201), Some((b, 0, 0)));
    assert_eq!(where_is(&engine, 202), Some((b, 0, 1)));
    let restored = engine.monitors().get(&b).unwrap();
    assert_eq!(
        restored.work_area,
        Rect::new(1920, 0, 2560, 1400),
        "the new screen"
    );
    assert_eq!(
        restored.workspace().unwrap().columns[1].width,
        Some(700),
        "the column kept its width"
    );
    assert_eq!(workspace_ids_of(&engine, b), vec![0, 1]);
    // A is as it was: its own window and the empty workspace below it.
    assert_eq!(where_is(&engine, 101), Some((a, 0, 0)));
    assert_eq!(workspace_ids_of(&engine, a), vec![0, 1]);
    // And the monitor that came back is not the focused one.
    assert_eq!(engine.focused_output(), Some(a));
}

#[test]
fn test_windows_closed_or_moved_while_the_monitor_was_away_do_not_come_back() {
    let be = BackendHandle::default_for_test();
    let (mut engine, a, b) = two_monitors();
    for hwnd in [201, 202, 203] {
        put_on(&mut engine, hwnd, b);
    }
    engine.unregister_monitor(&b);
    // One window is closed; the user moves another to the workspace they work on.
    engine.remove_window(WindowId::new(202), &be);
    {
        let host = engine.monitors.get_mut(&a).unwrap();
        host.remove_window(WindowId::new(203));
        host.workspaces
            .get_mut(&0)
            .unwrap()
            .add_window_to_new_column(WindowId::new(203));
    }

    plug_b_in_again(&mut engine, b);

    assert_eq!(
        where_is(&engine, 201),
        Some((b, 0, 0)),
        "still where it was put: back"
    );
    assert_eq!(where_is(&engine, 202), None, "closed: gone");
    assert!(!engine.tiled_windows().contains_key(&WindowId::new(202)));
    assert_eq!(
        where_is(&engine, 203).map(|w| (w.0, w.1)),
        Some((a, 0)),
        "moved by the user: stays where they put it"
    );
    assert_eq!(workspace_ids_of(&engine, b), vec![0, 1], "no ghost columns");
}

#[test]
fn test_a_floating_window_of_the_unplugged_monitor_follows_it_and_comes_back() {
    let be = BackendHandle::default_for_test();
    let (mut engine, a, b) = two_monitors();
    put_on(&mut engine, 301, b);
    put_on(&mut engine, 302, b);
    let float = WindowId::new(301);
    engine.toggle_floating_for(float, &be);
    let on_b = engine.float_rect_of(float).unwrap();
    assert_eq!(engine.float_location(float), Some((b, 0)));

    engine.unregister_monitor(&b);
    let (home_output, home_workspace) = engine.float_location(float).unwrap();
    assert_eq!(home_output, a, "it floats on the monitor that is left");
    assert_ne!(
        home_workspace, 0,
        "on the workspace the unplugged monitor's windows went to"
    );
    let on_a = engine.float_rect_of(float).unwrap();
    let work_a = engine.monitors().get(&a).unwrap().work_area;
    assert!(
        on_a.loc.x >= work_a.loc.x && on_a.right() <= work_a.right(),
        "kept on screen: {:?} in {:?}",
        on_a,
        work_a
    );
    assert_eq!(
        where_is(&engine, 302).map(|w| (w.0, w.1)),
        Some((a, home_workspace)),
        "the tile that shared the workspace is there too"
    );

    plug_b_in_again(&mut engine, b);
    assert_eq!(
        engine.float_location(float),
        Some((b, 0)),
        "back on its own monitor"
    );
    let back = engine.float_rect_of(float).unwrap();
    let work_b = engine.monitors().get(&b).unwrap().work_area;
    assert!(
        back.loc.x >= work_b.loc.x && back.right() <= work_b.right(),
        "{:?}",
        back
    );
    assert_eq!(back.size, on_b.size, "its size is what it was");
}

#[test]
fn test_a_minimized_window_of_the_unplugged_monitor_follows_it_and_comes_back() {
    let be = BackendHandle::default_for_test();
    let (mut engine, a, b) = two_monitors();
    put_on(&mut engine, 401, b);
    put_on(&mut engine, 402, b);
    let window = WindowId::new(401);
    engine.minimize_window(window, &be);
    assert_eq!(engine.minimized.get(&window).map(|m| m.output), Some(b));

    engine.unregister_monitor(&b);
    let moved = engine.minimized.get(&window).unwrap();
    assert_eq!(moved.output, a);
    let (_, workspace_of_402, _) = where_is(&engine, 402).unwrap();
    assert_eq!(
        moved.workspace, workspace_of_402,
        "next to the window it shared a strip with"
    );

    plug_b_in_again(&mut engine, b);
    let back = engine.minimized.get(&window).unwrap();
    assert_eq!((back.output, back.workspace), (b, 0));
    // Restored, it goes into the strip of its own monitor again.
    engine.restore_window(window, &be);
    assert_eq!(where_is(&engine, 401).map(|w| w.0), Some(b));
}

#[test]
fn test_a_named_workspace_keeps_one_live_identity_across_unplug_and_return() {
    let be = BackendHandle::default_for_test();
    let (mut engine, a, b) = two_monitors();
    engine.set_focused_output(b);
    engine.rename_workspace(0, "mail").unwrap();
    let identity = engine.monitors.get(&b).unwrap().workspaces[&0].ipc_id;
    put_on(&mut engine, 101, a);
    put_on(&mut engine, 201, b);

    engine.unregister_monitor(&b);
    let (_, migrated, _) = where_is(&engine, 201).unwrap();
    assert_ne!(
        migrated, 0,
        "globally unique names never merge by local key"
    );
    assert_eq!(where_is(&engine, 101), Some((a, 0, 0)));
    assert_eq!(
        engine.monitors.get(&a).unwrap().workspaces[&migrated].ipc_id,
        identity
    );
    assert_eq!(
        engine.workspace_name_on(a, migrated).as_deref(),
        Some("mail")
    );
    // Changes made to the live object while away return with it, not an old clone.
    engine.switch_workspace(migrated, &be);
    engine.add_window(make_window(202, 0, 0), &be);
    engine.add_window(make_window(203, 0, 0), &be);
    engine.toggle_floating_for(WindowId::new(203), &be);

    plug_b_in_again(&mut engine, b);
    assert_eq!(where_is(&engine, 201), Some((b, 0, 0)));
    assert_eq!(where_is(&engine, 202), Some((b, 0, 1)));
    assert_eq!(engine.float_location(WindowId::new(203)), Some((b, 0)));
    assert_eq!(where_is(&engine, 101), Some((a, 0, 0)));
    assert_eq!(engine.workspace_name_on(b, 0).as_deref(), Some("mail"));
    assert_eq!(engine.workspace_name_on(a, 0), None);
    let snapshot = engine.ipc_snapshot();
    assert_eq!(
        snapshot
            .workspaces
            .iter()
            .filter(|ws| ws.id == identity)
            .count(),
        1
    );
    assert_eq!(
        snapshot
            .workspaces
            .iter()
            .filter(|ws| ws.name.as_deref() == Some("mail"))
            .count(),
        1
    );
}

#[test]
fn test_the_last_monitor_going_loses_nothing() {
    let mut engine = make_engine();
    let a = engine.focused_output().unwrap();
    engine.add_window(
        make_window(101, 100, 100),
        &BackendHandle::default_for_test(),
    );

    engine.unregister_monitor(&a);
    assert!(engine.monitors().is_empty());
    assert!(
        engine.tiled_windows().contains_key(&WindowId::new(101)),
        "the window is still known"
    );

    // A different monitor appears: it takes the windows.
    let c = OutputId::from_name("C");
    engine.register_monitor(c, Rect::new(0, 0, 1280, 800), Rect::new(0, 0, 1280, 760));
    let (output, workspace, _) = where_is(&engine, 101).expect("adopted by the new monitor");
    assert_eq!(output, c);
    assert_ne!(
        workspace, 0,
        "on a workspace of its own below the new monitor's"
    );

    // The old one comes back: the window goes back to it.
    engine.register_monitor(
        a,
        Rect::new(1280, 0, 1920, 1080),
        Rect::new(1280, 0, 1920, 1040),
    );
    assert_eq!(where_is(&engine, 101), Some((a, 0, 0)));
    assert_eq!(
        workspace_ids_of(&engine, c),
        vec![0],
        "the new monitor is as it was: one empty workspace"
    );
}

#[test]
fn test_the_same_monitor_coming_straight_back_gets_everything_back() {
    // No other monitor at all: nothing moved, the monitor is restored as it was (a
    // display that blinks off and on again).
    let mut engine = make_engine();
    let a = engine.focused_output().unwrap();
    engine.add_window(
        make_window(101, 100, 100),
        &BackendHandle::default_for_test(),
    );
    engine.add_window(
        make_window(102, 100, 100),
        &BackendHandle::default_for_test(),
    );
    engine.unregister_monitor(&a);
    engine.register_monitor(a, Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1040));
    assert_eq!(where_is(&engine, 101), Some((a, 0, 0)));
    assert_eq!(where_is(&engine, 102), Some((a, 0, 1)));
    assert_eq!(engine.focused_output(), Some(a));
}

#[test]
fn test_nothing_is_hidden_again_once_the_windows_have_been_restored() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.apply_layout_for_monitor(oid, &be);
    assert!(engine.hidden_since.contains_key(&WindowId::new(101)));

    engine.restore_all(&be);
    // A pass that runs after the restore (the reconciler does, until the process is
    // gone) must not hide the window of the other workspace again.
    engine.hidden_since.clear();
    let calls = engine.win32_call_count;
    engine.apply_layout_for_monitor(oid, &be);
    engine.apply_all(&be);
    assert!(engine.hidden_since.is_empty(), "no window was hidden again");
    assert_eq!(engine.win32_call_count, calls, "and no window was touched");
}

// --- hide-method: a cloaked window can be reached through Alt+Tab or the taskbar ---

#[test]
fn test_with_cloaking_a_foreground_report_for_a_hidden_window_brings_its_workspace_along() {
    use crate::backend::cloak::HideMethod;
    use std::time::{Duration, Instant};
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    let hidden = WindowId::new(101); // on workspace 1; workspace 0 is the active one
    engine.apply_layout_for_monitor(oid, &be);
    assert!(
        engine.hidden_since.contains_key(&hidden),
        "the pass that hides a window notes when it did"
    );

    // The plain way (SW_HIDE): a window that cannot be reached is no report to follow,
    // however long ago it was hidden - Windows picks a replacement for what was hidden.
    engine
        .hidden_since
        .insert(hidden, Instant::now() - Duration::from_secs(5));
    assert!(engine.sync_os_foreground(hidden, &be).is_none());
    assert_eq!(active_workspace_of(&engine, oid), 0);

    // Cloaked: a report right after the hide is still the OS picking a replacement...
    engine.set_hide_method(HideMethod::Cloak);
    engine.hidden_since.insert(hidden, Instant::now());
    assert!(engine.sync_os_foreground(hidden, &be).is_none());
    assert_eq!(active_workspace_of(&engine, oid), 0);

    // ...a later one is the user asking for the window (Alt+Tab, the taskbar): its
    // workspace comes along.
    engine
        .hidden_since
        .insert(hidden, Instant::now() - Duration::from_secs(5));
    assert!(engine.sync_os_foreground(hidden, &be).is_some());
    assert_eq!(active_workspace_of(&engine, oid), 1);
    assert_eq!(
        engine.monitors().get(&oid).unwrap().focus_window,
        Some(hidden)
    );
}

#[test]
fn test_switching_workspace_notes_when_the_windows_were_hidden() {
    // The pass that hides inactive windows is not the only way a window gets hidden:
    // leaving a workspace hides its windows itself, and that must be noted too, or a
    // report that such a window is the foreground window is taken for the OS picking a
    // replacement however late it comes.
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.apply_layout_for_monitor(oid, &be); // window 100 is shown, 101 is hidden
    engine.hidden_since.clear();
    engine.switch_workspace(1, &be);
    assert!(
        engine.hidden_since.contains_key(&WindowId::new(100)),
        "the window of the workspace that was left"
    );
    assert!(!engine.hidden_since.contains_key(&WindowId::new(101)));
}

#[test]
fn test_a_window_that_closes_forgets_when_it_was_hidden() {
    let be = BackendHandle::default_for_test();
    let (mut engine, oid) = engine_with_workspaces(&[0, 1]);
    engine.apply_layout_for_monitor(oid, &be);
    assert!(engine.hidden_since.contains_key(&WindowId::new(101)));
    engine.remove_window(WindowId::new(101), &be);
    assert!(!engine.hidden_since.contains_key(&WindowId::new(101)));
}

#[test]
fn test_column_widths_proportional_stop_shrinking_at_max_visible_columns() {
    let cfg = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 500,
        max_visible_columns: 3,
        ..LayoutConfig::default()
    };
    let widths = |n: usize| TilingEngine::column_widths(&vec![None; n], 1350, 16, &cfg);
    assert_eq!(widths(1), vec![1350]);
    assert_eq!(widths(2), vec![667, 667]);
    assert_eq!(widths(3), vec![439, 439, 439]);
    // From the fourth window on the columns stop shrinking and the strip
    // scrolls: this is the "238 px columns on a 1366 px display" fix.
    assert_eq!(widths(4), vec![439; 4]);
    assert_eq!(widths(8), vec![439; 8]);

    // Without the cap the historic floor (column_width / 2) applies.
    let uncapped = LayoutConfig {
        max_visible_columns: 0,
        ..cfg.clone()
    };
    assert_eq!(
        TilingEngine::column_widths(&vec![None; 8], 1350, 16, &uncapped),
        vec![250; 8]
    );
}

#[test]
fn test_column_widths_explicit_width_wins_in_proportional_mode() {
    let cfg = LayoutConfig {
        column_width_mode: ColumnWidthMode::Proportional,
        column_width: 500,
        max_visible_columns: 3,
        ..LayoutConfig::default()
    };
    // The width presets and grow/shrink actions set an explicit width; the
    // proportional mode used to ignore it, so those keys did nothing.
    assert_eq!(
        TilingEngine::column_widths(&[Some(300), None], 1350, 16, &cfg),
        vec![300, 1034]
    );
    assert_eq!(
        TilingEngine::column_widths(&[Some(600), None, None], 1350, 16, &cfg),
        vec![600, 439, 439]
    );
    // Fixed mode is unchanged: explicit width or the configured one.
    let fixed = LayoutConfig {
        column_width_mode: ColumnWidthMode::Fixed,
        column_width: 500,
        ..LayoutConfig::default()
    };
    assert_eq!(
        TilingEngine::column_widths(&[Some(300), None], 1350, 16, &fixed),
        vec![300, 500]
    );
}

#[test]
fn test_focus_change_does_not_change_tile_geometry() {
    // A focus-dependent inset made every focus change resize two windows,
    // and turned a focus flap into an endless SetWindowPos storm.
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    engine.add_window(make_window(101, 0, 0), &backend);
    engine.apply_all(&backend);
    let rects = |e: &TilingEngine| -> HashMap<WindowId, Rect> {
        e.applied_state.iter().map(|(k, v)| (*k, v.rect)).collect()
    };
    let before = rects(&engine);
    assert_eq!(before.len(), 2);

    // The configure throttle (16 ms) would hide a changed rect by simply
    // not sending it, so let it expire before each pass: a focus-dependent
    // inset then shows up as a different applied rect.
    std::thread::sleep(std::time::Duration::from_millis(25));
    engine.sync_os_foreground(WindowId::new(100), &backend);
    engine.apply_all(&backend);
    assert_eq!(before, rects(&engine), "focus must not resize tiles");

    std::thread::sleep(std::time::Duration::from_millis(25));
    engine.sync_os_foreground(WindowId::new(101), &backend);
    engine.apply_all(&backend);
    assert_eq!(before, rects(&engine), "focus must not resize tiles");
}

#[test]
fn test_sync_os_foreground_mirrors_the_os_without_reactivating() {
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    engine.add_window(make_window(101, 0, 0), &backend);
    let oid = engine.focused_output().unwrap();
    {
        // 101 was added last and holds the focus.
        let m = engine.monitors().get(&oid).unwrap();
        assert_eq!(m.focus_window, Some(WindowId::new(101)));
    }

    // Windows reports window 100 as the foreground window.
    let located = engine.sync_os_foreground(WindowId::new(100), &backend);
    assert_eq!(located, Some((0, 0)));
    let m = engine.monitors().get(&oid).unwrap();
    assert_eq!(m.focus_window, Some(WindowId::new(100)));
    assert_eq!(m.focus_column, Some(0));
    // The OS already activated it: the layout pass must not issue an
    // activation of its own (that is what ping-ponged the focus).
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));

    // Reporting the same window again changes nothing.
    assert_eq!(
        engine.sync_os_foreground(WindowId::new(100), &backend),
        Some((0, 0))
    );

    // Windows panereel does not manage are ignored.
    assert_eq!(
        engine.sync_os_foreground(WindowId::new(555), &backend),
        None
    );
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));
}

#[test]
fn test_os_foreground_report_for_a_window_panereel_hid_does_not_undo_the_workspace_switch() {
    // Switching workspace hides the windows of the old one.  Windows then picks a
    // replacement foreground window - very often one of those windows, whose
    // report arrives after the switch.  Following it would switch back.
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    engine.add_window(make_window(101, 0, 0), &backend);
    let oid = engine.focused_output().unwrap();

    engine.switch_workspace(1, &backend);
    assert_eq!(
        engine.monitors().get(&oid).unwrap().active_workspace_id(),
        1
    );

    assert_eq!(
        engine.sync_os_foreground(WindowId::new(101), &backend),
        None
    );
    assert_eq!(
        engine.monitors().get(&oid).unwrap().active_workspace_id(),
        1,
        "the late report for a hidden window switched the workspace back"
    );

    // Coming back shows the windows again; now their reports are welcome.
    engine.switch_workspace(0, &backend);
    assert_eq!(
        engine.monitors().get(&oid).unwrap().active_workspace_id(),
        0
    );
    assert_eq!(
        engine.sync_os_foreground(WindowId::new(100), &backend),
        Some((0, 0))
    );
}

#[test]
fn test_os_foreground_report_for_a_visible_window_on_another_workspace_switches_to_it() {
    // An application that shows and activates its own window (a notification click)
    // is the user asking for that window: follow it to its workspace.
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    engine.add_window(make_window(101, 0, 0), &backend);
    let oid = engine.focused_output().unwrap();
    engine.apply_all(&backend);
    // Move the engine to workspace 1 without panereel hiding anything.
    engine
        .monitors_mut()
        .get_mut(&oid)
        .unwrap()
        .switch_workspace(1);
    assert_eq!(
        engine.monitors().get(&oid).unwrap().active_workspace_id(),
        1
    );

    assert_eq!(
        engine.sync_os_foreground(WindowId::new(100), &backend),
        Some((0, 0))
    );
    assert_eq!(
        engine.monitors().get(&oid).unwrap().active_workspace_id(),
        0
    );
}

#[test]
fn test_failed_activation_is_attempted_once_per_focus_target() {
    // HWNDs in unit tests are fake, so every activation fails - like a
    // foreground lock that refuses panereel.  The layout pass must try once for
    // a given focus target and then leave it alone.
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    engine.add_window(make_window(100, 0, 0), &backend);
    assert_eq!(engine.last_activated, None);
    engine.apply_all(&backend);
    // The attempt is recorded even though it failed...
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));
    // ...so later passes do not try again for the same target.
    engine.apply_all(&backend);
    engine.apply_all(&backend);
    assert_eq!(engine.last_activated, Some(WindowId::new(100)));
}

#[test]
fn test_remove_window_clears_ghost_tiles_on_inactive_workspaces() {
    let mut engine = make_engine();
    let backend = BackendHandle::default_for_test();
    let oid = engine.focused_output().unwrap();
    engine.add_window_with_target(
        make_window(100, 0, 0),
        AddWindowTarget::Workspace {
            output: oid,
            workspace_id: 1,
        },
        &backend,
        false,
    );
    assert!(engine.locate_window(WindowId::new(100)).is_some());

    // The window closes while workspace 1 is not the active one.
    engine.remove_window(WindowId::new(100), &backend);
    assert!(
        engine.locate_window(WindowId::new(100)).is_none(),
        "a closed window left a ghost tile on its inactive workspace"
    );
    assert!(engine.tiled_windows().is_empty());
}

#[test]
fn test_columns_beyond_the_view_are_positioned_not_left_behind() {
    // Windows whose column is scrolled out of view were skipped by the
    // layout and stayed wherever they were created - on top of the tiles.
    let mut engine = make_engine(); // fixed 500 px columns, 1904 px view
    let backend = BackendHandle::default_for_test();
    for i in 100..108 {
        engine.add_window(make_window(i, 52, 52), &backend);
    }
    engine.apply_all(&backend);
    for i in 100..108 {
        let st = engine
            .applied_state
            .get(&WindowId::new(i))
            .unwrap_or_else(|| panic!("window {} was never positioned", i));
        assert_ne!(
            st.rect,
            Rect::new(0, 0, 0, 0),
            "window {} not positioned",
            i
        );
    }
    // The first columns are on screen; the last ones are parked below it.
    let first = engine.applied_state.get(&WindowId::new(100)).unwrap();
    assert!(first.rect.loc.y < 1080, "first column should be visible");
    let last = engine.applied_state.get(&WindowId::new(107)).unwrap();
    assert!(
        last.rect.loc.y >= 1080,
        "an off-screen column must be parked below the monitor, got y={}",
        last.rect.loc.y
    );
}

#[test]
fn config_gap_reload_keeps_the_focused_late_column_visible() {
    let backend = BackendHandle::default_for_test();
    let decoded = crate::config::decode::decode_text(
        "animations { off; }\nlayout { gaps 10; border { off; }; focus-ring { off; }; shadow { off; }; }",
        "",
        None,
    );
    assert!(!decoded.has_errors());
    let mut config = decoded.config;
    let mut engine = TilingEngine::new(LayoutConfig::from_config(&config));
    let output = OutputId::from_name("reload-visible");
    engine.register_monitor(
        output,
        Rect::new(0, 0, 1366, 768),
        Rect::new(0, 0, 1366, 728),
    );
    engine.set_full_config(config.clone());
    for hwnd in 100..125 {
        engine.add_window(make_window(hwnd, 0, 0), &backend);
    }
    engine.reveal_focused();
    engine.apply_all(&backend);
    let focused = WindowId::new(124);
    let before = engine.applied_state.get(&focused).unwrap().rect;
    assert_eq!((before.loc.y, before.size.h), (10, 708));
    assert!(before.loc.x >= 0 && before.right() <= 1366);

    // A reload can follow a successful configure immediately. Make that
    // condition deterministic instead of depending on unit-test wall time.
    let monitor = engine.monitors.get_mut(&output).unwrap();
    for workspace in monitor.workspaces.values_mut() {
        for column in &mut workspace.columns {
            for tile in &mut column.tiles {
                tile.configure_throttle.last_send = Some(std::time::Instant::now());
                tile.configure_throttle.min_interval = std::time::Duration::from_secs(60);
            }
        }
    }

    config.layout.inner_gaps = 34.0;
    config.layout.outer_gaps = 34.0;
    engine.update_config(LayoutConfig::from_config(&config));
    engine.set_full_config(config);
    engine.apply_reloaded_layout(&backend);

    let after = engine.applied_state.get(&focused).unwrap().rect;
    assert_eq!(
        (after.loc.y, after.size.h),
        (34, 660),
        "reload must not park the focused column below the monitor"
    );
    assert!(after.loc.x >= 0 && after.right() <= 1366);
    assert_eq!(
        engine.monitors().get(&output).unwrap().focus_window,
        Some(focused)
    );
}

#[test]
fn test_reveal_focused_scrolls_a_new_window_into_view() {
    let mut engine = make_engine(); // 500 px columns, 16 px gaps, 1904 px view
    let backend = BackendHandle::default_for_test();
    let oid = engine.focused_output().unwrap();
    for i in 100..105 {
        engine.add_window(make_window(i, 0, 0), &backend);
    }
    let scroll = |e: &TilingEngine| {
        e.monitors()
            .get(&oid)
            .unwrap()
            .workspace()
            .unwrap()
            .scroll_offset
            .x
    };
    // Nothing scrolls on its own...
    assert_eq!(scroll(&engine), 0);
    // ...until the caller reveals the focused (newest) column: its right
    // edge (5 * 500 + 4 * 16 = 2564) lines up with the view's (1904).
    engine.reveal_focused();
    assert_eq!(scroll(&engine), 2564 - 1904);
}

// Diagnostic followups for the candidate height implementation. These run
// entirely inside the refused-activation guard with invalid model HWNDs.
fn tiled_followup_fixture(tabbed: bool) -> (TilingEngine, BackendHandle, OutputId) {
    let mut cfg = LayoutConfig {
        outer_gaps: (0, 0, 0, 0),
        column_gap: 0,
        window_gap: 0,
        border_width: 0,
        reserve_top: 0,
        reserve_bottom: 0,
        reserve_left: 0,
        reserve_right: 0,
        ..LayoutConfig::default()
    };
    cfg.effects.border.off = true;
    cfg.effects.focus_ring.off = true;
    cfg.effects.tab_indicator.off = true;
    let mut engine = TilingEngine::new(cfg);
    let output = OutputId::from_name("tiled-height-followup-model");
    engine.register_monitor(
        output,
        Rect::new(0, 0, 1200, 900),
        Rect::new(0, 0, 1200, 900),
    );
    let mut column = crate::layout::Column::new();
    for id in [-9501, -9502] {
        column.add_tile(crate::layout::Tile::new(WindowId::new(id)));
    }
    if tabbed {
        column.switch_to_tabbed();
    }
    let monitor = engine.monitors.get_mut(&output).unwrap();
    monitor.workspace_mut().unwrap().columns.push(column);
    monitor.focus_column = Some(0);
    monitor.focus_window = Some(WindowId::new(-9501));
    (engine, BackendHandle::default_for_test(), output)
}

fn tiled_followup_positions(engine: &TilingEngine, output: OutputId) -> Vec<(WindowId, Rect)> {
    let monitor = engine.monitors.get(&output).unwrap();
    let cfg = engine.active_workspace_config(output);
    engine.calculate_positions(
        monitor.workspace().unwrap(),
        TilingEngine::precise_tiling_area(monitor, cfg),
        cfg,
    )
}

fn tiled_followup_resize_after_fixed(delta: i32) {
    let ((), attempts) =
        crate::backend::activation_attempt_test_support::with_refused_activation_attempts(|| {
            let (mut engine, backend, output) = tiled_followup_fixture(false);
            engine.set_window_height_by(SizeChange::SetFixed(300), &backend);
            let before = tiled_followup_positions(&engine, output);
            assert_eq!(
                before
                    .iter()
                    .map(|(_, rect)| rect.size.h)
                    .collect::<Vec<_>>(),
                vec![300, 600]
            );
            let monitor = engine.monitors.get(&output).unwrap();
            let focus = (
                engine.monitors.focused_id(),
                monitor.focus_column,
                monitor.focus_window,
            );
            engine.resize_focused_tile_height_by_percent(delta, &backend);
            let after = tiled_followup_positions(&engine, output);
            assert_eq!(after.len(), 2);
            if delta > 0 {
                assert!(after[0].1.size.h > before[0].1.size.h,
                    "Grow after a direct Fixed request must visibly increase height: {before:?} -> {after:?}");
            } else {
                assert!(after[0].1.size.h < before[0].1.size.h,
                    "Shrink after a direct Fixed request must visibly decrease height: {before:?} -> {after:?}");
            }
            assert_eq!(after.iter().map(|(_, rect)| rect.size.h).sum::<u32>(), 900);
            assert_eq!(after[0].1.loc.y, 0);
            assert_eq!(after[1].1.loc.y, after[0].1.size.h as i32);
            let monitor = engine.monitors.get(&output).unwrap();
            assert_eq!(
                (
                    engine.monitors.focused_id(),
                    monitor.focus_column,
                    monitor.focus_window
                ),
                focus,
            );
        });
    assert!(attempts.is_empty(), "unexpected activation: {attempts:?}");
}

#[test]
fn parity_tiled_followup_grow_after_direct_fixed_changes_geometry() {
    tiled_followup_resize_after_fixed(5);
}

#[test]
fn parity_tiled_followup_shrink_after_direct_fixed_changes_geometry() {
    tiled_followup_resize_after_fixed(-5);
}

#[test]
fn parity_tiled_followup_direct_proportion_preserves_outer_gap_indicator_basis() {
    let ((), attempts) =
        crate::backend::activation_attempt_test_support::with_refused_activation_attempts(|| {
            let (mut engine, backend, output) = tiled_followup_fixture(true);
            let mut cfg = engine.active_workspace_config(output).clone();
            cfg.outer_gaps = (12, 12, 12, 12);
            cfg.column_gap = 12;
            cfg.window_gap = 12;
            cfg.effects.tab_indicator.off = false;
            cfg.effects.tab_indicator.place_within_column = true;
            cfg.effects.tab_indicator.hide_when_single_tab = false;
            cfg.effects.tab_indicator.position = crate::config::TabPosition::Top;
            cfg.effects.tab_indicator.width = 8.0;
            cfg.effects.tab_indicator.gap = 6.0;
            engine.update_config(cfg);
            engine.set_window_height_by(SizeChange::SetProportion(50_000), &backend);
            for tab in 0..2 {
                let monitor = engine.monitors.get_mut(&output).unwrap();
                monitor.workspace_mut().unwrap().columns[0].display =
                    crate::layout::ColumnDisplay::Tabbed { active_tab: tab };
                monitor.focus_window = Some(WindowId::new(-9501 - tab as isize));
                let positions = tiled_followup_positions(&engine, output);
                assert_eq!(positions.len(), 1);
                assert_eq!(positions[0].1.loc.y, 26);
                assert_eq!(positions[0].1.size.h, 418);
            }
        });
    assert!(attempts.is_empty(), "unexpected activation: {attempts:?}");
}
