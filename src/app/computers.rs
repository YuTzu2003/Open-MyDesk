//! Which computers are known, around and reachable, and which server is used.
use super::*;

impl OpenMyDeskApp {
    /// Asks in both ways which of the saved computers are there.
    pub(crate) fn refresh_computer_status(&mut self) {
        for lan in [true, false] {
            let client = if lan {
                &mut self.computers.lan_probe
            } else {
                &mut self.computers.monitor
            };
            let events = client
                .as_ref()
                .map(|client| client.events.try_iter().collect::<Vec<_>>())
                .unwrap_or_default();
            if events
                .iter()
                .any(|event| matches!(event, NetEvent::Stopped))
            {
                *client = None;
            }
            for event in events {
                let NetEvent::Server(ServerMessage::DeviceStatus {
                    device_id,
                    online,
                    busy,
                    last_seen_utc,
                }) = event
                else {
                    continue;
                };
                if let Some(store) = &self.computers.store
                    && let Err(error) = store.last_seen(&device_id, last_seen_utc.as_deref())
                {
                    self.computers.message = format!("儲存裝置狀態失敗：{error:#}");
                }
                // Being absent in one way says nothing about the other.
                let there = self.computers.states.get(&device_id).is_some_and(|state| {
                    state.online && state.checked.elapsed() < Duration::from_secs(20)
                });
                if online || !there {
                    let checked = Instant::now();
                    let presence = Presence {
                        online,
                        busy,
                        checked,
                    };
                    self.computers.states.insert(device_id, presence);
                }
            }
        }
        let recent = |asked: Instant| asked.elapsed() < Duration::from_secs(15);
        if self.computers.last_refresh.is_some_and(recent) {
            return;
        }
        self.computers.last_refresh = Some(Instant::now());
        let Some(store) = &self.computers.store else {
            return;
        };
        let ids: Vec<String> = match store.computers() {
            Ok(computers) => computers.into_iter().map(|c| c.device_id).collect(),
            Err(error) => {
                self.computers.message = format!("讀取電腦清單失敗：{error:#}");
                return;
            }
        };
        if ids.is_empty() {
            return;
        }
        if self.computers.lan_probe.is_none() {
            self.computers.lan_probe = Some(lan::spawn_status_probe(ids.clone()));
        }
        if self.config.server_url.is_empty() {
            return;
        }
        let server = &self.config.server_url;
        let monitor = self
            .computers
            .monitor
            .get_or_insert_with(|| client::spawn_monitor(server.clone()));
        for device_id in ids {
            let question = ClientMessage::StatusRequest { device_id };
            let _ = monitor.outbound.send(Outbound::Control(question));
        }
    }

    /// Looks around in the local network every now and then, while someone can
    /// see the result.
    pub(crate) fn search_nearby(&mut self) {
        if let Some(searching) = &self.computers.searching {
            match searching.try_recv() {
                Ok(mut found) => {
                    let own = [&self.config.lan_device_id, &self.config.device_id];
                    found.retain(|one| !own.into_iter().flatten().any(|id| *id == one.id));
                    self.computers.found = found;
                    self.computers.searching = None;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.computers.searching = None,
            }
        }
        let recent = |searched: Instant| searched.elapsed() < Duration::from_secs(8);
        if !self.computers.searched.is_some_and(recent) {
            self.computers.searched = Some(Instant::now());
            self.computers.searching = Some(lan::find_all());
            self.update_card();
        }
    }

    /// The name of a saved computer, if it has one.
    pub(crate) fn computer_name(&self, id: &str) -> Option<String> {
        let computers = self.computers.store.as_ref()?;
        let computers = computers.computers().ok()?;
        let computer = computers.into_iter().find(|c| c.device_id == id)?;
        Some(computer.name).filter(|name| name != id)
    }

    pub(crate) fn show_specs(&mut self, id: &str) {
        let store = self.computers.store.as_ref();
        let specs = store.and_then(|store| store.specs(id).ok()?);
        self.computers.showing = Some(ShownSpecs {
            title: self.computer_name(id).unwrap_or_else(|| id.to_owned()),
            specs: specs,
        });
        // The keyboard and mouse belong to this window until it is closed.
        self.release_controller_inputs();
    }

    /// Tries the typed address, which is used once the server answered.
    pub(crate) fn check_server(&mut self) {
        if self.server_input.trim().is_empty() && !self.config.server_url.is_empty() {
            self.use_server(String::new());
            self.server_result = Some(Ok(self
                .t("已移除伺服器網址", "Server URL removed")
                .to_owned()));
            return;
        }
        let address = match client::server_address(&self.server_input) {
            Ok(address) => address,
            Err(error) => {
                self.server_result = Some(Err(error.to_string()));
                return;
            }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.checking_server = Some((address.clone(), receiver));
        self.server_result = None;
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = client::check_server(&address);
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
    }

    pub(crate) fn poll_server_check(&mut self) {
        let Some((address, receiver)) = &self.checking_server else {
            return;
        };
        let result = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(self.t("無法測試連線", "Unable to test connection").to_owned())
            }
            Ok(result) => result,
        };
        let address = address.clone();
        self.checking_server = None;
        self.server_result = Some(match result {
            Err(error) => Err(error),
            Ok(()) if self.in_session() => Err(self
                .t("連線使用中，請先中斷再變更伺服器", "Disconnect the active session before changing the server")
                .to_owned()),
            Ok(()) => {
                self.server_input.clone_from(&address);
                self.use_server(address);
                Ok(self
                    .t("已連上伺服器，網址已儲存", "Connected to server; URL saved")
                    .to_owned())
            }
        });
    }

    /// Goes on with it at once if this computer was reachable.
    pub(crate) fn use_server(&mut self, server: String) {
        let hosting = self.host_client.is_some();
        if hosting {
            self.stop_host();
        }
        if client::server_scope(&self.config.server_url) != client::server_scope(&server) {
            // The ID belongs to the server that gave it.
            self.config.device_id = None;
            self.config.protected_token = None;
        }
        self.config.server_url = server;
        if let Some(monitor) = self.computers.monitor.take() {
            let _ = monitor.outbound.send(Outbound::Stop);
        }
        self.computers.last_refresh = None;
        self.save_config();
        if hosting {
            self.start_host();
        }
    }
}
