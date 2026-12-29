//! Controlling another computer.
use super::*;

impl OpenMyDeskApp {
    /// Connects to `controller_target`. Without a remembered password this asks
    /// the other side to confirm, while the password can be typed instead.
    pub(crate) fn connect(&mut self) {
        if let Ok(target) = peers::normalize_id(&self.controller_target) {
            self.controller_target = target;
        }
        self.controller_options = None;
        self.controller_lan = None;
        self.controller_password = self.saved_password();
        self.controller_unattended = self.controller_password.is_some();
        self.remember_password = self.controller_unattended;
        self.start_controller();
    }

    /// The password that was typed into the dialog. Nothing at all asks the
    /// other side to confirm once more.
    pub(crate) fn submit_secret(&mut self) {
        let typed = std::mem::take(&mut self.controller_secret);
        if self.controller_ready.as_ref().is_some_and(|ready| {
            matches!(
                ready.secret_kind,
                remotedesk::protocol::SecretKind::OneTimeCode
            )
        }) {
            if !typed.trim().is_empty() {
                if self.controller_lan == Some(true) || self.direct_peer.is_some() {
                    self.authenticate_controller(&typed.trim().to_uppercase());
                } else {
                    self.controller_secret = typed;
                    self.controller_status = self
                        .t(
                            "正在建立連線，請稍後再送出驗證碼",
                            "Connecting, please wait before sending code",
                        )
                        .to_owned();
                }
            }
            return;
        }
        if typed.is_empty() && self.controller_client.is_some() {
            return;
        }
        if self.controller_client.is_some() {
            self.stop_controller();
        }
        self.controller_unattended = !typed.is_empty();
        self.controller_password = Some(typed).filter(|typed| !typed.is_empty());
        self.start_controller();
    }

    pub(crate) fn cancel_connecting(&mut self) {
        if self.controller_client.is_some() {
            self.stop_controller();
        }
        self.connecting = false;
        self.controller_password = None;
        self.controller_secret.clear();
        self.controller_status = self.t("尚未連線", "Not connected").to_owned();
    }

    pub(crate) fn saved_password(&self) -> Option<String> {
        let store = self.computers.store.as_ref()?;
        let password = store.password(&self.controller_target);
        password.ok().flatten()
    }

