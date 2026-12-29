use super::{hosting::connected_status, *};
use egui::{Event, ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, vec2};
use remotedesk::protocol::split_relay_frame;

struct Viewer {
    app: OpenMyDeskApp,
    ctx: egui::Context,
    host: SecureChannel,
    sent: tokio::sync::mpsc::UnboundedReceiver<Outbound>,
    time: f64,
}

impl Viewer {
    /// A controlling session that shows a 1920x1080 desktop.
    fn new() -> Self {
        let data = std::env::temp_dir().join(format!("remotedesk-{}", Uuid::new_v4()));
        // SAFETY: the only test that changes the environment or loads settings.
        unsafe { std::env::set_var("REMOTEDESK_DATA", data) };
        let ctx = egui::Context::default();
        let mut app = OpenMyDeskApp::load(ctx.clone());
        // Tests run at once and must not share a list of computers.
        app.computers.store = PeerStore::open(std::path::Path::new(":memory:")).ok();
        let nothing = std::path::Path::new("");
        app.history.store = History::open(std::path::Path::new(":memory:"), nothing).ok();
        let (outbound, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, events) = std::sync::mpsc::channel();
        app.controller_client = Some(AppClient { outbound, events });
        let session = Uuid::new_v4().to_string();
        let channel = |host| SecureChannel::from_shared_secret(b"secret", &session, host);
        lock(&app.crypto).insert(session.clone(), channel(false).unwrap());
        let host = channel(true).unwrap();
        app.controller_session_id = Some(session);
        app.controller_allow_control = true;
        app.controller_started_at = Some(Instant::now());
        lock(&app.viewer.screen).desktop = (1920, 1080);
        let mut viewer = Self {
            app,
            ctx,
            host,
            sent,
            time: 0.0,
        };
        viewer.frame(vec![Event::WindowFocused(true)]);
        viewer.frame(vec![]);
        viewer
    }

    /// Draws one frame and returns what the host would receive.
    fn frame(&mut self, events: Vec<Event>) -> Vec<String> {
        self.time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let ctx = self.ctx.clone();
        let mut output = self.ctx.run_ui(input, |ui| app.draw_session(ui, &ctx));
        output.textures_delta.clear();
        let mut received = Vec::new();
        while let Ok(message) = self.sent.try_recv() {
            if let Outbound::Binary(frame) = message {
                let (session, packet) = split_relay_frame(&frame).unwrap();
                if let SecurePayload::Input(action) = self.host.open(session, packet).unwrap() {
                    received.push(format!("{action:?}"));
                }
            }
        }
        received
    }

    fn share_clipboard(&self) {
        let session = self.app.controller_session_id.as_ref().unwrap();
        self.app.share.connect(session, Box::new(|_| true), false);
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) -> Vec<String> {
        let modifiers = Modifiers::NONE;
        self.frame(vec![Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        }])
    }
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn wheel(lines: f32) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }
}

fn move_to(x: u32, y: u32) -> String {
    format!("PointerMove {{ x: {x}, y: {y} }}")
}

fn text(value: &str) -> String {
    format!("Text {{ value: {value:?} }}")
}

fn key_sent(virtual_key: u16, pressed: bool) -> String {
    format!("Key {{ virtual_key: {virtual_key}, pressed: {pressed} }}")
}

