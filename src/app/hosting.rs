//! Letting others control this computer.
use super::*;

impl OpenMyDeskApp {
    pub(crate) fn start_host(&mut self) {
        if self.host_client.is_some() {
            return;
        }
        let token = match self.config.token() {
            Ok(token) => token,
            Err(_) => {
                // The saved token is protected with Windows DPAPI bound to the
                // Windows user that created it. A portable copy moved to another
                // PC or user cannot decrypt it, so the saved registration is
                // unusable here. Clear it and register fresh instead of dead-ending.
                if let Err(error) = self.config.clear_registration() {
                    self.host_status = format!("清除無法使用的裝置授權資料失敗：{error:#}");
                    return;
                }
                self.notice =
                    "偵測到無法解密的裝置授權資料（可能是從其他電腦複製而來），已重新註冊"
                        .to_owned();
                None
            }
        };
        let server = &self.config.server_url;
        let server = (!server.is_empty()).then(|| host::Registration {
            url: server.clone(),
            device_id: self.config.device_id.clone(),
            token,
        });
        self.host_ready = self.t("正在啟動…", "Starting…").to_owned();
        self.host_status.clone_from(&self.host_ready);
        let lan_ids = self.config.lan_device_id.clone().into_iter().collect();
        self.update_card();
        self.serve(host::spawn(lan_ids, self.card.clone(), server));
    }

    pub(crate) fn stop_host(&mut self) {
        self.end_host_sessions(
            self.t("被控端暫停接受連線", "Remote access paused by host"),
            self.t("被控端中斷", "Disconnected by host"),
        );
        if let Some(client) = self.host_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
        *lock(&self.host_media.outbound) = None;
        self.host_pake = None;
        if let Some(offer) = self.incoming_offer.take() {
            let paused = self.t("已暫停遠端存取", "Remote access paused");
            self.history
                .note(|history| history.end(&offer.session_id, Outcome::Cancelled, paused));
        }
        self.host_auth_deadline = None;
        self.host_status = self.t("已暫停接受連線", "Remote access paused").to_owned();
    }

    pub(crate) fn update_card(&self) {
        let name = &self.config.display_name;
        let card = self
            .current_id()
            .filter(|_| self.config.discoverable)
            .map(|id| lan::Found::this_computer(id, name));
        *lock(&self.card) = card;
    }

    pub(crate) fn serve(&mut self, client: ClientHandle) {
        *lock(&self.host_media.outbound) = Some(client.outbound.clone());
        self.host_client = Some(self.host_media.attach(client, self.ctx.clone()));
        if !self.capture_worker_started {
            self.capture_worker_started = true;
            self.host_media.start_capture();
            self.host_media.start_audio();
        }
    }

