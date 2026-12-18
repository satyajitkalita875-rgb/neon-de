use std::{
    cell::RefCell,
    fs,
    io::Write,
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use neon_compositor::{
    input::inject_key,
    ipc::IpcServer,
    state::NeonState,
};
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::layer_map_for_output,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_server::Display,
    },
    utils::SERIAL_COUNTER,
    wayland::shm::with_buffer_contents,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Default)]
struct MaxWin {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    configured: bool,
    cfg_w: i32,
    cfg_h: i32,
}
impl Dispatch<wl_registry::WlRegistry, ()> for MaxWin {
    fn event(
        s: &mut Self,
        reg: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = e
        {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(reg.bind(name, version.min(6), qh, ())),
                "wl_shm" => s.shm = Some(reg.bind(name, version.min(1), qh, ())),
                "xdg_wm_base" => s.wm_base = Some(reg.bind(name, version.min(5), qh, ())),
                _ => {}
            }
        }
    }
}
impl Dispatch<wl_compositor::WlCompositor, ()> for MaxWin {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for MaxWin {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm::WlShm, ()> for MaxWin {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for MaxWin {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for MaxWin {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for MaxWin {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for MaxWin {
    fn event(
        s: &mut Self,
        xs: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            xs.ack_configure(serial);
            s.configured = true;
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for MaxWin {
    fn event(
        s: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = e {
            s.cfg_w = width;
            s.cfg_h = height;
        }
    }
}

#[derive(Debug)]
struct LayerMetrics {
    opaque_pixels: usize,
    emerald_pixels: usize,
    bbox: Option<(i32, i32, i32, i32)>,
}

fn inspect_dynamic_island(output: &Output, save_ppm: Option<&Path>) -> Option<LayerMetrics> {
    let map = layer_map_for_output(output);
    let layer = map
        .layers()
        .find(|l| l.namespace() == "neon-dynamic-island")?;
    let _geo = map.layer_geometry(&layer)?;
    with_renderer_surface_state(layer.wl_surface(), |st| {
        let buf = st.buffer()?;
        with_buffer_contents(&**buf, |ptr, pool_len, bdata| {
            let w = bdata.width.max(0) as usize;
            let h = bdata.height.max(0) as usize;
            let stride = bdata.stride.max(0) as usize;
            let off = bdata.offset.max(0) as usize;
            let slice = unsafe { std::slice::from_raw_parts(ptr, pool_len) };

            let mut opaque_pixels = 0usize;
            let mut emerald_pixels = 0usize;
            let mut minx = w;
            let mut miny = h;
            let mut maxx = 0usize;
            let mut maxy = 0usize;

            for y in 0..h {
                let row = off + y * stride;
                if row + w * 4 > slice.len() {
                    break;
                }
                for x in 0..w {
                    let p = row + x * 4;
                    let b = slice[p];
                    let g = slice[p + 1];
                    let r = slice[p + 2];
                    let a = slice[p + 3];
                    if a >= 32 {
                        opaque_pixels += 1;
                        minx = minx.min(x);
                        miny = miny.min(y);
                        maxx = maxx.max(x);
                        maxy = maxy.max(y);
                        if g >= 180 && r <= 95 && b <= 130 && a >= 180 {
                            emerald_pixels += 1;
                        }
                    }
                }
            }

            if let Some(ppm_path) = save_ppm
                && w > 0
                && h > 0
            {
                let crop_h = h.min(90);
                let mut rgb = Vec::with_capacity(w * crop_h * 3);
                for y in 0..crop_h {
                    let row = off + y * stride;
                    for x in 0..w {
                        let p = row + x * 4;
                        let b = slice[p] as f32;
                        let g = slice[p + 1] as f32;
                        let r = slice[p + 2] as f32;
                        let a = slice[p + 3] as f32 / 255.0;
                        // Composite premultiplied ARGB8888 over neutral slate #262933 backdrop for inspection.
                        let bg_r = 38.0 * (1.0 - a);
                        let bg_g = 41.0 * (1.0 - a);
                        let bg_b = 51.0 * (1.0 - a);
                        rgb.push((r + bg_r).round().clamp(0.0, 255.0) as u8);
                        rgb.push((g + bg_g).round().clamp(0.0, 255.0) as u8);
                        rgb.push((b + bg_b).round().clamp(0.0, 255.0) as u8);
                    }
                }
                let mut f = fs::File::create(ppm_path).unwrap();
                let header = format!("P6\n{w} {crop_h}\n255\n");
                f.write_all(header.as_bytes()).unwrap();
                f.write_all(&rgb).unwrap();
            }

            let bbox = (opaque_pixels > 0).then_some((minx as i32, miny as i32, maxx as i32, maxy as i32));
            LayerMetrics {
                opaque_pixels,
                emerald_pixels,
                bbox,
            }
        })
        .ok()
    })
    .flatten()
}

fn find_neon_shell_bin() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().unwrap().parent().unwrap();
    let user_rel = root.join("target-user/release/neon-shell");
    let std_rel = root.join("target/release/neon-shell");
    if user_rel.exists() {
        return user_rel;
    }
    if std_rel.exists() {
        return std_rel;
    }
    PathBuf::from("/usr/local/bin/neon-shell")
}

#[test]
fn num_and_caps_lock_wake_dynamic_island_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_home = tmp.path().join("cfg");
    let cfg_dir = cfg_home.join("neon-de");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("config.toml"),
        "[panel]\nmode = \"combined_bottom\"\ndynamic_island_enabled = true\n[dock]\nauto_hide = false\n",
    )
    .unwrap();
    fs::write(
        cfg_dir.join("notch-prefs.json"),
        r#"{"appearance":"black","pinned":["home","clipboard","notes","calendar","tools"]}"#,
    )
    .unwrap();