/// Enter, Tab and a Chinese composition once ended control of the host.
#[test]
fn control_survives_every_kind_of_input() {
    let mut viewer = Viewer::new();
    viewer.app.use_bare_keys(false);
    viewer.frame(vec![]);
    let center = viewer.app.remote_rect.unwrap().center();
    let still_controls = |viewer: &mut Viewer| {
        let typed = viewer.frame(vec![Event::Text("a".into())]);
        assert_eq!(typed, [text("a")]);
        let moved = viewer.frame(vec![Event::PointerMoved(center)]);
        assert_eq!(moved, [move_to(960, 540)]);
    };
    still_controls(&mut viewer); // without a click first

    let down = viewer.button(center, PointerButton::Primary, true);
    let left = |pressed| format!("MouseButton {{ button: Left, pressed: {pressed} }}");
    assert_eq!(down, [move_to(960, 540), left(true)]);
    let up = viewer.button(center, PointerButton::Primary, false);
    assert_eq!(up, [left(false)]);
    still_controls(&mut viewer);

    for (name, code) in [
        (Key::Enter, 0x0D),
        (Key::Tab, 0x09),
        (Key::Escape, 0x1B),
        (Key::ArrowUp, 0x26),
        (Key::ArrowLeft, 0x25),
    ] {
        // Twice, as while the key is held.
        for pressed in [true, true, false] {
            let sent = viewer.frame(vec![key(name, pressed)]);
            assert_eq!(sent, [key_sent(code, pressed)]);
        }
        still_controls(&mut viewer);
    }

    let sent = viewer.frame(vec![wheel(1.0)]);
    assert_eq!(sent, ["Scroll { horizontal: 0, vertical: -1 }"]);

    let composing = Event::Ime(ImeEvent::Preedit {
        text: "ㄋ".into(),
        active_range_chars: None,
    });
    assert!(viewer.frame(vec![composing]).is_empty());
    let commit = Event::Ime(ImeEvent::Commit("你".into()));
    assert_eq!(viewer.frame(vec![commit]), [text("你")]);
    still_controls(&mut viewer);

    // Copying and pasting happens over there, with files as well.
    viewer.share_clipboard();
    for (name, code) in [(Key::C, 0x43), (Key::X, 0x58), (Key::V, 0x56)] {
        let with_ctrl = |pressed| match key(name, pressed) {
            Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                ..
            } => Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers: Modifiers::CTRL | Modifiers::COMMAND,
            },
            other => other,
        };
        let sent = viewer.frame(vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            with_ctrl(true),
            with_ctrl(false),
            Event::ModifiersChanged(Modifiers::NONE),
        ]);
        let keys = [(0x11, true), (code, true), (code, false), (0x11, false)];
        assert_eq!(sent, keys.map(|(code, pressed)| key_sent(code, pressed)));
    }
}

#[test]
fn the_other_computer_gets_the_keys_as_they_are() {
    let mut viewer = Viewer::new();
    viewer.app.use_bare_keys(true);
    let session = viewer.app.controller_session_id.clone().unwrap();
    // Switching the language over there, then typing with its input method.
    let strokes = [
        (0x5B, true),
        (0x20, true),
        (0x20, false),
        (0x5B, false),
        (0xA0, true),
    ];
    let strokes = [
        &strokes[..],
        &[(0xA0, false), (0x53, true), (0x53, true), (0x53, false)],
    ];
    let strokes = strokes.concat();
    for (key, pressed) in &strokes {
        viewer.app.forward_stroke(&session, *key, *pressed);
    }
    let sent: Vec<_> = strokes
        .iter()
        .map(|(key, down)| key_sent(*key, *down))
        .collect();
    assert_eq!(viewer.frame(vec![]), sent);

    // Keys that only reach the window are what was pressed, not what they
    // mean in the layout of this computer, and make no text here.
    let one = |pressed| Event::Key {
        key: Key::Exclamationmark,
        physical_key: Some(Key::Num1),
        pressed,
        repeat: false,
        modifiers: Modifiers::SHIFT,
    };
    let typed = viewer.frame(vec![one(true), Event::Text("!".into()), one(false)]);
    assert_eq!(typed, [key_sent(0x31, true), key_sent(0x31, false)]);

    // Nothing stays held when the keyboard goes back to this computer.
    viewer.app.forward_stroke(&session, 0xA2, true);
    viewer.frame(vec![Event::WindowFocused(false)]);
    assert!(viewer.app.forwarded_keys.is_empty());
    viewer.app.forward_stroke(&session, 0x41, true);
    assert!(viewer.frame(vec![]).is_empty());
}

#[test]
fn text_can_be_composed_on_this_computer_instead() {
    let mut viewer = Viewer::new();
    viewer.app.use_bare_keys(false);
    viewer.frame(vec![]);
    let preedit = Event::Ime(ImeEvent::Preedit {
        text: "ㄋㄧ".into(),
        active_range_chars: None,
    });
    assert!(viewer.frame(vec![preedit]).is_empty());
    assert_eq!(viewer.app.composing, "ㄋㄧ");
    let commit = Event::Ime(ImeEvent::Commit("你".into()));
    assert_eq!(viewer.frame(vec![commit]), [text("你")]);
    assert!(viewer.app.composing.is_empty());
    let letter = vec![
        key(Key::A, true),
        Event::Text("a".into()),
        key(Key::A, false),
    ];
    assert_eq!(viewer.frame(letter), [text("a")]);
}

#[test]
fn shortcuts_reach_the_text_fields_of_this_window_only() {
    let mut viewer = Viewer::new();
    let events = |viewer: &mut Viewer| {
        let mut input = egui::RawInput::default();
        input.events.push(Event::Key {
            key: Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::COMMAND,
        });
        let ctx = viewer.ctx.clone();
        eframe::App::raw_input_hook(&mut viewer.app, &ctx, &mut input);
        input.events
    };
    viewer.app.remote_focus = true;
    assert!(matches!(events(&mut viewer)[..], [Event::Key { .. }]));
    viewer.app.remote_focus = false;
    assert!(matches!(events(&mut viewer)[..], [Event::Copy]));
}

