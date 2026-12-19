use std::time::{Duration, Instant};

use neon_compositor::{state::NeonState, wayland::xwayland::spawn_xwayland};
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    input::pointer::{CursorIcon, CursorImageStatus, MotionEvent},
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_server::Display,
    },
    utils::{SERIAL_COUNTER, Transform},
    wayland::{compositor::with_states, seat::WaylandFocus, shm::with_buffer_contents},
};
use x11rb::{
    connection::Connection as _,
    protocol::{
        render::{ConnectionExt as _, CreatePictureAux, PictureWrapper},
        xproto::{
            ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
            EventMask, GcontextWrapper, ImageFormat, PixmapWrapper, WindowClass,
        },
    },
    rust_connection::RustConnection,
};

fn make_argb_cursor(
    conn: &RustConnection,
    root: u32,
    depth32_fmt: u32,
    bgra: [u8; 4],
) -> u32 {
    let w: u16 = 24;
    let h: u16 = 24;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in pixels.chunks_exact_mut(4) {
        px.copy_from_slice(&bgra);
    }
    let pixmap = PixmapWrapper::create_pixmap(conn, 32, root, w, h).unwrap();
    let picture = PictureWrapper::create_picture(
        conn,
        pixmap.pixmap(),
        depth32_fmt,
        &CreatePictureAux::new(),
    )
    .unwrap();
    let gc = GcontextWrapper::create_gc(conn, pixmap.pixmap(), &CreateGCAux::new()).unwrap();
    conn.put_image(
        ImageFormat::Z_PIXMAP,
        pixmap.pixmap(),
        gc.gcontext(),
        w,
        h,
        0,
        0,
        0,
        32,
        &pixels,
    )
    .unwrap();
    let cursor = conn.generate_id().unwrap();
    conn.render_create_cursor(cursor, picture.picture(), 4, 4)
        .unwrap();
    cursor
}

fn read_cursor_center_pixel(status: &CursorImageStatus) -> Option<[u8; 4]> {
    let CursorImageStatus::Surface(surf) = status else {
        return None;
    };
    let buf = with_renderer_surface_state(surf, |s| s.buffer().cloned()).flatten()?;
    with_buffer_contents(&buf, |ptr, len, spec| {
        let cx = (spec.width / 2).max(0) as usize;
        let cy = (spec.height / 2).max(0) as usize;
        let off = spec.offset as usize + cy * spec.stride as usize + cx * 4;
        if off + 4 > len {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(off), 4) };
        Some([slice[0], slice[1], slice[2], slice[3]])
    })
    .ok()
    .flatten()
}

fn count_pending_frame_callbacks(status: &CursorImageStatus) -> usize {
    let CursorImageStatus::Surface(surf) = status else {
        return 0;
    };
    with_states(surf, |states| {
        states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>()
            .current()
            .frame_callbacks
            .len()
    })
}