    pub(crate) fn start_controller(&mut self) {
        if self.controller_client.is_some() {
            return;
        }
        let target = match peers::normalize_id(&self.controller_target) {
            Ok(id) => id,
            Err(error) => {
                self.controller_status = error.to_string();
                return;
            }
        };
        let own = [&self.config.lan_device_id, &self.config.device_id];
        if own.into_iter().flatten().any(|id| *id == target) {
            self.controller_status = self
                .t("請輸入另一台電腦的 ID", "Enter another computer's ID")
                .into();
            return;
        }
        self.computers.last_refresh = None;
        self.direct_peer = None;
        self.controller_target = target.clone();
        self.controller_status = self.t("正在連線…", "Connecting…").to_owned();
        self.controller_session_id = None;
        self.controller_ready = None;
        self.controller_started_at = None;
        self.controller_allow_control = false;
        self.controller_authenticated = false;
        self.relay_rtt_ms = None;
        self.controller_secret.clear();
        self.controller_hello = None;
        self.controller_about = None;
        self.controller_wallpaper = None;
        self.controller_has_wallpaper = false;
        let attempt = Uuid::new_v4().to_string();
        let name = self.computer_name(&target).unwrap_or_default();
        let by_password = self.controller_unattended;
        self.history.note(|history| {
            history.begin(&attempt, false, &name, Some(&target), None)?;
            if by_password {
                history.method(&attempt, true)?;
            }
            Ok(())
        });
        self.controller_attempt = Some(attempt);
        self.controller_used_password = None;
        self.connecting = true;
        if !self.controller_unattended {
            self.controller_options = None;
        }
        self.clear_remote_screen();
        let server = &self.config.server_url;
        let client = client::spawn_controller(
            self.nearby && self.controller_lan != Some(false),
            (!server.is_empty()).then(|| server.clone()),
            target,
            self.config.display_name.clone(),
            self.controller_unattended,
        );
        self.controller_client = Some(self.viewer.attach(
            client,
            self.crypto.clone(),
            self.share.clone(),
            self.ctx.clone(),
        ));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            None,
            "本機使用者",
            "connection_requested",
            None,
        );
    }

    pub(crate) fn stop_controller(&mut self) {
        if let Some(result) = self.viewer.stop_recording() {
            match result {
                Ok(path) => {
                    self.notice = if self.en() {
                        format!("Saved recording: {}", path.display())
                    } else {
                        format!("已儲存錄影：{}", path.display())
                    }
                }
                Err(error) => {
                    self.notice = if self.en() {
                        format!("Failed to save recording: {error:#}")
                    } else {
                        format!("儲存錄影失敗：{error:#}")
                    }
                }
            }
        }
        *lock(&self.viewer.audio) = None;
        self.lock_remote_on_disconnect = false;
        self.end_attempt(
            Outcome::Cancelled,
            self.t("由這台電腦中斷", "Disconnected by this computer"),
        );
        self.release_controller_inputs();
        self.leave_share();
        self.clear_crypto_for_controller();
        if let Some(session_id) = self.controller_session_id.clone() {
            self.send_controller_control(ClientMessage::CloseSession {
                session_id,
                reason: self.t("控制端中斷", "Disconnected by controller").to_owned(),
            });
        }
        if let Some(client) = self.controller_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
        self.controller_session_id = None;
        self.controller_ready = None;
        self.controller_started_at = None;
        self.controller_allow_control = false;
        self.controller_authenticated = false;
        self.clear_remote_screen();
        self.controller_status = self.t("已中斷", "Disconnected").to_owned();
        self.direct_peer = None;
        self.clear_crypto_for_controller();
    }

    /// Only the first call for an attempt counts, so a reason goes before
    /// `stop_controller`.
    pub(crate) fn end_attempt(&mut self, outcome: Outcome, reason: &str) {
        if let Some(attempt) = self.controller_attempt.take() {
            self.history
                .note(|history| history.end(&attempt, outcome, reason));
        }
    }

    pub(crate) fn fail_controller(&mut self, outcome: Outcome, reason: String) {
        self.end_attempt(outcome, &reason);
        self.stop_controller();
        self.controller_status = reason;
    }

    pub(crate) fn handle_controller_event(&mut self, event: NetEvent) {
        match event {
            NetEvent::DirectConnected(peer) => {
                self.direct_peer = Some(peer.to_string());
                if let Some(attempt) = &self.controller_attempt {
                    let address = peer.ip().to_string();
                    self.history
                        .note(|history| history.address(attempt, &address));
                }
                self.controller_status = self
                    .t("已連通，驗證中…", "Connected, authenticating…")
                    .into();
            }
            NetEvent::DirectRtt(ms) => self.relay_rtt_ms = Some(ms),
            NetEvent::Found { lan } => self.controller_lan = Some(lan),
            NetEvent::Unreachable(reason) => self.fail_controller(Outcome::Failed, reason),
            NetEvent::Stopped => {}
            NetEvent::Status(status) => {
                if self.controller_client.is_some() {
                    if status.contains("重連") || status.contains("中斷") {
                        self.controller_status = self.t("重連中…", "Reconnecting…").to_owned();
                        self.release_controller_inputs();
                    } else {
                        self.controller_status = status;
                    }
                }
            }
            NetEvent::Server(message) => match message {
                ServerMessage::SessionWaiting { session_id } => {
                    self.controller_session_id = Some(session_id);
                    self.controller_status = self
                        .t("等待被控端確認", "Waiting for remote confirmation")
                        .to_owned();
                }
                ServerMessage::SessionAccepted {
                    session_id,
                    allow_control,
                } => {
                    self.controller_session_id = Some(session_id);
                    self.controller_allow_control = allow_control;
                    self.controller_status = self
                        .t("已接受，等待驗證", "Accepted, authenticating")
                        .to_owned();
                }
                ServerMessage::SessionOptions {
                    session_id,
                    password,
                    confirm,
                } => {
                    if self.controller_session_id.as_ref() == Some(&session_id) {
                        self.controller_options = Some((password, confirm));
                    }
                }
                ServerMessage::SessionReady {
                    session_id,
                    host_pake_message,
                    secret_kind,
                } => {
                    if let Some(attempt) = &self.controller_attempt {
                        let by_password = matches!(secret_kind, SecretKind::Password);
                        self.history
                            .note(|history| history.method(attempt, by_password));
                    }
                    self.controller_session_id = Some(session_id.clone());
                    self.controller_ready = Some(ControllerReady {
                        session_id,
                        host_message: host_pake_message,
                        secret_kind,
                    });
                    self.controller_status = self.t("驗證中", "Authenticating").to_owned();
                }
                ServerMessage::SessionActive {
                    session_id,
                    allow_control,
                } => {
                    if !self.controller_authenticated
                        || self.controller_session_id.as_deref() != Some(&session_id)
                    {
                        return;
                    }
                    self.controller_session_id = Some(session_id);
                    self.controller_allow_control = allow_control;
                    self.controller_started_at = Some(Instant::now());
                    self.connecting = false;
                    self.controller_status = self.t("已連線", "Connected").to_owned();
                    self.remember(|store, id| store.connected(id));
                    if let Some(password) = self.controller_used_password.take() {
                        let keep = self.remember_password.then_some(password);
                        self.remember(|store, id| store.set_password(id, keep.as_deref()));
                    }
                    if let Some(attempt) = &self.controller_attempt {
                        self.history
                            .note(|history| history.connected(attempt, allow_control));
                    }
                    self.join_share();
                    self.introduce();
                    // Control works at once, without clicking the picture first.
                    self.remote_focus = allow_control;
                    self.ime_composing = false;
                    self.last_ping_sent = None;
                    let _ = audit::log_event(
                        self.config.device_id.as_deref(),
                        self.controller_session_id.as_deref(),
                        "本機使用者",
                        if allow_control {
                            "connected_control"
                        } else {
                            "connected_view_only"
                        },
                        None,
                    );
                }
                ServerMessage::SessionRejected { session_id, reason } => {
                    self.fail_controller(Outcome::Rejected, reason);
                    self.controller_ready = None;
                    self.controller_session_id = None;
                    self.clear_crypto(&session_id);
                    let _ = audit::log_event(
                        self.config.device_id.as_deref(),
                        Some(&session_id),
                        "被控端",
                        "rejected",
                        None,
                    );
                }
                ServerMessage::SessionEnded { session_id, reason } => {
                    self.fail_controller(Outcome::Failed, reason);
                    self.controller_started_at = None;
                    self.controller_ready = None;
                    self.release_controller_inputs();
                    self.clear_crypto(&session_id);
                }
                ServerMessage::DeviceOffline {
                    device_id,
                    last_seen_utc,
                } => {
                    let seen = last_seen_utc
                        .as_deref()
                        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                        .map(|time| time.with_timezone(&chrono::Local).format("%Y/%m/%d %H:%M"))
                        .map(|time| format!("，最後上線：{time}"))
                        .unwrap_or_default();
                    let reason = if self.en() {
                        format!(
                            "Connection failed: {device_id} was not found on LAN or server{seen}. Verify the ID and make sure the app is running."
                        )
                    } else {
                        format!(
                            "連線失敗：區域網路和伺服器都找不到 {device_id}{seen}。請確認 ID 正確，對方也已開啟程式"
                        )
                    };
                    self.fail_controller(Outcome::Failed, reason);
                }
                ServerMessage::Busy { device_id } => {
                    let reason = if self.en() {
                        format!("Device {device_id} is currently in a session")
                    } else {
                        format!("裝置 {device_id} 正在使用中")
                    };
                    self.fail_controller(Outcome::Failed, reason);
                }
                ServerMessage::VersionMismatch { .. } => {
                    let reason = self.t(
                        "協調服務與桌面程式版本不相容，請同步更新到 P2P 版本",
                        "Server and app versions are incompatible; please update both.",
                    );
                    self.fail_controller(Outcome::Failed, reason.into());
                }
                ServerMessage::DeviceStatus {
                    online,
                    last_seen_utc,
                    ..
                } => {
                    self.controller_status = if online {
                        self.t("裝置在線", "Device online").to_owned()
                    } else if self.en() {
                        format!(
                            "Device offline, last seen: {}",
                            last_seen_utc.unwrap_or_else(|| "Unknown".to_owned())
                        )
                    } else {
                        format!(
                            "裝置離線，最後上線：{}",
                            last_seen_utc.unwrap_or_else(|| "未知".to_owned())
                        )
                    };
                }
                ServerMessage::Error { message } => {
                    self.fail_controller(Outcome::Failed, message);
                }
                ServerMessage::Pong => {
                    let signal_rtt = self
                        .last_ping_sent
                        .take()
                        .map(|sent| sent.elapsed().as_millis() as u64);
                    if self.controller_lan == Some(true) {
                        self.relay_rtt_ms = signal_rtt;
                    }
                }
                ServerMessage::Registered { .. }
                | ServerMessage::PeerEndpoint { .. }
                | ServerMessage::SessionOffer { .. }
                | ServerMessage::PakeMessage { .. } => {}
            },
            NetEvent::Binary(_) => {}
        }
    }

    /// Once the way to the host is open, proves to know the password, or that
    /// someone over there agreed to exactly this session.
    pub(crate) fn answer_host(&mut self) {
        let reachable = self.controller_lan == Some(true) || self.direct_peer.is_some();
        let Some(ready) = self.controller_ready.as_ref().filter(|_| reachable) else {
            return;
        };
        match ready.secret_kind {
            SecretKind::Password => {
                if let Some(password) = self.controller_password.take() {
                    self.authenticate_controller(&password);
                    self.controller_used_password = Some(password);
                }
            }
            SecretKind::Confirmed if !self.controller_unattended => {
                let secret = confirmed_secret(&ready.session_id);
                self.authenticate_controller(&secret);
            }
            // Whoever is asked for the password must prove to know it.
            SecretKind::Confirmed => {
                let reason = self
                    .t("連線失敗：對方沒有驗證密碼", "Connection failed: remote computer has no password")
                    .to_owned();
                self.fail_controller(Outcome::Failed, reason);
            }
            SecretKind::OneTimeCode => {
                self.controller_status = self
                    .t("請輸入被控端顯示的驗證碼", "Enter the verification code shown on the remote PC")
                    .to_owned();
            }
        }
    }

    pub(crate) fn authenticate_controller(&mut self, secret: &str) {
        let Some(ready) = self.controller_ready.take() else {
            return;
        };
        let (id_a, id_b) = pake_identities(&ready.session_id, &self.controller_target);
        let (state, client_message) = Spake2::<Ed25519Group>::start_a(
            &Password::new(secret.as_bytes()),
            &Identity::new(&id_a),
            &Identity::new(&id_b),
        );
        let shared_secret = match state.finish(&ready.host_message) {
            Ok(secret) => secret,
            Err(error) => {
                self.controller_status = format!("驗證程序失敗：{error}");
                return;
            }
        };
        match SecureChannel::from_shared_secret(&shared_secret, &ready.session_id, false) {
            Ok(channel) => {
                self.crypto
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(ready.session_id.clone(), channel);
                self.send_controller_control(ClientMessage::PakeMessage {
                    session_id: ready.session_id,
                    message: client_message,
                });
                self.controller_status = self.t("驗證中…", "Authenticating…").to_owned();
            }
            Err(error) => {
                self.controller_status = if self.en() {
                    format!("Failed to create secure session: {error:#}")
                } else {
                    format!("建立加密工作階段失敗：{error:#}")
                };
            }
        }
    }

    pub(crate) fn handle_controller_payload(
        &mut self,
        session_id: &str,
        payload: Option<SecurePayload>,
    ) {
        match payload {
            Some(SecurePayload::AuthChallenge) => {
                if self.send_to_host(session_id, &SecurePayload::AuthConfirm) {
                    self.controller_authenticated = true;
                    self.controller_status = self
                        .t("驗證成功，等待畫面", "Authenticated, waiting for screen")
                        .to_owned();
                    if self.viewer.can_decode.load(Ordering::Relaxed) {
                        self.send_to_host(session_id, &SecurePayload::VideoReady);
                    }
                }
            }
            Some(SecurePayload::PrivacyModeStatus { enabled, failed, error })
                if self.controller_session_id.as_deref() == Some(session_id)
                    && self.controller_started_at.is_some()
                    && self.controller_allow_control =>
            {
                self.privacy_enabled = enabled;
                self.privacy_pending = None;
                self.privacy_failed = failed;
                self.privacy_error = error;
            }
            Some(SecurePayload::PrivacyReleasedLocally)
                if self.controller_session_id.as_deref() == Some(session_id)
                    && self.controller_started_at.is_some() =>
            {
                self.privacy_enabled = false;
                self.privacy_local_notice = Some(Instant::now());
            }
            Some(_) => {}
            None => {
                if self.controller_used_password.take().is_some() {
                    // It was changed over there, so ask the next time.
                    self.remember(|store, id| store.set_password(id, None));
                }
                self.send_controller_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: self.t("密碼錯誤", "Wrong password").to_owned(),
                });
                // The coordination service does not report back what was closed here.
                self.end_attempt(Outcome::Wrong, self.t("密碼錯誤", "Wrong password"));
                self.stop_controller();
                self.controller_status = self
                    .t("密碼錯誤，請再試一次", "Wrong password, please try again")
                    .to_owned();
            }
        }
    }

    /// Tells the host who this is, and keeps what the host told.
    pub(crate) fn introduce(&mut self) {
        // Versions that say nothing themselves might not bear this message.
        let spoke = self.controller_hello.is_some() || self.controller_about.is_some();
        let (Some(session), true) = (
            self.controller_session_id.clone(),
            self.controller_started_at.is_some() && spoke,
        ) else {
            return;
        };
        let about = self.controller_about.as_ref();
        if let Some(specs) = about.and_then(|about| about.specs.clone()) {
            self.remember(|store, id| store.set_specs(id, &specs));
        }
        if let Some(jpeg) = self.controller_wallpaper.take() {
            self.controller_has_wallpaper = true;
            self.remember(|store, id| store.set_thumbnail(id, &jpeg));
            self.computers.thumbnails.remove(&self.controller_target);
        }
        let id = self.current_id().map(str::to_owned);
        if let (Some(client), Some(_)) = (&self.controller_client, &id) {
            let about = share::about_message(&About {
                device_id: id,
                specs: None,
                ..About::default()
            });
            media::send(&self.crypto, &client.outbound, &session, &about);
        }
    }

    /// Starts to copy and paste once the session is active and the host told
    /// that it can. Either may come first.
    pub(crate) fn join_share(&mut self) {
        let (Some(name), Some(session), true) = (
            self.controller_hello.clone(),
            self.controller_session_id.clone(),
            self.controller_started_at.is_some(),
        ) else {
            return;
        };
        self.remember(|store, id| store.suggest_name(id, &name));
        if let Some(attempt) = &self.controller_attempt
            && self.computer_name(&self.controller_target).as_ref() == Some(&name)
        {
            let name = Some(name.as_str());
            self.history
                .note(|history| history.identify(attempt, name, None));
        }
        if let Some(client) = &self.controller_client
            && self.controller_allow_control
        {
            let send = share_sender(&self.crypto, &client.outbound, &session);
            // Files are often copied first and the connection made after.
            self.share.connect(&session, send, true);
        }
    }

    pub(crate) fn leave_share(&mut self) {
        if let Some(session) = &self.controller_session_id {
            self.share.disconnect(session);
        }
    }

    /// Runs `action` on the list of computers, whose errors appear above it.
    pub(crate) fn remember(&mut self, action: impl FnOnce(&PeerStore, &str) -> Result<()>) {
        if let Some(store) = &self.computers.store
            && let Err(error) = action(store, &self.controller_target)
        {
            self.computers.message = format!("儲存電腦失敗：{error:#}");
        }
    }

    pub(crate) fn clear_remote_screen(&mut self) {
        self.viewer = Arc::default();
        self.privacy_enabled = false;
        self.privacy_pending = None;
        self.privacy_failed = false;
        self.privacy_error = None;
        self.privacy_local_notice = None;
        self.video_painter.clear();
        self.jpeg_texture = None;
        self.cursor_texture = None;
    }

    pub(crate) fn send_controller_control(&self, message: ClientMessage) {
        if let Some(client) = &self.controller_client {
            let _ = client.outbound.send(Outbound::Control(message));
        }
    }

    pub(crate) fn send_controller_payload(&self, payload: &SecurePayload) {
        if let (Some(session_id), Some(client)) =
            (&self.controller_session_id, &self.controller_client)
        {
            crate::media::send_payload(&self.crypto, &client.outbound, session_id, payload);
        }
    }

    pub(crate) fn toggle_privacy(&mut self) {
        let request = SecurePayload::SetPrivacyMode(!self.privacy_enabled);
        self.privacy_failed = !self.controller_session_id.as_deref()
            .is_some_and(|id| self.send_to_host(id, &request));
        self.privacy_pending = (!self.privacy_failed).then(Instant::now);
        self.privacy_error = None;
    }

    pub(crate) fn send_to_host(&self, session_id: &str, payload: &SecurePayload) -> bool {
        self.controller_client.as_ref().is_some_and(|client| {
            media::send_payload(&self.crypto, &client.outbound, session_id, payload)
        })
    }

    pub(crate) fn maybe_ping(&mut self) {
        if self.controller_started_at.is_some()
            && self
                .last_ping_sent
                .is_none_or(|sent| sent.elapsed() > Duration::from_secs(2))
        {
            self.send_controller_control(ClientMessage::Ping);
            self.last_ping_sent = Some(Instant::now());
        }
    }
}