/// Clicks through the window like a person, finding buttons by their text.
#[test]
fn a_saved_computer_can_be_renamed_where_it_is_shown() {
    fn shown(shape: &egui::Shape, text: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                Some(shape.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| shown(s, text)),
            _ => None,
        }
    }
    let mut viewer = Viewer::new();
    viewer.app.stop_controller();
    let id = "ABCD1234EF56";
    let store = viewer.app.computers.store.as_ref().unwrap();
    store.save_computer(id, "ASUS-A32").unwrap();

    let (app, ctx, mut time) = (&mut viewer.app, &viewer.ctx, viewer.time);
    let mut draw = |events: Vec<Event>| {
        time += 1.0 / 30.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 900.0))),
            time: Some(time),
            focused: true,
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.draw(ui));
        output.textures_delta.clear();
        output.shapes
    };
    let click = |draw: &mut dyn FnMut(Vec<Event>) -> Vec<_>, text: &str| {
        draw(vec![]);
        let shapes: Vec<egui::epaint::ClippedShape> = draw(vec![]);
        let pos = shapes.iter().rev().find_map(|s| shown(&s.shape, text));
        let pos = pos.unwrap_or_else(|| panic!("{text} is not shown"));
        draw(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            draw(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    };
    click(&mut draw, "更多");
    click(&mut draw, "編輯名稱");
    draw(vec![]);
    draw(vec![Event::Text("家裡桌機".into())]);
    click(&mut draw, "儲存");
    assert!(viewer.app.computers.renaming.is_none());
    assert!(viewer.app.page == Page::Control);
    let store = viewer.app.computers.store.as_ref().unwrap();
    assert_eq!(store.computers().unwrap()[0].name, "家裡桌機");
}

#[test]
fn a_typed_id_is_kept_without_losing_its_name() {
    let mut viewer = Viewer::new();
    let app = &mut viewer.app;
    let names = |app: &OpenMyDeskApp| {
        let store = app.computers.store.as_ref().unwrap();
        let computers = store.computers().unwrap().into_iter();
        computers.map(|c| c.name).collect::<Vec<_>>()
    };
    app.controller_target = "too short".into();
    app.add_computer();
    assert!(names(app).is_empty() && app.computers.renaming.is_none());

    app.controller_target = "abcd 1234 ef56".into();
    app.add_computer();
    let asked = app.computers.renaming.take().unwrap();
    assert_eq!(asked.id, "ABCD1234EF56");
    let store = app.computers.store.as_ref().unwrap();
    store.save_computer(&asked.id, "公司").unwrap();
    app.add_computer();
    assert_eq!(names(app), ["公司"]);
    assert!(app.computers.renaming.is_none());
}

#[test]
fn connecting_again_needs_neither_id_nor_password() {
    let mut viewer = Viewer::new();
    let session = viewer.app.controller_session_id.clone().unwrap();
    let target = "ABCD1234EF56";
    let active = |viewer: &mut Viewer| {
        let event = NetEvent::Server(ServerMessage::SessionActive {
            session_id: session.clone(),
            allow_control: true,
        });
        viewer.app.handle_controller_event(event);
    };
    viewer.app.controller_target = target.into();
    viewer.app.controller_authenticated = true;
    viewer.app.controller_used_password = Some("right one".into());
    viewer.app.controller_hello = Some("OFFICE-PC".into());
    viewer.app.remember_password = true;
    active(&mut viewer);
    let saved = |viewer: &Viewer| {
        let store = viewer.app.computers.store.as_ref().unwrap();
        store.computers().unwrap().remove(0)
    };
    assert_eq!(saved(&viewer).device_id, target);
    assert_eq!(saved(&viewer).name, "OFFICE-PC");
    assert!(saved(&viewer).has_password);
    assert!(viewer.app.share.connected(&session));

    let password = viewer.app.saved_password();
    assert_eq!(password.as_deref(), Some("right one"));

    // A password that stopped working is forgotten.
    viewer.app.controller_used_password = password;
    viewer.app.handle_controller_payload(&session, None);
    assert!(!saved(&viewer).has_password);

    viewer.app.stop_controller();
    assert!(!viewer.app.share.connected(&session));
}

/// Two whole apps, connected through a local coordination service.
/// cargo test --bin open-mydesk second_connection -- --ignored
#[test]
#[ignore = "needs a desktop, and asks STUN servers for its address"]
fn second_connection_needs_no_password() {
    if std::env::var_os("ONLY_LAN").is_none() {
        two_whole_apps(false);
    }
    if std::net::TcpListener::bind(("0.0.0.0", 21119)).is_ok() {
        two_whole_apps(true);
    } else {
        println!("SKIPPED the local network: another copy uses its port");
    }
}

/// In the local network without any server, or else only through one.
fn two_whole_apps(nearby: bool) {
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let data = std::env::temp_dir().join(format!("remotedesk-{}", Uuid::new_v4()));
    thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(remotedesk::relay::run_server(address, data, None))
    });
    let app = || {
        let mut viewer = Viewer::new();
        viewer.app.stop_controller();
        viewer.app.nearby = nearby;
        if !nearby {
            viewer.app.config.server_url = format!("ws://{address}");
        }
        viewer
    };
    let (mut host, mut viewer) = (app(), app());
    fn wait(apps: [&mut Viewer; 2], done: impl Fn(&Viewer, &Viewer) -> bool) {
        let [host, viewer] = apps;
        let start = Instant::now();
        while !done(host, viewer) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "host: {}, viewer: {}",
                host.app.host_status,
                viewer.app.controller_status
            );
            for app in [&mut *host, &mut *viewer] {
                let ctx = app.ctx.clone();
                app.app.poll_network(&ctx);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    host.app.config.display_name = "OFFICE-PC".into();
    viewer.app.config.display_name = "LAPTOP".into();
    viewer.app.config.device_id = Some("ABCD1234EF56".into());
    viewer.app.config.lan_device_id = viewer.app.config.device_id.clone();
    host.app.config.set_password(Some("Right One 1")).unwrap();
    host.app.start_host();
    // Another copy may hold the ports of the local network.
    let expected: &[&str] = if nearby {
        &["在線（僅限區域網路）"]
    } else {
        &["在線", "在線（跨網路）"]
    };
    wait([&mut host, &mut viewer], |host, _| {
        expected.contains(&host.app.host_status.as_str())
    });
    viewer.app.controller_target = host.app.current_id().unwrap().to_owned();

    let saved = |viewer: &Viewer| {
        let store = viewer.app.computers.store.as_ref().unwrap();
        store.computers().unwrap()
    };

    // With the ID alone, the other side is asked and tells what is possible.
    let asked = |host: &Viewer, viewer: &Viewer| {
        host.app.incoming_offer.is_some() && viewer.app.controller_options.is_some()
    };
    viewer.app.connect();
    wait([&mut host, &mut viewer], asked);
    assert_eq!(viewer.app.controller_options, Some((true, true)));

    // Typing the password instead withdraws the question. A wrong one can be
    // corrected.
    viewer.app.controller_secret = "Wrong One 1".into();
    viewer.app.submit_secret();
    wait([&mut host, &mut viewer], |host, viewer| {
        viewer.app.controller_client.is_none() && host.app.host_session.is_none()
    });
    assert!(host.app.incoming_offer.is_none());
    assert!(viewer.app.connecting);
    let status = &viewer.app.controller_status;
    assert!(status.contains("錯誤"), "{status}");
    assert!(saved(&viewer).is_empty());

    // The computer is always listed, the password only if asked to.
    for (typed, remember) in [(true, false), (true, true), (false, true)] {
        if !viewer.app.connecting {
            viewer.app.connect();
        }
        if typed {
            viewer.app.controller_secret = "Right One 1".into();
            viewer.app.remember_password = remember;
            viewer.app.submit_secret();
        }
        // Until pictures arrive and files can be copied in both directions.
        wait([&mut host, &mut viewer], |host, viewer| {
            let session = viewer.app.controller_session_id.as_deref();
            viewer.app.controller_started_at.is_some()
                && lock(&viewer.app.viewer.screen).desktop.0 > 0
                && session.is_some_and(|session| {
                    viewer.app.share.connected(session) && host.app.share.connected(session)
                })
        });
        assert!(!viewer.app.connecting);
        let computers = saved(&viewer);
        assert_eq!(computers.len(), 1);
        assert_eq!(computers[0].name, "OFFICE-PC");
        assert_eq!(computers[0].has_password, remember);
        viewer.app.stop_controller();
        wait([&mut host, &mut viewer], |host, _| {
            host.app.host_session.is_none()
        });
    }

    // Without a password somebody over there has to agree, and that is all.
    host.app.config.set_password(None).unwrap();
    viewer
        .app
        .remember(|store, id| store.set_password(id, None));
    viewer.app.connect();
    wait([&mut host, &mut viewer], asked);
    assert_eq!(viewer.app.controller_options, Some((false, true)));
    let offer = host.app.incoming_offer.clone().unwrap();
    host.app.start_host_auth(offer, true);
    wait([&mut host, &mut viewer], |_, viewer| {
        viewer.app.controller_started_at.is_some()
    });
    assert!(!saved(&viewer)[0].has_password);

    // What the other computer is made of and looks like arrives while
    // connected.
    assert_eq!(viewer.app.controller_lan, Some(nearby));
    let target = viewer.app.controller_target.clone();
    let specs = |viewer: &Viewer| {
        let store = viewer.app.computers.store.as_ref().unwrap();
        store.specs(&target).unwrap()
    };
    let records = |viewer: &Viewer, incoming| {
        let store = viewer.app.history.store.as_ref().unwrap();
        store.list(incoming, 100).unwrap()
    };
    wait([&mut host, &mut viewer], |host, viewer| {
        specs(viewer).is_some()
            && viewer.app.controller_has_wallpaper
            && records(host, true)[0].device_id.is_some()
    });
    assert_eq!(
        specs(&viewer).unwrap().0.system,
        Specs::of_this_computer().system
    );
    assert!(records(&host, true)[0].open && records(&viewer, false)[0].open);
    host.app.stop_host();
    wait([&mut host, &mut viewer], |_, viewer| {
        viewer.app.controller_client.is_none()
    });

    // Both sides remember the same: who, how, and how it went. The question
    // that was withdrawn for the password does not count.
    use Outcome::{Connected, Wrong};
    let how = [false, true, true, true, true].map(Some);
    let went = [Connected, Connected, Connected, Connected, Wrong];
    for (records, name, id) in [
        (records(&host, true), "LAPTOP", "ABCD1234EF56"),
        (records(&viewer, false), "OFFICE-PC", target.as_str()),
    ] {
        assert_eq!(records.len(), 5, "{records:#?}");
        for (record, (how, went)) in records.iter().zip(how.into_iter().zip(went)) {
            assert_eq!((record.by_password, record.outcome), (how, went));
            assert!(!record.open && record.ended.is_some());
            let from_here = name == "OFFICE-PC";
            assert!(
                record.address.is_some() || (nearby && from_here),
                "{record:?}"
            );
            if went == Connected {
                assert_eq!((record.name.as_str(), record.control), (name, true));
                assert_eq!(record.device_id.as_deref(), Some(id));
            }
        }
    }
    assert!(records(&host, false).is_empty() && records(&viewer, true).is_empty());
}