    let runtime_dir = tmp.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    let sock_name = format!("neon-keylock-e2e-{}", std::process::id());
    let sock_path = runtime_dir.join(&sock_name);

    let mut event_loop = EventLoop::<NeonState>::try_new().unwrap();
    let mut display = Display::<NeonState>::new().unwrap();
    let mut state = NeonState::new(
        &display,
        event_loop.handle(),
        event_loop.get_signal(),
        sock_name.clone().into(),
    );
    state.config.panel.mode = neon_config::PanelMode::CombinedBottom;
    state.config.panel.dynamic_island_enabled = true;

    let led_sync_log: Rc<RefCell<Vec<(Option<bool>, Option<bool>)>>> =
        Rc::new(RefCell::new(Vec::new()));
    {
        let log = Rc::clone(&led_sync_log);
        state.led_sync_hook = Some(Box::new(move |leds| {
            log.borrow_mut().push((leds.num, leds.caps));
        }));
    }

    let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();

    let output = Output::new(
        "HEADLESS-1".into(),
        PhysicalProperties {
            size: (340, 190).into(),
            subpixel: Subpixel::Unknown,
            make: "NEON".into(),
            model: "Test".into(),
        },
    );
    let mode = Mode {
        size: (1280, 800).into(),
        refresh: 60_000,
    };
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.register_output(output.clone(), (0, 0).into());

    let real_ipc_path = runtime_dir.join("ipc.sock");
    let mut ipc_server = IpcServer::bind(real_ipc_path.clone()).unwrap();

    let shell_bin = find_neon_shell_bin();
    let child = Command::new(&shell_bin)
        .env("WAYLAND_DISPLAY", &sock_name)
        .env_remove("DISPLAY")
        .env("NEON_IPC_SOCKET", &real_ipc_path)
        .env("XDG_CONFIG_HOME", &cfg_home)
        .env("XDG_DATA_HOME", tmp.path().join("data"))
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("GSK_RENDERER", "cairo")
        .env("GDK_DISABLE", "vulkan")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/no-dbus", tmp.path().display()),
        )
        .env("GSETTINGS_BACKEND", "memory")
        .env("GTK_A11Y", "none")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildGuard(Some(child));

    let pump = |el: &mut EventLoop<NeonState>,
                st: &mut NeonState,
                disp: &mut Display<NeonState>,
                ipc: &mut IpcServer,
                ms: u64| {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            if let Ok((stream, _)) = listener.accept() {
                st.insert_client(stream);
            }
            ipc.poll_requests(st);
            let _ = el.dispatch(Some(Duration::from_millis(8)), st);
            disp.dispatch_clients(st).unwrap();
            let now = st.clock.now();
            for w in st.space.elements() {
                w.send_frame(&output, now, Some(Duration::ZERO), |_, _| {
                    Some(output.clone())
                });
            }
            for layer in layer_map_for_output(&output).layers() {
                layer.send_frame(&output, now, Some(Duration::ZERO), |_, _| {
                    Some(output.clone())
                });
            }
            disp.flush_clients().unwrap();
            st.cleanup_dead_windows();
            thread::sleep(Duration::from_millis(8));
        }
    };

    // Wait for Dynamic Island layer surface to map and settle.
    let wait_start = Instant::now();
    let mut mapped = false;
    while wait_start.elapsed() < Duration::from_secs(14) {
        pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 50);
        if let Some(m) = inspect_dynamic_island(&output, None)
            && m.opaque_pixels > 0
        {
            mapped = true;
            break;
        }
    }
    assert!(mapped, "neon-dynamic-island should map on headless compositor");
    pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 600);

