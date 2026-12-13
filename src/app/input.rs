//! The keyboard and mouse of a session, on the way to the other computer.
use super::*;

impl RemoteDeskApp {
    pub(crate) fn forward_controller_input(&mut self, ctx: &egui::Context) {
        let Some(session_id) = self.controller_session_id.clone() else {
            return;
        };
        if !self.controller_allow_control
            || self.controller_started_at.is_none()
            || self.computers.showing.is_some()
        {
            return;
        }
        self.forward_strokes(&session_id);
        let events = ctx.input(|input| input.events.clone());
        let has_ime_event = events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Ime(
                    egui::ImeEvent::Preedit { .. }
                        | egui::ImeEvent::Commit(_)
                        | egui::ImeEvent::DeleteSurrounding { .. }
                )
            )
        });
        let has_ime_commit = events
            .iter()
            .any(|event| matches!(event, egui::Event::Ime(egui::ImeEvent::Commit(_))));
        let window_focused = ctx.input(|input| input.focused);
        let mut pointer = None;
        for event in events {
            // Fast mice report many positions per redraw. Only the last one
            // before anything else happens matters.
            if !matches!(event, egui::Event::PointerMoved(_)) {
                self.send_pointer(pointer.take());
            }
            match event {
                egui::Event::WindowFocused(focused) => {
                    if !focused {
                        self.ime_composing = false;
                        self.release_controller_inputs();
                    }
                    self.remote_focus = focused;
                }
                egui::Event::PointerMoved(position) => {
                    let inside = self.over_remote(position);
                    if (window_focused && inside) || !self.forwarded_mouse.is_empty() {
                        pointer = Some(position);
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let mapped = match button {
                        egui::PointerButton::Primary => Some(MouseButton::Left),
                        egui::PointerButton::Secondary => Some(MouseButton::Right),
                        egui::PointerButton::Middle => Some(MouseButton::Middle),
                        _ => None,
                    };
                    if let Some(button) = mapped {
                        let inside = self.over_remote(pos);
                        if pressed {
                            // Elsewhere, the keyboard belongs to this window again.
                            self.remote_focus = inside;
                        }
                        if inside || (!pressed && self.forwarded_mouse.contains(&button)) {
                            if pressed {
                                self.forwarded_mouse.insert(button);
                                self.typing_spot = Some(pos);
                                if let Some((x, y)) = self.map_remote_point(pos) {
                                    self.send_input(InputAction::PointerMove { x, y });
                                }
                            } else {
                                self.forwarded_mouse.remove(&button);
                            }
                            self.send_input(InputAction::MouseButton { button, pressed });
                        }
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    let pointer = ctx.input(|i| i.pointer.hover_pos());
                    if pointer.is_some_and(|p| self.remote_rect.is_some_and(|r| r.contains(p))) {
                        // A notch of a wheel is one line. Positive steps scroll
                        // down and right on the host, the opposite of egui.
                        self.wheel_rest -= match unit {
                            egui::MouseWheelUnit::Point => delta / 50.0,
                            _ => delta,
                        };
                        let steps = self.wheel_rest.round();
                        if steps != egui::Vec2::ZERO {
                            self.wheel_rest -= steps;
                            self.send_input(InputAction::Scroll {
                                horizontal: steps.x as i32,
                                vertical: steps.y as i32,
                            });
                        }
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    let now_composing = !text.is_empty();
                    if now_composing && !self.ime_composing {
                        let focused = self.remote_focus;
                        self.release_controller_inputs();
                        self.remote_focus = focused;
                    }
                    self.ime_composing = now_composing;
                    self.composing = text;
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    if !text.is_empty() && self.remote_focus {
                        self.send_input(InputAction::Text { value: text });
                    }
                    self.ime_composing = false;
                    self.composing.clear();
                }
                egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { .. }) => {
                    self.ime_composing = true;
                }
                egui::Event::Ime(_) => {}
                egui::Event::Text(text)
                    if !text.is_empty()
                        && !has_ime_commit
                        && !self.ime_composing
                        && !self.bare_keys
                        && self.remote_focus =>
                {
                    self.send_input(InputAction::Text { value: text });
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let raw = self.bare_keys;
                    // Bare keys are those that were pressed, not what they mean
                    // in the layout of this computer.
                    let key = physical_key.filter(|_| raw).unwrap_or(key);
                    if let Some(vk) = key_to_vk(key) {
                        if is_modifier_vk(vk) {
                            continue;
                        }
                        // Whatever else happens, no key may stay held down.
                        if !pressed {
                            if self.forwarded_keys.remove(&vk) {
                                self.send_input(InputAction::Key {
                                    virtual_key: vk,
                                    pressed: false,
                                });
                            }
                            continue;
                        }
                        if self.ime_composing || has_ime_event || !self.remote_focus {
                            continue;
                        }
                        // Without a shared clipboard, at least text gets across.
                        if key == egui::Key::V
                            && modifiers.command_only()
                            && !self.share.connected(&session_id)
                        {
                            if let Some(value) = remotedesk::clipboard::text() {
                                // Typed while Ctrl is down it would be shortcuts.
                                self.forward_modifier_changes(egui::Modifiers::NONE);
                                self.send_input(InputAction::Text { value });
                            }
                            continue;
                        }
                        let text_key = is_text_key(key);
                        let shortcut = modifiers.ctrl || modifiers.alt || modifiers.command;
                        if text_key && !shortcut && !raw {
                            continue;
                        }
                        // Sent again while held: injected keys do not repeat.
                        self.forwarded_keys.insert(vk);
                        self.send_input(InputAction::Key {
                            virtual_key: vk,
                            pressed: true,
                        });
                    }
                }
                egui::Event::ModifiersChanged(modifiers) => {
                    if self.ime_composing || has_ime_event || !self.remote_focus {
                        continue;
                    }
                    self.forward_modifier_changes(modifiers);
                }
                _ => {}
            }
        }
        self.send_pointer(pointer);
        if !self.ime_composing {
            self.local_ime_text.clear();
        }
        if self.controller_started_at.is_some()
            && self
                .last_ping_sent
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.send_controller_control(ClientMessage::Ping);
            self.last_ping_sent = Some(Instant::now());
        }
        let _ = session_id;
        if std::mem::take(&mut self.refocus) {
            self.remote_focus = true;
        }
    }

    /// Whether the keyboard belongs to the other computer.
    pub(crate) fn typing_remotely(&self) -> bool {
        self.remote_focus && self.page == Page::Control && self.controller_started_at.is_some()
    }

    /// Whether something there belongs to the remote desktop, and not to the bar
    /// that lies over it.
    pub(crate) fn over_remote(&self, position: Pos2) -> bool {
        // Menus and windows lie above the picture.
        let layer = self.ctx.layer_id_at(position);
        self.remote_rect.is_some_and(|rect| rect.contains(position))
            && !self.session_bar.is_some_and(|bar| bar.contains(position))
            && layer.is_none_or(|layer| layer.order == egui::Order::Background)
    }

    pub(crate) fn use_bare_keys(&mut self, bare: bool) {
        // No key stays held that the other way of typing would not release.
        self.release_controller_inputs();
        self.ime_composing = false;
        self.composing.clear();
        self.bare_keys = bare;
        self.remote_focus = true;
        self.refocus = true;
    }

    /// Has Windows give all keys to the other computer, for as long as its
    /// picture is what the person at this one works with.
    pub(crate) fn hold_keyboard(&mut self, ctx: &egui::Context) {
        let session = self.controller_started_at.is_some() && self.controller_allow_control;
        if !session || !self.bare_keys {
            self.grab = None;
            return;
        }
        let used = self.typing_remotely()
            && self.computers.showing.is_none()
            && self.incoming_offer.is_none()
            && ctx.input(|input| input.focused);
        if self.grab.is_none() && used {
            let ctx = ctx.clone();
            self.grab = Grab::start(move || ctx.request_repaint());
        }
        match &self.grab {
            Some(grab) if used => grab.hold(),
            Some(grab) => grab.let_go(),
            None => {}
        }
    }

    /// What was typed since the last time.
    pub(crate) fn forward_strokes(&mut self, session_id: &str) {
        let Some(grab) = &self.grab else { return };
        for (key, pressed) in grab.strokes.try_iter().collect::<Vec<_>>() {
            self.forward_stroke(session_id, key, pressed);
        }
    }

    pub(crate) fn forward_stroke(&mut self, session_id: &str, virtual_key: u16, pressed: bool) {
        if !pressed {
            if !self.forwarded_keys.remove(&virtual_key) {
                return;
            }
        } else if !self.remote_focus {
            return;
        } else {
            let control = [0x11, 0xA2, 0xA3].map(|key| self.forwarded_keys.contains(&key));
            let paste = virtual_key == 0x56 && control.contains(&true);
            // Without a shared clipboard, at least text gets across.
            if paste && !self.share.connected(session_id) {
                if let Some(value) = remotedesk::clipboard::text() {
                    // Typed while Ctrl is down it would be shortcuts.
                    self.release_controller_inputs();
                    self.remote_focus = true;
                    self.send_input(InputAction::Text { value });
                }
                return;
            }
            self.forwarded_keys.insert(virtual_key);
        }
        self.send_input(InputAction::Key {
            virtual_key,
            pressed,
        });
    }

    pub(crate) fn send_pointer(&mut self, position: Option<Pos2>) {
        if let Some((x, y)) = position.and_then(|p| self.map_remote_point(p)) {
            self.send_input(InputAction::PointerMove { x, y });
        }
    }

    pub(crate) fn map_remote_point(&self, point: Pos2) -> Option<(u32, u32)> {
        let rect = self.remote_rect?;
        let desktop = lock(&self.viewer.screen).desktop;
        if rect.width() <= 0.0 || rect.height() <= 0.0 || desktop.0 == 0 || desktop.1 == 0 {
            return None;
        }
        let x = ((point.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let y = ((point.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        Some((
            (x * desktop.0.saturating_sub(1) as f32).round() as u32,
            (y * desktop.1.saturating_sub(1) as f32).round() as u32,
        ))
    }

    pub(crate) fn forward_modifier_changes(&mut self, modifiers: egui::Modifiers) {
        for (vk, current, previous) in [
            (0x11, modifiers.ctrl, self.forwarded_modifiers.ctrl),
            (0x10, modifiers.shift, self.forwarded_modifiers.shift),
            (0x12, modifiers.alt, self.forwarded_modifiers.alt),
            (0x5b, modifiers.mac_cmd, self.forwarded_modifiers.mac_cmd),
        ] {
            if current != previous {
                let pressed = current;
                if pressed {
                    self.forwarded_keys.insert(vk);
                } else {
                    self.forwarded_keys.remove(&vk);
                }
                self.send_input(InputAction::Key {
                    virtual_key: vk,
                    pressed,
                });
            }
        }
        self.forwarded_modifiers = modifiers;
    }

    pub(crate) fn send_input(&mut self, action: InputAction) {
        let Some(session_id) = self.controller_session_id.clone() else {
            return;
        };
        self.send_to_host(&session_id, &SecurePayload::Input(action));
    }

    pub(crate) fn release_controller_inputs(&mut self) {
        let Some(session_id) = self.controller_session_id.clone() else {
            self.forwarded_keys.clear();
            self.forwarded_mouse.clear();
            self.forwarded_modifiers = egui::Modifiers::default();
            return;
        };
        let keys = std::mem::take(&mut self.forwarded_keys);
        for virtual_key in keys {
            let _ = self.send_input(InputAction::Key {
                virtual_key,
                pressed: false,
            });
        }
        let buttons = std::mem::take(&mut self.forwarded_mouse);
        for button in buttons {
            let _ = self.send_input(InputAction::MouseButton {
                button,
                pressed: false,
            });
        }
        self.forwarded_modifiers = egui::Modifiers::default();
        self.remote_focus = false;
        let _ = session_id;
    }
}

pub(crate) fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

pub(crate) fn is_text_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::A
            | egui::Key::B
            | egui::Key::C
            | egui::Key::D
            | egui::Key::E
            | egui::Key::F
            | egui::Key::G
            | egui::Key::H
            | egui::Key::I
            | egui::Key::J
            | egui::Key::K
            | egui::Key::L
            | egui::Key::M
            | egui::Key::N
            | egui::Key::O
            | egui::Key::P
            | egui::Key::Q
            | egui::Key::R
            | egui::Key::S
            | egui::Key::T
            | egui::Key::U
            | egui::Key::V
            | egui::Key::W
            | egui::Key::X
            | egui::Key::Y
            | egui::Key::Z
            | egui::Key::Num0
            | egui::Key::Num1
            | egui::Key::Num2
            | egui::Key::Num3
            | egui::Key::Num4
            | egui::Key::Num5
            | egui::Key::Num6
            | egui::Key::Num7
            | egui::Key::Num8
            | egui::Key::Num9
            | egui::Key::Space
            | egui::Key::Comma
            | egui::Key::Period
            | egui::Key::Minus
            | egui::Key::Equals
            | egui::Key::Semicolon
            | egui::Key::Slash
            | egui::Key::Backslash
            | egui::Key::Quote
            | egui::Key::Backtick
            | egui::Key::OpenBracket
            | egui::Key::CloseBracket
    )
}

pub(crate) fn key_to_vk(key: egui::Key) -> Option<u16> {
    use egui::Key;
    Some(match key {
        Key::ArrowUp => 0x26,
        Key::ArrowDown => 0x28,
        Key::ArrowLeft => 0x25,
        Key::ArrowRight => 0x27,
        Key::Escape => 0x1B,
        Key::Tab => 0x09,
        Key::Backspace => 0x08,
        Key::Enter => 0x0D,
        Key::Space => 0x20,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::ShiftLeft => 0xA0,
        Key::ShiftRight => 0xA1,
        Key::ControlLeft => 0xA2,
        Key::ControlRight => 0xA3,
        Key::AltLeft => 0xA4,
        Key::AltRight => 0xA5,
        Key::SuperLeft => 0x5B,
        Key::SuperRight => 0x5C,
        Key::Colon | Key::Semicolon => 0xBA,
        Key::Equals | Key::Plus => 0xBB,
        Key::Comma => 0xBC,
        Key::Minus => 0xBD,
        Key::Period => 0xBE,
        Key::Slash | Key::Questionmark => 0xBF,
        Key::Backtick => 0xC0,
        Key::IntlBackslash => 0xE2,
        Key::OpenBracket | Key::OpenCurlyBracket => 0xDB,
        Key::Backslash | Key::Pipe => 0xDC,
        Key::CloseBracket | Key::CloseCurlyBracket => 0xDD,
        Key::Quote => 0xDE,
        _ => return None,
    })
}