#[test]
fn xwayland_custom_cursor_updates_across_tool_switches() {
    let mut event_loop: EventLoop<NeonState> = EventLoop::try_new().unwrap();
    let mut display: Display<NeonState> = Display::new().unwrap();
    let mut state = NeonState::new(
        &display,
        event_loop.handle(),
        event_loop.get_signal(),
        "wayland-neon-cursor-test".into(),
    );

    let output = Output::new(
        "HEADLESS-1".into(),
        PhysicalProperties {
            size: (400, 300).into(),
            subpixel: Subpixel::Unknown,
            make: "NEON".into(),
            model: "Test".into(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: (1280, 800).into(),
            refresh: 60_000,
        }),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(Mode {
        size: (1280, 800).into(),
        refresh: 60_000,
    });
    output.create_global::<NeonState>(&state.display_handle);
    state.space.map_output(&output, (0, 0));
    state.primary_output = Some(output.clone());
    state.output_manager.register_output(
        "HEADLESS-1".to_string(),
        "NEON".to_string(),
        "Test".to_string(),
        vec![neon_output::DisplayMode {
            width: 1280,
            height: 800,
            refresh_mhz: 60_000,
        }],
        neon_output::DisplayMode {
            width: 1280,
            height: 800,
            refresh_mhz: 60_000,
        },
        1.0,
    );

    spawn_xwayland(&mut state);

    let pump = |el: &mut EventLoop<NeonState>,
                d: &mut Display<NeonState>,
                s: &mut NeonState,
                send_frames: bool| {
        let _ = el.dispatch(Some(Duration::from_millis(10)), s);
        let _ = d.dispatch_clients(s);
        if send_frames {
            let now = s.clock.now();
            s.send_cursor_and_dnd_frames(&output, now);
        }
        let _ = d.flush_clients();
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    while state.xwayland_display.is_none() && Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, false);
    }
    let disp_num = state
        .xwayland_display
        .expect("Xwayland must start for cursor test");
    let disp_str = format!(":{disp_num}");
    let (conn, screen_num) = RustConnection::connect(Some(&disp_str)).unwrap();
    let root = conn.setup().roots[screen_num].root;
    let depth32_fmt = conn
        .render_query_pict_formats()
        .unwrap()
        .reply()
        .unwrap()
        .formats
        .into_iter()
        .find(|f| f.depth == 32)
        .unwrap()
        .id;

    // BGRA byte order: Red (default tool), Green (blade/cut tool), Blue (re-enter after leave).
    let red_cursor = make_argb_cursor(&conn, root, depth32_fmt, [0, 0, 255, 255]);
    let green_cursor = make_argb_cursor(&conn, root, depth32_fmt, [0, 255, 0, 255]);
    let blue_cursor = make_argb_cursor(&conn, root, depth32_fmt, [255, 0, 0, 255]);

    let xwin = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        xwin,
        root,
        100,
        100,
        400,
        300,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .event_mask(EventMask::POINTER_MOTION | EventMask::EXPOSURE)
            .cursor(red_cursor),
    )
    .unwrap();
    conn.map_window(xwin).unwrap();
    conn.flush().unwrap();

    // Wait until XWayland window is mapped and associated with a wl_surface.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, false);
        if state
            .managed_windows
            .values()
            .any(|w| w.wl_surface().is_some())
        {
            break;
        }
    }
    let win = state
        .managed_windows
        .values()
        .find(|w| w.wl_surface().is_some())
        .cloned()
        .expect("mapped X11 window must have wl_surface");
    let loc = state.space.element_location(&win).unwrap();

    // 1. Hover into the X11 window and confirm Xwayland attaches a frame callback on its cursor.
    let hover = (loc.x as f64 + 120.0, loc.y as f64 + 120.0).into();
    state.pointer_location = hover;
    if let Some(ptr) = state.seat.get_pointer() {
        let under = state.surface_under(hover);
        ptr.motion(
            &mut state,
            under,
            &MotionEvent {
                location: hover,
                serial: SERIAL_COUNTER.next_serial(),
                time: 100,
            },
        );
        ptr.frame(&mut state);
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, false);
        if matches!(state.cursor_status, CursorImageStatus::Surface(_)) {
            break;
        }
    }
    assert!(
        matches!(state.cursor_status, CursorImageStatus::Surface(_)),
        "Xwayland must provide a wl_surface cursor"
    );
    assert_eq!(
        count_pending_frame_callbacks(&state.cursor_status),
        1,
        "Xwayland attaches a wl_surface.frame callback on cursor updates"
    );

    // 2. With send_cursor_and_dnd_frames active, the RED cursor must arrive promptly
    //    purely from draining the frame callback (without extra mouse motion).
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut red_px = None;
    while Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, true);
        red_px = read_cursor_center_pixel(&state.cursor_status);
        if red_px == Some([0, 0, 255, 255]) {
            break;
        }
    }
    assert_eq!(red_px, Some([0, 0, 255, 255]), "RED cursor must arrive");

    // 3. Switch window cursor to GREEN (simulating DaVinci Resolve Blade/Cut tool).
    conn.change_window_attributes(xwin, &ChangeWindowAttributesAux::new().cursor(green_cursor))
        .unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut green_px = None;
    while Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, true);
        green_px = read_cursor_center_pixel(&state.cursor_status);
        if green_px == Some([0, 255, 0, 255]) {
            break;
        }
    }
    assert_eq!(
        green_px,
        Some([0, 255, 0, 255]),
        "Xwayland cursor must switch immediately to GREEN tool cursor"
    );

    // 4. Simulate pointer leaving the app (switching cursor_status to Named(Default)) while
    //    Xwayland's frame callback is still pending — pending_cursor_frame_surfaces must still
    //    drain it so switching to BLUE updates immediately on return.
    state.cursor_status = CursorImageStatus::Named(CursorIcon::Default);
    let now = state.clock.now();
    state.send_cursor_and_dnd_frames(&output, now);
    let _ = display.flush_clients();

    conn.change_window_attributes(xwin, &ChangeWindowAttributesAux::new().cursor(blue_cursor))
        .unwrap();
    conn.flush().unwrap();

    let hover2 = (loc.x as f64 + 125.0, loc.y as f64 + 125.0).into();
    if let Some(ptr) = state.seat.get_pointer() {
        let under = state.surface_under(hover2);
        ptr.motion(
            &mut state,
            under,
            &MotionEvent {
                location: hover2,
                serial: SERIAL_COUNTER.next_serial(),
                time: 200,
            },
        );
        ptr.frame(&mut state);
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut blue_px = None;
    while Instant::now() < deadline {
        pump(&mut event_loop, &mut display, &mut state, true);
        blue_px = read_cursor_center_pixel(&state.cursor_status);
        if blue_px == Some([255, 0, 0, 255]) {
            break;
        }
    }
    assert_eq!(
        blue_px,
        Some([255, 0, 0, 255]),
        "Xwayland cursor must update to BLUE after leaving and returning"
    );
}