    // Map and maximize a dummy app window so Dynamic Island enters stealth sensor mode.
    let (c_s, s_s) = std::os::unix::net::UnixStream::pair().unwrap();
    state.insert_client(s_s);
    let conn = Connection::from_socket(c_s).unwrap();
    let mut q = conn.new_event_queue();
    let qh = q.handle();
    let mut wstate = MaxWin::default();
    let _reg = conn.display().get_registry(&qh, ());
    let pump_client = |el: &mut EventLoop<NeonState>,
                       st: &mut NeonState,
                       disp: &mut Display<NeonState>,
                       ipc: &mut IpcServer,
                       q: &mut wayland_client::EventQueue<MaxWin>,
                       ws: &mut MaxWin| {
        let _ = conn.flush();
        pump(el, st, disp, ipc, 30);
        if let Some(guard) = q.prepare_read() {
            let _ = guard.read();
        }
        let _ = q.dispatch_pending(ws);
    };
    for _ in 0..10 {
        pump_client(
            &mut event_loop,
            &mut state,
            &mut display,
            &mut ipc_server,
            &mut q,
            &mut wstate,
        );
        if wstate.compositor.is_some() && wstate.wm_base.is_some() && wstate.shm.is_some() {
            break;
        }
    }

    let comp = wstate.compositor.clone().unwrap();
    let wm_base = wstate.wm_base.clone().unwrap();
    let shm = wstate.shm.clone().unwrap();
    let surf = comp.create_surface(&qh, ());
    let xdg_surf = wm_base.get_xdg_surface(&surf, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_title("Browser".into());
    toplevel.set_app_id("google-chrome".into());
    surf.commit();

    for _ in 0..20 {
        pump_client(
            &mut event_loop,
            &mut state,
            &mut display,
            &mut ipc_server,
            &mut q,
            &mut wstate,
        );
        if wstate.configured {
            break;
        }
    }
    let bw = wstate.cfg_w.max(400);
    let bh = wstate.cfg_h.max(300);
    let f = tempfile::tempfile().unwrap();
    f.set_len((bw * bh * 4) as u64).unwrap();
    let pool = shm.create_pool(f.as_fd(), bw * bh * 4, &qh, ());
    let buf = pool.create_buffer(0, bw, bh, bw * 4, wl_shm::Format::Argb8888, &qh, ());
    surf.attach(Some(&buf), 0, 0);
    surf.damage_buffer(0, 0, bw, bh);
    surf.commit();
    pump_client(
        &mut event_loop,
        &mut state,
        &mut display,
        &mut ipc_server,
        &mut q,
        &mut wstate,
    );

    state.toggle_maximize_focused();
    pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 700);
    let stealth = inspect_dynamic_island(&output, None).unwrap();
    assert_eq!(
        stealth.opaque_pixels, 0,
        "Dynamic Island should be in stealth mode while maximized window is focused; got {stealth:?}"
    );

    let preview_dir = std::env::var_os("NEON_KEYLOCK_PREVIEW_DIR").map(PathBuf::from);
    let save_path = |name: &str| preview_dir.as_ref().map(|d| d.join(name));

    // 1. Turn Num Lock ON (evdev 69 -> XKB 77)
    inject_key(&mut state, 69 + 8, true);
    inject_key(&mut state, 69 + 8, false);
    assert_eq!(led_sync_log.borrow().last().copied(), Some((Some(true), Some(false))));
    pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 550);
    let num_on = inspect_dynamic_island(&output, save_path("e2e_numlock_on.ppm").as_deref()).unwrap();
    assert!(
        num_on.opaque_pixels > 4000 && num_on.emerald_pixels > 350,
        "Num Lock ON must wake Dynamic Island with emerald pill badge; metrics={num_on:?}"
    );
    let (x0, _, x1, _) = num_on.bbox.unwrap();
    assert!(
        (x1 - x0) >= 270,
        "Num Lock Dynamic Island notification width should fit pill+label cleanly; width={}",
        x1 - x0
    );

    // 2. Turn Caps Lock ON (evdev 58 -> XKB 66)
    inject_key(&mut state, 58 + 8, true);
    inject_key(&mut state, 58 + 8, false);
    assert_eq!(led_sync_log.borrow().last().copied(), Some((Some(true), Some(true))));
    pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 450);
    let caps_on = inspect_dynamic_island(&output, save_path("e2e_capslock_on.ppm").as_deref()).unwrap();
    assert!(
        caps_on.opaque_pixels > 4000 && caps_on.emerald_pixels > 350,
        "Caps Lock ON must update Dynamic Island notification with emerald badge; metrics={caps_on:?}"
    );

    // 3. Turn Caps Lock OFF
    inject_key(&mut state, 58 + 8, true);
    inject_key(&mut state, 58 + 8, false);
    assert_eq!(led_sync_log.borrow().last().copied(), Some((Some(true), Some(false))));
    pump(&mut event_loop, &mut state, &mut display, &mut ipc_server, 450);
    let caps_off = inspect_dynamic_island(&output, save_path("e2e_capslock_off.ppm").as_deref()).unwrap();
    assert!(
        caps_off.opaque_pixels > 4000 && caps_off.emerald_pixels < 40,
        "Caps Lock OFF should show muted gray badge instead of emerald active badge; metrics={caps_off:?}"
    );

    let _ = SERIAL_COUNTER.next_serial();
}