    pub(crate) fn handle_host_event(&mut self, ctx: &egui::Context, event: NetEvent) {
        match event {
            NetEvent::DirectConnected(peer) => {
                if let Some(session) = &self.host_session
                    && session.started_at.is_none()
                {
                    let (id, address) = (&session.session_id, peer.ip().to_string());
                    self.history.note(|history| history.address(id, &address));
                }
                self.host_status = "驗證中…".into()
            }
            NetEvent::DirectRtt(_) => {}
            NetEvent::Stopped => {}
            NetEvent::Status(status) => self.host_ready = status,
            NetEvent::Found { .. } | NetEvent::Unreachable(_) => {}
            NetEvent::Server(message) => match message {
                ServerMessage::Registered {
                    device_id,
                    token,
                    protocol_version,
                } => {
                    self.config.device_id = Some(device_id.clone());
                    match self.config.set_token(&token) {
                        Ok(()) => {
                            self.host_reregister_attempted = false;
                            if protocol_version != PROTOCOL_VERSION {
                                self.notice = "伺服器的版本不相容".to_owned();
                            }
                        }
                        Err(error) => self.notice = format!("保存裝置授權資料失敗：{error:#}"),
                    }
                }
                ServerMessage::SessionOffer {
                    session_id,
                    controller_name,
                    unattended,
                    file_drop,
                    address,
                    target,
                } => {
                    let address = address.map(|address| address.to_string());
                    self.history.note(|history| {
                        let address = address.as_deref();
                        history.begin(&session_id, true, &controller_name, None, address)?;
                        if file_drop { history.file_drop(&session_id)?; }
                        Ok(())
                    });
                    self.prune_auth_failures();
                    // A receive window must never reclassify remote-control offers.
                    let pending_drop = self.file_drop.code.is_some() && !self.file_drop.used;
                    if file_drop && !pending_drop {
                        let reason = self.t("目前沒有待處理的檔案接收請求", "no pending file receive request");
                        self.notice = reason.to_owned();
                        self.reject_offer(&session_id, reason);
                        return;
                    }
                    if self.auth_failures.len() >= 5 {
                        self.reject_offer(&session_id, "驗證嘗試過多，請稍後再試");
                        return;
                    }
                    let offer = PendingOffer {
                        session_id,
                        controller_name,
                        unattended,
                        file_drop,
                        device_id: target
                            .or_else(|| self.config.device_id.clone())
                            .unwrap_or_default(),
                    };
                    let hidden = in_remote_desktop() && !screen_available();
                    let verifying = self
                        .host_session
                        .as_ref()
                        .is_some_and(|session| session.started_at.is_none());
                    let password = !offer.file_drop && self.config.protected_password.is_some();
                    // Nobody can see a question on a screen that is not there.
                    let confirm = !hidden;
                    if hidden
                        && (offer.file_drop || !self.can_take_over.load(Ordering::Relaxed))
                    {
                        let reason =
                            "對方電腦正由 Windows 遠端桌面使用。請先在對方電腦的首頁按「授權」";
                        self.reject_offer(&offer.session_id, reason);
                    } else if !password && !confirm {
                        self.reject_offer(
                            &offer.session_id,
                            "對方沒有設定密碼，目前也無法在那台電腦上確認",
                        );
                    } else if verifying {
                        self.reject_offer(&offer.session_id, "對方正在確認另一個連線，請稍後再試");
                    } else if offer.unattended {
                        if !password {
                            let reason = "對方沒有開放密碼連線，只能由對方在那台電腦上確認";
                            self.reject_offer(&offer.session_id, reason);
                            return;
                        }
                        // Whoever knows the password need not wait for an answer
                        // to someone else.
                        if let Some(asking) = self.incoming_offer.take() {
                            self.reject_offer(&asking.session_id, REPLACED_REASON);
                        }
                        self.start_host_auth(offer, true);
                    } else if self.incoming_offer.is_some() {
                        self.reject_offer(&offer.session_id, "對方正在確認另一個連線，請稍後再試");
                    } else {
                        self.send_host_control(ClientMessage::SessionOptions {
                            session_id: offer.session_id.clone(),
                            password,
                            confirm,
                        });
                        if !confirm {
                            // It comes back with the password.
                            return;
                        }
                        self.incoming_offer = Some(offer);
                        self.host_status = "等待現場確認".to_owned();
                        self.show_window(ctx);
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Critical,
                        ));
                        ctx.request_repaint();
                    }
                }
                ServerMessage::SessionAccepted { session_id, .. } => {
                    if self
                        .host_session
                        .as_ref()
                        .is_some_and(|s| s.session_id == session_id)
                    {
                        self.host_status = "已接受，驗證中".to_owned();
                    }
                }
                ServerMessage::PakeMessage {
                    session_id,
                    message,
                } => {
                    self.finish_host_pake(&session_id, &message);
                }
                ServerMessage::SessionActive {
                    session_id,
                    allow_control,
                } => {
                    // Verified: whoever was in control makes way.
                    let replaces = self.host_session.as_ref().is_some_and(|session| {
                        session.session_id == session_id && session.authenticated
                    });
                    if let Some(previous) = self.host_previous.take_if(|_| replaces) {
                        self.send_host_control(ClientMessage::CloseSession {
                            session_id: previous.session_id.clone(),
                            reason: REPLACED_REASON.to_owned(),
                        });
                        self.forget_active_session(&previous, "由另一個連線接手");
                    }
                    if let Some(session) = self.host_session.as_mut() {
                        if session.session_id == session_id && session.authenticated {
                            session.allow_control = session.allow_control && allow_control;
                            session.started_at = Some(Instant::now());
                            self.host_auth_deadline = None;
                            self.host_pake = None;
                            if session.allow_control {
                                lock(&self.host_media.input).allow(&session_id);
                            }
                            if !session.file_drop {
                                *lock(&self.host_media.session) = Some(session_id);
                            }
                            if let Some(client) = &self.host_client
                                && !session.file_drop
                            {
                                let hello = share::hello_message(&self.config.display_name);
                                media::send(
                                    &self.crypto,
                                    &client.outbound,
                                    &session.session_id,
                                    &hello,
                                );
                                if session.allow_control {
                                    let id = &session.session_id;
                                    let send = share_sender(&self.crypto, &client.outbound, id);
                                    self.share.connect(id, send, false);
                                }
                            }
                            if session.file_drop {
                                let files = remotedesk::system::receive_file_drop(
                                    session.session_id.clone(),
                                );
                                let progress = Arc::new(Mutex::new(FileDropProgress::default()));
                                self.file_drop.progress = progress.clone();
                                let dir = remotedesk::config::AppConfig::download_dir()
                                    .unwrap_or_else(|_| {
                                        std::env::temp_dir().join("Open-MyDesk")
                                    });
                                start_file_drop_saver(files, dir, progress, self.share.clone());
                                if let Some(client) = &self.host_client {
                                    let id = &session.session_id;
                                    let send = share_sender(&self.crypto, &client.outbound, id);
                                    self.share.connect(id, send, false);
                                    self.share.file_drop_status(id, "ready", 0, None);
                                }
                            }
                            if let Some(client) = &self.host_client {
                                let crypto = self.crypto.clone();
                                let outbound = client.outbound.clone();
                                let id = session.session_id.clone();
                                let role = if session.file_drop {
                                    share::Role::FileDrop
                                } else {
                                    share::Role::Normal
                                };
                                thread::spawn(move || {
                                    let about = About {
                                        device_id: None,
                                        specs: Some(Specs::of_this_computer()),
                                        role,
                                        privacy_mode: cfg!(windows) && role == share::Role::Normal,
                                        ..About::default()
                                    };
                                    let about = share::about_message(&about);
                                    media::send(&crypto, &outbound, &id, &about);
                                    if role == share::Role::Normal
                                        && let Some(jpeg) = wallpaper::of_this_computer()
                                    {
                                        let jpeg = share::wallpaper_message(&jpeg);
                                        media::send(&crypto, &outbound, &id, &jpeg);
                                    }
                                });
                            }
                            let (id, control) = (&session.session_id, session.allow_control);
                            self.history.note(|history| history.connected(id, control));
                            self.host_status = connected_status(allow_control).to_owned();
                            let _ = audit::log_event(
                                self.config.device_id.as_deref(),
                                Some(&session.session_id),
                                &session.controller_name,
                                if allow_control {
                                    "accepted_control"
                                } else {
                                    "accepted_view_only"
                                },
                                None,
                            );
                        }
                    }
                }
                ServerMessage::SessionRejected { session_id, reason }
                | ServerMessage::SessionEnded { session_id, reason } => {
                    if self
                        .incoming_offer
                        .as_ref()
                        .is_some_and(|offer| offer.session_id == session_id)
                    {
                        self.incoming_offer = None;
                    }
                    if [&self.host_session, &self.host_previous]
                        .into_iter()
                        .flatten()
                        .any(|s| s.session_id == session_id)
                    {
                        self.notice = format!("連線已結束：{reason}");
                        self.finish_host_session(&session_id, &reason);
                    }
                    // A question that was never answered.
                    self.history
                        .note(|history| history.end(&session_id, Outcome::Cancelled, &reason));
                }
                ServerMessage::VersionMismatch { .. } => {
                    self.notice = "伺服器的版本不相容".to_owned();
                }
                ServerMessage::Error { message } => {
                    // A portable copy can carry a saved device_id that this
                    // relay does not know (fresh server, reset database), or a
                    // token the server rejects. Recover once by discarding the
                    // stale registration and asking for a fresh device ID over
                    // the live connection, instead of dead-ending.
                    let stale_registration = message.contains("Unknown device ID")
                        || message.contains("token was rejected");
                    if stale_registration
                        && !self.host_reregister_attempted
                        && self.host_client.is_some()
                    {
                        self.host_reregister_attempted = true;
                        let _ = self.config.clear_registration();
                        self.config.device_id = None;
                        self.send_host_control(ClientMessage::RegisterHost {
                            device_id: None,
                            token: None,
                            protocol_version: PROTOCOL_VERSION,
                        });
                    } else {
                        self.notice = message;
                    }
                }
                ServerMessage::Pong => {}
                ServerMessage::DeviceOffline { .. }
                | ServerMessage::PeerEndpoint { .. }
                | ServerMessage::Busy { .. }
                | ServerMessage::SessionWaiting { .. }
                | ServerMessage::SessionReady { .. }
                | ServerMessage::SessionOptions { .. }
                | ServerMessage::DeviceStatus { .. } => {}
            },
            NetEvent::Binary(_) => {}
        }
    }

    pub(crate) fn start_host_auth(&mut self, offer: PendingOffer, allow_control: bool) {
        let allow_control = allow_control && !offer.file_drop;
        if offer.file_drop && (self.file_drop.used || self.file_drop.code.is_none()) {
            let reason = self.t(
                "目前沒有待處理的檔案接收請求",
                "no pending file receive request",
            );
            self.notice = reason.to_owned();
            self.reject_offer(&offer.session_id, reason);
            return;
        }
        if allow_control {
            // On macOS, enigo needs Accessibility permission. The host often
            // boots before the user grants it, so retry once per offer.
            let ready = {
                let mut input = lock(&self.host_media.input);
                input.ensure_ready();
                input.available()
            };
            if !ready {
                #[cfg(target_os = "linux")]
                { self.notice = "無法初始化滑鼠與鍵盤控制。Wayland 請確認 ydotool 使用者服務已啟動，並在設定 input 群組後重新登入。".into(); }
                #[cfg(not(target_os = "linux"))]
                { self.notice = "無法初始化滑鼠與鍵盤控制，請到「系統設定 → 隱私權與安全性 → 輔助使用」啟用 Open-MyDesk 後再試一次".into(); }
                self.reject_offer(&offer.session_id, "被控端無法初始化滑鼠與鍵盤控制");
                return;
            }
        }
        let (secret, secret_kind) = if offer.file_drop {
            let secret = self.file_drop.code.take().expect("checked above");
            self.file_drop.used = true;
            self.file_drop.session_id = Some(offer.session_id.clone());
            (secret, SecretKind::OneTimeCode)
        } else if !offer.unattended && self.config.protected_password.is_none()
        {
            (
                Uuid::new_v4().simple().to_string()[..12].to_uppercase(),
                SecretKind::OneTimeCode,
            )
        } else if !offer.unattended {
            (confirmed_secret(&offer.session_id), SecretKind::Confirmed)
        } else {
            match self.config.password() {
                Ok(Some(secret)) if !secret.is_empty() => (secret, SecretKind::Password),
                Ok(_) => {
                    self.notice = "尚未設定密碼".to_owned();
                    self.reject_offer(&offer.session_id, "被控端尚未設定密碼");
                    return;
                }
                Err(error) => {
                    self.notice = format!("讀取密碼失敗：{error:#}");
                    self.reject_offer(&offer.session_id, "無法讀取被控端密碼");
                    return;
                }
            }
        };
        let (id_a, id_b) = pake_identities(&offer.session_id, &offer.device_id);
        let (state, host_message) = Spake2::<Ed25519Group>::start_b(
            &Password::new(secret.as_bytes()),
            &Identity::new(&id_a),
            &Identity::new(&id_b),
        );
        self.host_pake = Some(HostPake {
            session_id: offer.session_id.clone(),
            allow_control,
            state,
            verification_code: (!offer.file_drop
                && matches!(secret_kind, SecretKind::OneTimeCode))
            .then_some(secret),
        });
        self.history
            .note(|history| history.method(&offer.session_id, offer.unattended));
        self.host_previous = self.host_session.take();
        self.host_session = Some(HostSession {
            session_id: offer.session_id.clone(),
            controller_name: offer.controller_name,
            file_drop: offer.file_drop,
            allow_control,
            started_at: None,
            authenticated: false,
            in_remote_desktop: in_remote_desktop(),
            screen_lost: None,
            taking_over: false,
            lock_on_disconnect: false,
            #[cfg(windows)]
            privacy: None,
        });
        self.send_host_control(ClientMessage::Respond {
            session_id: offer.session_id.clone(),
            accepted: true,
            allow_control,
            reason: None,
        });
        self.send_host_control(ClientMessage::SessionReady {
            session_id: offer.session_id,
            host_pake_message: host_message,
            secret_kind,
        });
        self.host_status = if allow_control {
            "驗證中（允許操控）".to_owned()
        } else {
            "驗證中（僅觀看）".to_owned()
        };
        self.host_auth_deadline = Some(Instant::now() + Duration::from_secs(120));
        self.incoming_offer = None;
    }

    pub(crate) fn reject_offer(&mut self, session_id: &str, reason: &str) {
        self.send_host_control(ClientMessage::Respond {
            session_id: session_id.to_owned(),
            accepted: false,
            allow_control: false,
            reason: Some(reason.to_owned()),
        });
        self.history
            .note(|history| history.end(session_id, Outcome::Rejected, reason));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            Some(session_id),
            "連線請求",
            "rejected",
            None,
        );
        self.incoming_offer = None;
    }

    pub(crate) fn finish_host_pake(&mut self, session_id: &str, message: &[u8]) {
        let Some(pake) = self.host_pake.take() else {
            return;
        };
        if pake.session_id != session_id {
            self.host_pake = Some(pake);
            return;
        }
        let shared_secret = match pake.state.finish(message) {
            Ok(secret) => secret,
            Err(error) => {
                self.notice = format!("驗證失敗：{error}");
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: "密碼錯誤".to_owned(),
                });
                return;
            }
        };
        match SecureChannel::from_shared_secret(&shared_secret, session_id, true) {
            Ok(mut channel) => {
                let packet = match channel.seal(session_id, &SecurePayload::AuthChallenge) {
                    Ok(packet) => packet,
                    Err(error) => {
                        self.notice = format!("建立安全工作階段失敗：{error:#}");
                        return;
                    }
                };
                self.crypto
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(session_id.to_owned(), channel);
                if let Some(client) = &self.host_client {
                    let _ = client
                        .outbound
                        .send(Outbound::Binary(encode_relay_frame(session_id, &packet)));
                }
                self.host_auth_deadline = Some(Instant::now() + Duration::from_secs(12));
                self.host_status = if pake.allow_control {
                    "驗證中…".to_owned()
                } else {
                    "驗證中（僅觀看）".to_owned()
                };
            }
            Err(error) => self.notice = format!("建立加密工作階段失敗：{error:#}"),
        }
    }

    /// `payload` is `None` when a packet failed authentication.
    pub(crate) fn handle_host_payload(&mut self, session_id: &str, payload: Option<SecurePayload>) {
        match payload {
            Some(SecurePayload::AuthConfirm) => {
                let Some(session) = self
                    .host_session
                    .as_mut()
                    .filter(|s| s.session_id == session_id)
                else {
                    return;
                };
                session.authenticated = true;
                self.host_auth_deadline = None;
                self.send_host_control(ClientMessage::SessionActive {
                    session_id: session_id.to_owned(),
                });
            }
            Some(SecurePayload::LockScreen) => {
                if self.host_session.as_ref().is_some_and(|s| {
                    s.session_id == session_id && s.authenticated && s.allow_control
                }) {
                    let _ = remotedesk::session::lock_workstation();
                }
            }
            Some(SecurePayload::SetLockOnDisconnect(enabled)) => {
                if let Some(session) = self
                    .host_session
                    .as_mut()
                    .filter(|s| s.session_id == session_id && s.authenticated && s.allow_control)
                {
                    session.lock_on_disconnect = enabled;
                }
            }
            #[cfg(windows)]
            Some(SecurePayload::SetPrivacyMode(enabled)) => self.set_host_privacy(session_id, enabled),
            Some(_) => {}
            None => {
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: "加密驗證失敗".to_owned(),
                });
                self.notice = "有人輸入了錯誤的密碼".to_owned();
            }
        }
    }

    pub(crate) fn expire_pending_auth(&mut self) {
        if self
            .host_auth_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            if let Some(session) = self.host_session.as_ref() {
                let id = session.session_id.clone();
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: id.clone(),
                    reason: "驗證逾時".to_owned(),
                });
                self.finish_host_session(&id, "驗證逾時");
            }
            self.host_auth_deadline = None;
            self.host_pake = None;
        }
        self.prune_auth_failures();
    }

    pub(crate) fn prune_auth_failures(&mut self) {
        let cutoff = Instant::now() - Duration::from_secs(60);
        while self
            .auth_failures
            .front()
            .is_some_and(|time| *time < cutoff)
        {
            self.auth_failures.pop_front();
        }
    }

    /// Ends the session in use and the one that is being verified.
    pub(crate) fn end_host_sessions(&mut self, reason: &str, result: &str) {
        // Not a failed attempt to guess the password.
        self.host_auth_deadline = None;
        while let Some(id) = self.host_session.as_ref().map(|s| s.session_id.clone()) {
            self.send_host_control(ClientMessage::CloseSession {
                session_id: id.clone(),
                reason: reason.to_owned(),
            });
            self.finish_host_session(&id, result);
        }
    }

    pub(crate) fn finish_host_session(&mut self, session_id: &str, result: &str) {
        let is_it = |session: &mut HostSession| session.session_id == session_id;
        if let Some(session) = self.host_previous.take_if(is_it) {
            self.forget_active_session(&session, result);
        } else if let Some(session) = self.host_session.take_if(is_it) {
            if session.started_at.is_some() {
                self.forget_active_session(&session, result);
            } else {
                if self.host_auth_deadline.is_some() {
                    self.auth_failures.push_back(Instant::now());
                    // It answered with something, but could not go on.
                    if self.host_pake.is_none() {
                        self.history
                            .note(|history| history.end(session_id, Outcome::Wrong, "密碼錯誤"));
                    }
                }
                self.log_ended_session(&session, result);
                // Nothing changed for the one in control.
                self.host_session = self.host_previous.take();
                if let Some(session) = &self.host_session {
                    self.host_status = connected_status(session.allow_control).to_owned();
                }
            }
            self.host_pake = None;
            self.host_auth_deadline = None;
        }
        if self.file_drop.session_id.as_deref() == Some(session_id) {
            remotedesk::system::stop_receiving_file_drop(session_id);
            self.file_drop.session_id = None;
            self.file_drop.code = None;
            self.file_drop.used = true;
        }
        self.clear_crypto(session_id);
    }

    pub(crate) fn forget_active_session(&mut self, session: &HostSession, result: &str) {
        #[cfg(windows)]
        lock(&self.host_media.privacy_session)
            .take_if(|active| active.as_str() == session.session_id);
        lock(&self.host_media.input).revoke();
        self.share.disconnect(&session.session_id);
        lock(&self.host_media.session).take_if(|id| *id == session.session_id);
        self.clear_crypto(&session.session_id);
        self.log_ended_session(session, result);
        if (self.config.lock_on_disconnect || session.lock_on_disconnect)
            && self.host_session.is_none()
        {
            let _ = remotedesk::session::lock_workstation();
        }
    }

    pub(crate) fn log_ended_session(&mut self, session: &HostSession, result: &str) {
        self.history
            .note(|history| history.end(&session.session_id, Outcome::Cancelled, result));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            Some(&session.session_id),
            &session.controller_name,
            result,
            session.started_at.map(|start| start.elapsed()),
        );
    }

    pub(crate) fn send_host_control(&self, message: ClientMessage) {
        if let Some(client) = &self.host_client {
            let _ = client.outbound.send(Outbound::Control(message));
        }
    }

    #[cfg(windows)]
    pub(crate) fn set_host_privacy(&mut self, id: &str, enabled: bool) {
        let Some(session) = [&mut self.host_previous, &mut self.host_session]
            .into_iter()
            .flatten()
            .find(|session| session.started_at.is_some())
            .filter(|session| {
                session.session_id == id && session.authenticated && session.allow_control && !session.file_drop
            })
        else {
            return;
        };
        let mut error = None;
        if !enabled {
            session.privacy = None;
            lock(&self.host_media.privacy_session)
                .take_if(|active| active.as_str() == id);
        } else if session.privacy.is_none() {
            match privacy::Curtain::show() {
                Ok(curtain) => {
                    *lock(&self.host_media.privacy_session) = Some(id.to_owned());
                    session.privacy = Some(curtain);
                }
                Err(reason) => {
                    tracing::warn!("Privacy wallpaper unavailable: {reason:#}");
                    error = Some(format!("{reason:#}").chars().take(160).collect());
                }
            }
        }
        let active = session.privacy.is_some();
        self.send_privacy_status(id, active, error);
    }

    #[cfg(windows)]
    pub(crate) fn poll_privacy(&mut self) {
        let Some(session) = [&mut self.host_previous, &mut self.host_session]
            .into_iter()
            .flatten()
            .find(|session| session.privacy.is_some())
        else {
            return;
        };
        let state = session.privacy.as_ref().expect("checked above").state();
        if state == privacy::CurtainState::Active {
            return;
        }
        session.privacy = None;
        let id = session.session_id.clone();
        lock(&self.host_media.privacy_session)
            .take_if(|active| active.as_str() == id);
        self.send_privacy_status(&id, false, None);
        if state == privacy::CurtainState::ReleasedLocally
            && let Some(client) = &self.host_client
        {
            media::send_payload(
                &self.crypto,
                &client.outbound,
                &id,
                &SecurePayload::PrivacyReleasedLocally,
            );
        }
    }

    #[cfg(windows)]
    fn send_privacy_status(&self, id: &str, enabled: bool, error: Option<String>) {
        if let Some(client) = &self.host_client {
            media::send_payload(
                &self.crypto,
                &client.outbound,
                id,
                &SecurePayload::PrivacyModeStatus {
                    enabled,
                    failed: error.is_some(),
                    error,
                },
            );
        }
    }

    pub(crate) fn poll_remote_desktop(&mut self) {
        let remote = in_remote_desktop();
        let disconnected = remote && !screen_available() && session::remote_desktop_disconnected();
        if self.update_remote_desktop_session(remote, disconnected) {
            thread::spawn(|| {
                if let Err(error) = session::take_over() {
                    tracing::warn!("Remote Desktop stays: {error:#}");
                }
            });
        }
    }

    /// Updates the active session and returns whether to request a console handoff.
    pub(crate) fn update_remote_desktop_session(
        &mut self,
        in_remote_desktop: bool,
        disconnected: bool,
    ) -> bool {
        // The one in control, not one that is being verified.
        let Some(session) = [&mut self.host_previous, &mut self.host_session]
            .into_iter()
            .flatten()
            .find(|session| session.started_at.is_some())
        else {
            return false;
        };
        if !in_remote_desktop || !disconnected {
            session.screen_lost = None;
        }
        if !in_remote_desktop {
            session.in_remote_desktop = false;
            session.taking_over = false;
            return false;
        }
        // An RDP client that is still attached can resume after its window is
        // restored. Only a confirmed disconnect starts the timeout.
        let take_over = session.in_remote_desktop
            && session.authenticated
            && session.allow_control
            && !session.file_drop
            && !session.taking_over
            && self.can_take_over.load(Ordering::Relaxed);
        if take_over {
            session.taking_over = true;
            session.screen_lost = None;
        }
        let patience = if session.taking_over { 15 } else { 3 };
        let lost = disconnected
            && session
                .screen_lost
                .get_or_insert_with(Instant::now)
                .elapsed()
                > Duration::from_secs(patience);
        if lost || !session.in_remote_desktop {
            self.end_host_sessions(REMOTE_DESKTOP_REASON, "由 Windows 遠端桌面接手");
            self.notice = "由 Windows 遠端桌面接手，連線已中斷".to_owned();
        }
        take_over
    }

    pub(crate) fn change_take_over(&mut self, enabled: bool) {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.changing_take_over = Some(receiver);
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = session::set_take_over(enabled);
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
    }

    #[cfg(windows)]
    pub(crate) fn change_service(&mut self, enabled: bool) {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.changing_service = Some(receiver);
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = remotedesk::service::request_install(enabled);
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
    }

    #[cfg(windows)]
    pub(crate) fn poll_service_setting(&mut self) {
        let Some(receiver) = &self.changing_service else {
            return;
        };
        self.notice = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(())) => {
                let enabled = remotedesk::service::is_installed();
                self.service_installed.store(enabled, Ordering::Relaxed);
                self.service_known.store(true, Ordering::Relaxed);
                if enabled {
                    if remotedesk::service::is_running() {
                        "鎖定畫面背景服務已安裝並啟動".to_owned()
                    } else {
                        "鎖定畫面背景服務已安裝，但尚未執行；請檢查服務狀態".to_owned()
                    }
                } else {
                    "鎖定畫面遠端控制已停用，背景服務已移除".to_owned()
                }
            }
            Ok(Err(error)) => {
                self.service_installed.store(remotedesk::service::is_installed(), Ordering::Relaxed);
                self.service_known.store(true, Ordering::Relaxed);
                format!("無法變更設定：{error}")
            }
            Err(TryRecvError::Disconnected) => "無法變更設定".to_owned(),
        };
        self.changing_service = None;
    }

    /// On by default, but Windows wants to be asked. Only once, and only while
    /// someone is looking.
    pub(crate) fn ask_to_take_over(&mut self) {
        let known = self.take_over_known.load(Ordering::Relaxed);
        if known && !self.config.take_over_asked && self.host_client.is_some() && !self.hidden {
            self.config.take_over_asked = true;
            self.save_config();
            if !self.can_take_over.load(Ordering::Relaxed) {
                self.change_take_over(true);
                self.notice = "請在 Windows 的視窗按「是」，以便接手遠端桌面".to_owned();
            }
        }
    }

    pub(crate) fn poll_take_over_setting(&mut self) {
        let Some(receiver) = &self.changing_take_over else {
            return;
        };
        self.notice = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(())) => {
                let enabled = !self.can_take_over.load(Ordering::Relaxed);
                self.can_take_over.store(enabled, Ordering::Relaxed);
                "接手遠端桌面的設定已更新".to_owned()
            }
            Ok(Err(error)) => format!("無法變更設定：{error}"),
            Err(TryRecvError::Disconnected) => "無法變更設定".to_owned(),
        };
        self.changing_take_over = None;
    }
}