/// Against `wrangler dev` or a deployed service:
/// REMOTEDESK_TEST_SIGNAL=wss://HOST/KEY cargo test --bin open-mydesk server_address -- --ignored
#[test]
#[ignore = "needs REMOTEDESK_TEST_SIGNAL"]
fn a_server_address_is_tried_before_it_is_used() {
    let address = std::env::var("REMOTEDESK_TEST_SIGNAL").unwrap();
    let mut viewer = Viewer::new();
    viewer.app.stop_controller();
    let wait = |viewer: &mut Viewer, done: &dyn Fn(&OpenMyDeskApp) -> bool| {
        let start = Instant::now();
        while !done(&viewer.app) {
            assert!(
                start.elapsed() < Duration::from_secs(25),
                "{}",
                viewer.app.host_status
            );
            let ctx = viewer.ctx.clone();
            viewer.app.poll_network(&ctx);
            assert!(
                !viewer
                    .app
                    .host_status
                    .contains(address.rsplit('/').next().unwrap())
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    let tried = |app: &OpenMyDeskApp| app.server_result.is_some();
    for wrong in ["", &format!("{}/wrong-key", client::server_scope(&address))] {
        viewer.app.server_input = wrong.to_owned();
        viewer.app.check_server();
        wait(&mut viewer, &tried);
        let result = viewer.app.server_result.take();
        assert!(matches!(result, Some(Err(_))), "{wrong}: {result:?}");
        assert!(viewer.app.config.server_url.is_empty());
    }
    viewer.app.server_input = format!(" {address}/ ");
    viewer.app.check_server();
    wait(&mut viewer, &tried);
    assert!(
        matches!(viewer.app.server_result, Some(Ok(_))),
        "{:?}",
        viewer.app.server_result
    );
    assert_eq!(viewer.app.config.server_url, address);
    // It can be reached there without any other step.
    viewer.app.start_host();
    wait(&mut viewer, &|app| app.config.device_id.is_some());
    viewer.app.stop_host();
}

fn hosted(id: &str, started: bool) -> HostSession {
    HostSession {
        session_id: id.into(),
        controller_name: id.into(),
        file_drop: false,
        allow_control: true,
        started_at: started.then(Instant::now),
        authenticated: started,
        in_remote_desktop: false,
        screen_lost: None,
        taking_over: false,
        lock_on_disconnect: false,
        #[cfg(windows)]
        privacy: None,
    }
}

/// An app whose messages to controllers end up in `sent`.
fn hosting(session: HostSession) -> Viewer {
    let mut viewer = Viewer::new();
    viewer.app.host_client = viewer.app.controller_client.take();
    *lock(&viewer.app.host_media.session) = Some(session.session_id.clone());
    lock(&viewer.app.host_media.input).allow(&session.session_id);
    viewer.app.host_session = Some(session);
    viewer
}

#[test]
fn non_file_drop_offer_uses_password_consent_and_preserves_pending_receive_code() {
    let mut viewer = Viewer::new();
    viewer.app.host_client = viewer.app.controller_client.take();
    viewer.app.receiving = true;
    viewer.app.receive_mode = ReceiveMode::P2p;
    viewer.app.file_drop.code = Some("pending-code".into());
    viewer.app.file_drop.used = false;
    viewer.app.config.protected_password = Some("configured-password".into());

    let ctx = viewer.ctx.clone();
    viewer.app.handle_host_event(
        &ctx,
        NetEvent::Server(ServerMessage::SessionOffer {
            session_id: "password-session".into(),
            controller_name: "another computer".into(),
            unattended: false,
            file_drop: false,
            address: None,
            target: None,
        }),
    );

    let offer = viewer.app.incoming_offer.as_ref().unwrap();
    assert!(!offer.file_drop);
    assert_eq!(viewer.app.file_drop.code.as_deref(), Some("pending-code"));
    assert!(!viewer.app.file_drop.used);
    assert!(matches!(
        viewer.sent.try_recv(),
        Ok(Outbound::Control(ClientMessage::SessionOptions {
            password: true,
            confirm: true,
            ..
        }))
    ));
}

#[test]
fn the_rates_are_those_of_the_last_second() {
    let mut traffic = Traffic::default();
    traffic.update(1000, 0);
    traffic.update(5000, 0);
    assert_eq!(traffic.rates, (0.0, 0.0));
    traffic.counted.as_mut().unwrap().0 -= Duration::from_secs(2);
    traffic.update(1000 + 250_000, 25_000);
    let (down, up) = traffic.rates;
    assert!(
        (down - 1e6).abs() < 1e4 && (up - 1e5).abs() < 1e3,
        "{down} {up}"
    );
    // The next session starts to count again.
    traffic.update(10, 25_000);
    assert_eq!(traffic.rates, (0.0, 0.0));
}

#[test]
fn someone_else_cannot_pass_for_a_host_with_a_password() {
    let mut viewer = Viewer::new();
    let app = &mut viewer.app;
    app.controller_started_at = None;
    app.controller_unattended = true;
    app.controller_password = Some("right one".into());
    app.controller_lan = Some(true);
    app.controller_ready = Some(ControllerReady {
        session_id: app.controller_session_id.clone().unwrap(),
        host_message: Vec::new(),
        secret_kind: SecretKind::Confirmed,
    });
    app.answer_host();
    assert!(app.controller_client.is_none());
    assert!(app.controller_status.contains("沒有驗證密碼"));
}

/// The sessions that were told to end, and why.
fn closed(viewer: &mut Viewer) -> Vec<(String, String)> {
    let mut closed = Vec::new();
    while let Ok(message) = viewer.sent.try_recv() {
        if let Outbound::Control(ClientMessage::CloseSession { session_id, reason }) = message {
            closed.push((session_id, reason));
        }
    }
    closed
}

#[test]
fn minimizing_windows_remote_desktop_preserves_the_hosted_session() {
    let mut session = hosted("first", true);
    session.in_remote_desktop = true;
    session.screen_lost = Instant::now().checked_sub(Duration::from_secs(20));
    let mut viewer = hosting(session);

    // RDP is still attached even while Windows stops providing a screen.
    viewer.app.update_remote_desktop_session(true, false);
    assert!(viewer.app.host_session.as_ref().unwrap().screen_lost.is_none());
    assert!(closed(&mut viewer).is_empty());
    assert_eq!(lock(&viewer.app.host_media.session).as_deref(), Some("first"));
}

#[test]
fn windows_remote_desktop_ends_the_hosted_session() {
    let ended = || vec![("first".to_owned(), REMOTE_DESKTOP_REASON.to_owned())];

    // A console session stays connected until someone signs in through RDP.
    let mut viewer = hosting(hosted("first", true));
    viewer.app.update_remote_desktop_session(false, false);
    assert!(closed(&mut viewer).is_empty());
    viewer.app.update_remote_desktop_session(true, false);
    assert_eq!(closed(&mut viewer), ended());
    assert!(viewer.app.host_session.is_none());
    assert!(lock(&viewer.app.host_media.session).is_none());

    // Started inside Remote Desktop, whose window is then closed. Taking
    // over needs longer than noticing that nothing is there any more.
    for taking_over in [false, true] {
        let mut session = hosted("first", true);
        session.in_remote_desktop = true;
        session.taking_over = taking_over;
        let mut viewer = hosting(session);
        viewer.app.update_remote_desktop_session(true, false);
        viewer.app.update_remote_desktop_session(true, true);
        assert!(closed(&mut viewer).is_empty());
        let session = viewer.app.host_session.as_mut().unwrap();
        *session.screen_lost.as_mut().unwrap() -= Duration::from_secs(4);
        viewer.app.update_remote_desktop_session(true, true);
        assert_eq!(closed(&mut viewer).is_empty(), taking_over);
        if taking_over {
            // It worked, but then someone signs in again.
            viewer.app.update_remote_desktop_session(false, false);
            viewer.app.update_remote_desktop_session(true, false);
            assert_eq!(closed(&mut viewer), ended());
        }
    }

    // Nobody loses patience while the password is being typed.
    let mut session = hosted("first", false);
    session.screen_lost = Instant::now().checked_sub(Duration::from_secs(60));
    let mut viewer = hosting(session);
    viewer.app.update_remote_desktop_session(true, true);
    assert!(viewer.app.host_session.is_some());
}

#[test]
fn rdp_handoff_can_start_when_authorization_arrives_after_connecting() {
    let mut session = hosted("first", true);
    session.in_remote_desktop = true;
    let mut viewer = hosting(session);

    assert!(!viewer.app.update_remote_desktop_session(true, false));
    viewer.app.can_take_over.store(true, Ordering::Relaxed);
    assert!(viewer.app.update_remote_desktop_session(true, false));
    assert!(!viewer.app.update_remote_desktop_session(true, false));
    assert!(closed(&mut viewer).is_empty());
}

#[test]
fn the_next_controller_takes_over_only_once_it_is_verified() {
    let offer = |viewer: &mut Viewer, id: &str| {
        let offer = PendingOffer {
            session_id: id.into(),
            controller_name: id.into(),
            unattended: false,
            file_drop: false,
            device_id: "ABCD1234EF56".into(),
        };
        viewer.app.start_host_auth(offer, true);
    };
    let in_control = |viewer: &Viewer| lock(&viewer.app.host_media.session).clone();
    let first = Some("first".to_owned());

    // A wrong code changes nothing for the one in control.
    let mut viewer = hosting(hosted("first", true));
    offer(&mut viewer, "second");
    assert_eq!(in_control(&viewer), first);
    viewer.app.host_auth_deadline = Some(Instant::now());
    viewer.app.expire_pending_auth();
    assert_eq!(
        closed(&mut viewer),
        [("second".to_owned(), "驗證逾時".to_owned())]
    );
    assert_eq!(viewer.app.auth_failures.len(), 1);
    assert_eq!(in_control(&viewer), first);
    let session = viewer.app.host_session.as_ref().unwrap();
    assert_eq!(session.session_id, "first");
    assert!(viewer.app.host_previous.is_none());

    // Claiming to be active without having been verified does not help.
    offer(&mut viewer, "second");
    let active = || {
        NetEvent::Server(ServerMessage::SessionActive {
            session_id: "second".into(),
            allow_control: true,
        })
    };
    let ctx = viewer.ctx.clone();
    viewer.app.handle_host_event(&ctx, active());
    assert_eq!(in_control(&viewer), first);
    assert!(closed(&mut viewer).is_empty());

    // The right one does.
    viewer
        .app
        .handle_host_payload("second", Some(SecurePayload::AuthConfirm));
    viewer.app.handle_host_event(&ctx, active());
    assert_eq!(
        closed(&mut viewer),
        [("first".to_owned(), REPLACED_REASON.to_owned())]
    );
    assert_eq!(in_control(&viewer), Some("second".to_owned()));
    assert!(viewer.app.host_previous.is_none());

    // The transport reports the end of the replaced session afterwards.
    viewer.app.handle_host_event(
        &ctx,
        NetEvent::Server(ServerMessage::SessionEnded {
            session_id: "first".into(),
            reason: "gone".into(),
        }),
    );
    assert_eq!(in_control(&viewer), Some("second".to_owned()));
    assert_eq!(viewer.app.host_status, connected_status(true));

    // Stopping ends both the one in control and the one being verified.
    offer(&mut viewer, "third");
    viewer.app.stop_host();
    let ended = closed(&mut viewer).into_iter().map(|(id, _)| id);
    assert_eq!(ended.collect::<Vec<_>>(), ["third", "second"]);
    assert_eq!(in_control(&viewer), None);
}

#[test]
fn keyboard_stays_local_outside_the_picture_or_window() {
    let mut viewer = Viewer::new();
    let typed = || vec![Event::Text("a".into())];
    let toolbar = Pos2::new(300.0, 10.0);
    assert!(!viewer.app.remote_rect.unwrap().contains(toolbar));
    viewer.button(toolbar, PointerButton::Primary, true);
    viewer.button(toolbar, PointerButton::Primary, false);
    assert!(viewer.frame(typed()).is_empty());

    // A key held while the window loses the focus is let go of.
    viewer.frame(vec![Event::WindowFocused(true)]);
    viewer.frame(vec![key(Key::Enter, true)]);
    let sent = viewer.frame(vec![Event::WindowFocused(false)]);
    assert_eq!(sent, [key_sent(0x0D, false)]);
    assert!(viewer.frame(typed()).is_empty());
}

#[test]
fn controller_can_toggle_lock_on_disconnect_when_allowed() {
    let mut viewer = hosting(hosted("s1", true));
    viewer
        .app
        .handle_host_payload("s1", Some(SecurePayload::SetLockOnDisconnect(true)));
    assert!(viewer.app.host_session.as_ref().unwrap().lock_on_disconnect);
    viewer
        .app
        .handle_host_payload("s1", Some(SecurePayload::SetLockOnDisconnect(false)));
    assert!(!viewer.app.host_session.as_ref().unwrap().lock_on_disconnect);
}

#[test]
fn privacy_toggle_waits_for_the_current_host() {
    let mut viewer = Viewer::new();
    let id = viewer.app.controller_session_id.clone().unwrap();
    viewer.app.toggle_privacy();
    let Outbound::Binary(message) = viewer.sent.try_recv().unwrap() else {
        panic!("expected request");
    };
    let (session, packet) = split_relay_frame(&message).unwrap();
    assert_eq!(session, id);
    assert!(matches!(
        viewer.host.open(session, packet).unwrap(),
        SecurePayload::SetPrivacyMode(true)
    ));
    assert!(!viewer.app.privacy_enabled);
    assert!(viewer.app.privacy_pending.is_some());

    let active = || Some(SecurePayload::PrivacyModeStatus {
        enabled: true,
        failed: false,
        error: None,
    });
    viewer.app.handle_controller_payload("previous", active());
    assert!(!viewer.app.privacy_enabled);
    viewer.app.handle_controller_payload(&id, active());
    assert!(viewer.app.privacy_enabled);
    assert!(viewer.app.privacy_pending.is_none());
    viewer.app.handle_controller_payload(&id, Some(SecurePayload::PrivacyReleasedLocally));
    assert!(!viewer.app.privacy_enabled);
    assert!(viewer.app.privacy_local_notice.is_some());
    assert!(viewer.app.controller_session_id.is_some());
    viewer.app.clear_remote_screen();
    assert!(!viewer.app.privacy_enabled);
}

#[cfg(windows)]
#[test]
fn only_an_authorized_active_controller_can_request_privacy() {
    let id = Uuid::new_v4().to_string();
    let mut viewer = hosting(hosted(&id, true));
    let channel = |host| SecureChannel::from_shared_secret(b"secret", &id, host).unwrap();
    lock(&viewer.app.crypto).insert(id.clone(), channel(true));
    viewer.app.host_session.as_mut().unwrap().allow_control = false;
    viewer.app.handle_host_payload(&id, Some(SecurePayload::SetPrivacyMode(false)));
    assert!(viewer.sent.try_recv().is_err());

    viewer.app.host_session.as_mut().unwrap().allow_control = true;
    viewer.app.handle_host_payload("previous", Some(SecurePayload::SetPrivacyMode(false)));
    assert!(viewer.sent.try_recv().is_err());
    viewer.app.handle_host_payload(&id, Some(SecurePayload::SetPrivacyMode(false)));
    let Outbound::Binary(message) = viewer.sent.try_recv().unwrap() else {
        panic!("expected status");
    };
    let (session, packet) = split_relay_frame(&message).unwrap();
    assert!(matches!(
        channel(false).open(session, packet).unwrap(),
        SecurePayload::PrivacyModeStatus { enabled: false, failed: false, error: None }
    ));
}