fn start_file_drop_saver(
    files: std::sync::mpsc::Receiver<remotedesk::share::RemoteFiles>,
    dir: std::path::PathBuf,
    progress: Arc<Mutex<FileDropProgress>>,
    share: Arc<remotedesk::share::Share>,
) {
    let worker_progress = progress.clone();
    let result = thread::Builder::new()
        .name("open-mydesk-file-drop".to_owned())
        .spawn(move || {
            for files in files {
                let session_id = files.session.clone();
                let total: u64 = files
                    .entries
                    .iter()
                    .filter(|entry| !entry.folder)
                    .map(|entry| entry.size)
                    .sum();
                let mut last_report = std::time::Instant::now() - std::time::Duration::from_secs(1);
                let result = share::save_into(&files, &dir, |path, done, total| {
                    lock(&worker_progress).current = Some((path.to_owned(), done, total));
                    if done == total || last_report.elapsed() >= std::time::Duration::from_millis(250) {
                        share.file_drop_progress(&session_id, path, done, total);
                        last_report = std::time::Instant::now();
                    }
                });
                let mut progress = lock(&worker_progress);
                progress.current = None;
                match result {
                    Ok(written) => {
                        progress.received_files += written.len();
                        progress.received_bytes += total;
                        progress.last_error = None;
                        share.file_drop_status(&session_id, "completed", written.len(), None);
                    }
                    Err(error) => {
                        progress.last_error = Some(format!(
                            "{}: {error}",
                            remotedesk::i18n::tr("檔案儲存失敗", "FileDrop save failed")
                        ));
                        share.file_drop_status(
                            &session_id,
                            "failed",
                            0,
                            Some(&error.to_string()),
                        );
                    }
                }
            }
        });
    if let Err(error) = result {
        lock(&progress).last_error = Some(format!(
            "{}: {error}",
            remotedesk::i18n::tr("無法啟動檔案儲存工作程序", "FileDrop worker failed to start")
        ));
    }
}

pub(crate) fn connected_status(allow_control: bool) -> &'static str {
    if allow_control {
        remotedesk::i18n::tr("已連線：允許操控", "Connected: control allowed")
    } else {
        remotedesk::i18n::tr("已連線：僅觀看", "Connected: view only")
    }
}
