use std::{collections::HashMap, ffi::{CStr, CString, c_char}, fs::File, io::{Read, Seek, SeekFrom, Write}, path::PathBuf, time::Duration};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use spake2::{Ed25519Group, Identity, Password, Spake2};

#[path = "../../../src/network/protocol.rs"]
pub mod protocol;
#[path = "../../../src/network/crypto.rs"]
pub mod crypto;
#[path = "../../../src/network/stun.rs"]
pub mod stun;
#[path = "../../../src/network/p2p.rs"]
pub mod p2p;
#[path = "../../../src/network/client.rs"]
pub mod client;

pub mod lan {
    use anyhow::{Result, Context};
    use std::{net::SocketAddr, time::Duration};
    use tokio::net::UdpSocket;
    pub async fn discover(target: &str) -> Result<SocketAddr> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.set_broadcast(true)?;
        let query = format!("REMOTEDESK-DISCOVER-1 {target}");
        let expected = format!("{query} 21119");
        let mut buf = [0u8; 512];
        tokio::time::timeout(Duration::from_millis(1500), async {
            let mut retry = tokio::time::interval(Duration::from_millis(300));
            loop { tokio::select! {
                _ = retry.tick() => { socket.send_to(query.as_bytes(), ("255.255.255.255", 21118)).await?; }
                received = socket.recv_from(&mut buf) => { let (n, peer) = received?; if buf[..n] == *expected.as_bytes() || buf[..n] == *format!("{expected} BUSY").as_bytes() { return Ok::<_, std::io::Error>(SocketAddr::new(peer.ip(), 21119)); } }
            }}
        }).await.context("Local device not found")?.map_err(Into::into)
    }
}
use client::{ClientHandle, NetEvent, Outbound};
use crypto::SecureChannel;
use protocol::{ClientMessage, InputAction, MouseButton, SecurePayload, SecretKind, ServerMessage, encode_relay_frame, split_relay_frame};

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct MobileEntry { path: String, size: u64, folder: bool, modified: u64 }
#[derive(serde::Deserialize)]
struct MobileFile { path: String, name: String }
struct Ready { session: String, host_message: Vec<u8> }
struct Controller { client: ClientHandle, server: String, target: String, controller_name: String, ready: Option<Ready>, session: Option<String>, crypto: HashMap<String, SecureChannel>, active: bool, allow_control: bool, needs_password: bool, pending_password: Option<String>, offers: HashMap<u32, Vec<PathBuf>>, incoming: HashMap<u32, Vec<MobileEntry>>, next_offer: u32, next_request: u32, reported_offer: Option<u32>, file_drop: bool, direct_ready: bool, ready_secret: Option<String> }
fn json(value: impl serde::Serialize) -> *mut c_char { CString::new(serde_json::to_vec(&value).unwrap_or_default()).unwrap_or_default().into_raw() }
fn error(text: impl Into<String>) -> *mut c_char { json(serde_json::json!({"event":"error","message":text.into()})) }
unsafe fn text<'a>(ptr: *const c_char) -> Result<&'a str, String> { if ptr.is_null() { return Err("empty input".into()); } unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| "invalid UTF-8".into()) }
fn c(handle: *mut std::ffi::c_void) -> Result<&'static mut Controller, String> { if handle.is_null() { Err("not connected".into()) } else { Ok(unsafe { &mut *(handle as *mut Controller) }) } }
fn send_payload(controller: &mut Controller, session: &str, payload: &SecurePayload) -> Result<(), String> {
    let channel = controller.crypto.get_mut(session).ok_or("secure channel is not ready")?;
    let plain = serde_json::to_vec(payload).map_err(|e|e.to_string())?;
    let packet = channel.seal_bytes(session, &plain).map_err(|e|e.to_string())?;
    controller.client.outbound.send(Outbound::Binary(encode_relay_frame(session, &packet))).map_err(|e|e.to_string())
}
fn send_raw(controller: &mut Controller, session: &str, data: &[u8]) -> Result<(), String> {
    let channel = controller.crypto.get_mut(session).ok_or("secure channel is not ready")?;
    let packet = channel.seal_bytes(session, data).map_err(|e|e.to_string())?;
    controller.client.outbound.send(Outbound::Binary(encode_relay_frame(session, &packet))).map_err(|e|e.to_string())
}
fn valid_path(path: &str) -> bool { path.encode_utf16().count() < 260 && !path.is_empty() && path.split(['\\','/']).all(|p| !p.is_empty() && !p.ends_with(['.', ' ']) && !p.contains(|c:char| c.is_control() || "/:*?\"<>|".contains(c))) }
fn file_drop_event(body: &[u8]) -> Option<serde_json::Value> {
    if body.len() > 4096 { return None; }
    let mut status: serde_json::Value = serde_json::from_slice(body).ok()?;
    let object = status.as_object_mut()?;
    if !matches!(object.get("status").and_then(|s| s.as_str()), Some("ready" | "accepted" | "progress" | "completed" | "failed")) { return None; }
    object.insert("event".into(), "file_drop_status".into());
    Some(status)
}
fn about_event(body: &[u8], file_drop: bool) -> Option<serde_json::Value> {
    if body.len() > 32 * 1024 { return None; }
    let about: serde_json::Value = serde_json::from_slice(body).ok()?;
    // The host sends this only after its file-drop receiver is registered.
    if file_drop && about.get("role").and_then(|v| v.as_str()) == Some("file_drop") {
        return Some(serde_json::json!({"event":"file_drop_status", "status":"ready"}));
    }
    let specs = about.get("specs")?;
    if !specs.is_object() { return None; }
    Some(serde_json::json!({"event":"peer_specs", "specs":specs}))
}
fn handle_share_message(controller: &mut Controller, session: &str, data: &[u8]) -> Option<serde_json::Value> {
    let (&kind, body) = data.split_first()?;
    match kind {
        18 if body.len() >= 4 => {
            let offer = u32::from_be_bytes(body[..4].try_into().ok()?);
            let entries: Vec<MobileEntry> = serde_json::from_slice(&body[4..]).ok()?;
            if entries.len() > 5000 || entries.iter().any(|e| !valid_path(&e.path)) { return None; }
            controller.incoming.insert(offer, entries.clone());
            Some(serde_json::json!({"event":"files","offer":offer,"entries":entries}))
        }
        19 if body.len() == 24 => {
            let request = u32::from_be_bytes(body[0..4].try_into().ok()?);
            let offer = u32::from_be_bytes(body[4..8].try_into().ok()?);
            let index = u32::from_be_bytes(body[8..12].try_into().ok()?) as usize;
            let offset = (u32::from_be_bytes(body[12..16].try_into().ok()?) as u64) << 32 | u32::from_be_bytes(body[16..20].try_into().ok()?) as u64;
            let length = u32::from_be_bytes(body[20..24].try_into().ok()?) as usize;
            if length > 65536 { return None; }
            let mut reply = vec![21];
            if let Some(path) = controller.offers.get(&offer).and_then(|files| files.get(index)) {
                if let Ok(mut file) = File::open(path) {
                    if file.seek(SeekFrom::Start(offset)).is_ok() {
                        let mut chunk = vec![0; length];
                        if file.read_exact(&mut chunk).is_ok() { reply[0] = 20; reply.extend(request.to_be_bytes()); reply.extend(chunk); }
                        else { reply.extend(request.to_be_bytes()); }
                    } else { reply.extend(request.to_be_bytes()); }
                } else { reply.extend(request.to_be_bytes()); }
            } else { reply.extend(request.to_be_bytes()); }
            if let Err(message) = send_raw(controller, session, &reply) {
                return Some(serde_json::json!({"event":"transfer_error", "message":message}));
            }
            if reply[0] == 21 {
                return Some(serde_json::json!({"event":"transfer_error", "message":"無法讀取手機上選擇的檔案"}));
            }
            if controller.file_drop && controller.reported_offer != Some(offer) {
                controller.reported_offer = Some(offer);
                Some(serde_json::json!({"event":"file_drop_request"}))
            } else { None }
        }
        16 => { let name = String::from_utf8_lossy(body).chars().filter(|c| !c.is_control()).take(80).collect::<String>(); if name.trim().is_empty() { None } else { Some(serde_json::json!({"event":"peer_name","name":name})) } },
        17 => Some(serde_json::json!({"event":"shared_text","text":String::from_utf8_lossy(body)})),
        22 => about_event(body, controller.file_drop),
        25 if !body.is_empty() && body.len() <= 512 * 1024 => Some(serde_json::json!({"event":"wallpaper","data":STANDARD.encode(body)})),
        26 => file_drop_event(body),
        _ => None,
    }
}
fn start_pake(controller: &mut Controller, session: String, host_message: Vec<u8>, secret: &str) -> Result<(), String> {
    let id_a = format!("RemoteDesk controller session {session}");
    let id_b = format!("RemoteDesk host device {}", controller.target);
    let (state, client_message) = Spake2::<Ed25519Group>::start_a(&Password::new(secret.as_bytes()), &Identity::new(id_a.as_bytes()), &Identity::new(id_b.as_bytes()));
    let shared = state.finish(&host_message).map_err(|e|format!("驗證失敗：{e}"))?;
    let channel = SecureChannel::from_shared_secret(&shared, &session, false).map_err(|e|e.to_string())?;
    controller.crypto.insert(session.clone(), channel);
    controller.client.outbound.send(Outbound::Control(ClientMessage::PakeMessage { session_id:session.clone(), message:client_message })).map_err(|e|e.to_string())?;
    controller.session = Some(session);
    Ok(())
}
fn authenticate_when_ready(controller: &mut Controller) -> Result<(), String> {
    if controller.direct_ready && controller.ready.is_some() && controller.ready_secret.is_some() {
        if let (Some(ready), Some(secret)) = (controller.ready.take(), controller.ready_secret.take()) {
            start_pake(controller, ready.session, ready.host_message, &secret)?;
        }
    }
    Ok(())
}
#[unsafe(no_mangle)] pub extern "C" fn omd_string_free(value: *mut c_char) { if !value.is_null() { unsafe { drop(CString::from_raw(value)); } } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_start(server: *const c_char, target: *const c_char, password: *const c_char, name: *const c_char) -> *mut std::ffi::c_void {
    let (Ok(server), Ok(target), Ok(password), Ok(name)) = (unsafe{text(server)}, unsafe{text(target)}, unsafe{text(password)}, unsafe{text(name)}) else { return std::ptr::null_mut(); };
    let server=server.to_owned(); let target = target.chars().filter(|c| !c.is_ascii_whitespace() && *c != '-').collect::<String>().to_ascii_uppercase();
    if target.len() != 12 || !target.bytes().all(|b| b.is_ascii_alphanumeric()) { return std::ptr::null_mut(); }
    let password=(!password.is_empty()).then(||password.to_owned());
    let controller_name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let controller_name = if controller_name.trim().is_empty() { "iPhone".to_owned() } else { controller_name };
    let client = client::spawn_controller(true, (!server.is_empty()).then_some(server.clone()), target.clone(), controller_name.clone(), password.is_some());
    Box::into_raw(Box::new(Controller { client, server, target, controller_name, ready:None, session:None, crypto:HashMap::new(), active:false, allow_control:false, needs_password:false, pending_password:password, offers:HashMap::new(), incoming:HashMap::new(), next_offer:1, next_request:1, reported_offer:None, file_drop:false, direct_ready:false, ready_secret:None })) as *mut _
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_filedrop_start(server: *const c_char, target: *const c_char, code: *const c_char, name: *const c_char) -> *mut std::ffi::c_void {
    let (Ok(server), Ok(target), Ok(code), Ok(name)) = (unsafe{text(server)}, unsafe{text(target)}, unsafe{text(code)}, unsafe{text(name)}) else { return std::ptr::null_mut(); };
    if server.is_empty() || target.len() != 12 || !target.bytes().all(|b| b.is_ascii_alphanumeric()) || code.is_empty() { return std::ptr::null_mut(); }
    let controller_name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let controller_name = if controller_name.trim().is_empty() { "iPhone".to_owned() } else { controller_name };
    let client=client::spawn_controller_with_mode(false, Some(server.to_owned()), target.to_owned(), controller_name.clone(), false, true);
    Box::into_raw(Box::new(Controller { client, server:server.to_owned(), target:target.to_owned(), controller_name, ready:None, session:None, crypto:HashMap::new(), active:false, allow_control:false, needs_password:false, pending_password:Some(code.to_owned()), offers:HashMap::new(), incoming:HashMap::new(), next_offer:1, next_request:1, reported_offer:None, file_drop:true, direct_ready:false, ready_secret:None })) as *mut _
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_poll(handle: *mut std::ffi::c_void, timeout_ms: u32) -> *mut c_char {
    let Ok(controller) = c(handle) else { return error("連線已結束"); };
    match controller.client.events.recv_timeout(Duration::from_millis(timeout_ms.min(1000) as u64)) {
        Ok(NetEvent::Status(text)) => json(serde_json::json!({"event":"status","text":text})),
        Ok(NetEvent::Unreachable(reason)) => error(reason),
        Ok(NetEvent::Stopped) => json(serde_json::json!({"event":"stopped"})),
        Ok(NetEvent::DirectConnected(address)) => { controller.direct_ready=true; if let Err(e)=authenticate_when_ready(controller) { return error(e) }; json(serde_json::json!({"event":"direct_connected","address":address.to_string()})) },
        Ok(NetEvent::DirectRtt(ms)) => json(serde_json::json!({"event":"rtt","ms":ms})),
        Ok(NetEvent::Found {lan}) => { controller.direct_ready=lan; if let Err(e)=authenticate_when_ready(controller) { return error(e) }; json(serde_json::json!({"event":"route","lan":lan})) },
        Ok(NetEvent::Server(message)) => {
            let mut automatic_auth=false;
            match &message {
                ServerMessage::SessionReady { session_id, host_pake_message, secret_kind } => {
                    controller.session = Some(session_id.clone());
                    controller.ready = Some(Ready { session:session_id.clone(), host_message:host_pake_message.clone() });
                    if matches!(secret_kind, SecretKind::Confirmed) {
                        let secret = protocol::confirmed_secret(session_id);
                        controller.pending_password=None; automatic_auth=true;
                        controller.ready_secret=Some(secret); if let Err(e)=authenticate_when_ready(controller) { return error(e); }
                    } else if matches!(secret_kind, SecretKind::Password) || (controller.file_drop && matches!(secret_kind, SecretKind::OneTimeCode)) {
                        if let Some(secret)=controller.pending_password.take() { automatic_auth=true; controller.ready_secret=Some(secret); if let Err(e)=authenticate_when_ready(controller){return error(e)} }
                    }
                }
                ServerMessage::SessionActive {session_id, allow_control} => { controller.active=true; controller.allow_control=*allow_control; controller.session=Some(session_id.clone()); if controller.file_drop { let _ = send_raw(controller, session_id, b"\x16{\"role\":\"file_drop\"}"); } }
                ServerMessage::SessionWaiting {session_id} => { controller.session=Some(session_id.clone()); }
                ServerMessage::SessionOptions {password,confirm:_,..} => { controller.needs_password=*password && controller.pending_password.is_none(); }
                ServerMessage::SessionRejected {..} | ServerMessage::SessionEnded {..} => { controller.active=false; controller.allow_control=false; controller.crypto.clear(); }
                _ => {}
            }
            json(serde_json::json!({"event":"server","message":message,"automatic_auth":automatic_auth}))
        }
        Ok(NetEvent::Binary(packet)) => {
            let Some((session_id, encrypted)) = split_relay_frame(&packet) else { return error("無效的加密封包"); };
            let opened = match controller.crypto.get_mut(session_id) { Some(ch) => ch.open_bytes(session_id, encrypted).map_err(|e|e.to_string()), None => Err("session not ready".to_owned()) };
            let session = match opened {
                Ok(session) => session,
                Err(reason) => return json(serde_json::json!({"event":"transfer_error", "message":format!("加密連線收到無法驗證的資料：{reason}")})),
            };
            if session.first().is_some_and(|b| *b >= 16 && *b != b'{') {
                if let Some(event) = handle_share_message(controller, session_id, &session) { return json(event); }
                return std::ptr::null_mut();
            }
            if session.first() == Some(&b'{') {
                if let Ok(payload) = serde_json::from_slice::<SecurePayload>(&session) {
                    if controller.file_drop && matches!(payload, SecurePayload::Frame { .. }) {
                        controller.active = false;
                        let _ = controller.client.outbound.send(Outbound::Control(ClientMessage::CloseSession {
                            session_id: session_id.to_owned(),
                            reason: "檔案傳輸模式不相容：電腦啟動了遠端桌面".into(),
                        }));
                        return error("檔案傳輸模式不相容：電腦啟動了遠端桌面。請更新手機、電腦和協調伺服器後重試。");
                    }
                    if matches!(payload, SecurePayload::AuthChallenge) {
                        if let Some(id) = controller.session.clone() { if let Err(e)=send_payload(controller, &id, &SecurePayload::AuthConfirm) { return error(e); } }
                        return json(serde_json::json!({"event":"authenticated"}));
                    }
                    return json(serde_json::json!({"event":"payload","payload":payload}));
                }
            }
            if session.first().is_some_and(|b| *b == b'{') { return json(serde_json::json!({"event":"raw","data":STANDARD.encode(session)})); }
            json(serde_json::json!({"event":"raw","data":STANDARD.encode(session)}))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => std::ptr::null_mut(),
        Err(_) => error("連線已結束"),
    }
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_authenticate(handle: *mut std::ffi::c_void, secret: *const c_char) -> *mut c_char {
    let (Ok(controller), Ok(secret)) = (c(handle), unsafe{text(secret)}) else { return error("請輸入驗證碼或密碼"); };
    if controller.ready.is_some() { controller.ready_secret=Some(secret.to_owned()); return match authenticate_when_ready(controller) { Ok(())=>json(serde_json::json!({"event":"authenticating"})),Err(e)=>error(e) }; }
    if controller.needs_password {
        if let Some(session_id)=controller.session.take() { let _=controller.client.outbound.send(Outbound::Control(ClientMessage::CloseSession { session_id, reason:"Switching to password authentication".into() })); }
        let _=controller.client.outbound.send(Outbound::Stop);
        controller.client=client::spawn_controller(true,(!controller.server.is_empty()).then_some(controller.server.clone()),controller.target.clone(),controller.controller_name.clone(),true);
        controller.pending_password=Some(secret.to_owned()); controller.needs_password=false; controller.crypto.clear(); controller.session=None; controller.direct_ready=false; controller.ready_secret=None;
        return json(serde_json::json!({"event":"status","text":"正在使用遠端密碼重新連線…"}));
    }
    error("尚未收到電腦的驗證資料")
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_send_input(handle: *mut std::ffi::c_void, kind: u32, x: i32, y: i32, text_ptr: *const c_char) -> *mut c_char {
    let Ok(controller)=c(handle) else { return error("連線已結束"); };
    let Some(session)=controller.session.clone() else { return error("尚未連線"); };
    if !controller.active || !controller.allow_control { return error("這個工作階段僅允許觀看"); }
    let action=match kind {
        0=>InputAction::PointerMove{x:x.max(0) as u32,y:y.max(0) as u32},
        1=>InputAction::MouseButton{button:MouseButton::Left,pressed:x!=0},
        2=>InputAction::MouseButton{button:MouseButton::Right,pressed:x!=0},
        3=>InputAction::MouseButton{button:MouseButton::Middle,pressed:x!=0},
        4=>InputAction::Scroll{horizontal:x,vertical:y},
        5=>match unsafe{text(text_ptr)} {Ok(s)=>InputAction::Text{value:s.to_owned()},Err(e)=>return error(e)},
        6=>InputAction::Key{virtual_key:x.max(0).min(u16::MAX as i32) as u16,pressed:y!=0},
        _=>return error("未知的操作類型"),
    };
    match send_payload(controller,&session,&SecurePayload::Input(action)) {Ok(())=>std::ptr::null_mut(),Err(e)=>error(e)}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_send_lock(handle:*mut std::ffi::c_void) -> *mut c_char {
    let Ok(controller)=c(handle) else{return error("連線已結束")}; let Some(session)=controller.session.clone() else{return error("尚未連線")};
    if !controller.active || !controller.allow_control { return error("這個工作階段僅允許觀看"); }
    match send_payload(controller,&session,&SecurePayload::LockScreen){Ok(())=>std::ptr::null_mut(),Err(e)=>error(e)}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_set_lock_on_disconnect(handle:*mut std::ffi::c_void, enabled:i32) -> *mut c_char {
    let Ok(controller)=c(handle) else{return error("連線已結束")}; let Some(session)=controller.session.clone() else{return error("尚未連線")};
    match send_payload(controller,&session,&SecurePayload::SetLockOnDisconnect(enabled!=0)){Ok(())=>std::ptr::null_mut(),Err(e)=>error(e)}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_ack_frame(handle:*mut std::ffi::c_void) -> *mut c_char {
    let Ok(controller)=c(handle) else{return error("連線已結束")}; let Some(session)=controller.session.clone() else{return error("尚未連線")};
    match send_payload(controller,&session,&SecurePayload::FrameAck{sequence:u32::MAX}){Ok(())=>std::ptr::null_mut(),Err(e)=>error(e)}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_send_files(handle:*mut std::ffi::c_void, files_json:*const c_char) -> *mut c_char {
    let (Ok(controller),Ok(json_text))=(c(handle),unsafe{text(files_json)}) else{return error("無法讀取檔案清單")};
    if !controller.active { return error("尚未連線"); }
    let files:Vec<MobileFile>=match serde_json::from_str(json_text){Ok(v)=>v,Err(e)=>return error(e.to_string())};
    if files.is_empty() || files.len()>5000 { return error("每次請選擇 1 到 5000 個檔案"); }
    let mut entries=Vec::new(); let mut paths=Vec::new();
    for one in files { if !valid_path(&one.name) {return error("檔名包含不支援字元")}; let path=PathBuf::from(one.path); let Ok(meta)=std::fs::metadata(&path) else{return error("無法讀取所選檔案")}; if !meta.is_file(){continue}; entries.push(MobileEntry{path:one.name,size:meta.len(),folder:false,modified:0}); paths.push(path); }
    if entries.is_empty(){return error("沒有可傳送的檔案")};
    let offer=controller.next_offer; controller.next_offer=controller.next_offer.wrapping_add(1).max(1); controller.offers.insert(offer,paths);
    let mut message=vec![18]; message.extend(offer.to_be_bytes()); match serde_json::to_vec(&entries){Ok(j)=>message.extend(j),Err(e)=>return error(e.to_string())}
    let Some(session)=controller.session.clone() else{return error("尚未連線")};
    match send_raw(controller,&session,&message){Ok(())=>json(serde_json::json!({"event":"files_sent","count":entries.len(),"file_drop":controller.file_drop})),Err(e)=>error(e)}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_download_file(handle:*mut std::ffi::c_void, offer:u32, index:u32, destination:*const c_char) -> *mut c_char {
    let (Ok(controller), Ok(destination))=(c(handle),unsafe{text(destination)}) else{return error("下載參數錯誤")};
    let Some(entries)=controller.incoming.get(&offer) else{return error("檔案清單已失效")};
    let Some(entry)=entries.get(index as usize).cloned() else{return error("找不到所選檔案")};
    if entry.folder {return error("目前請逐一選取檔案，資料夾下載尚未支援")};
    if !valid_path(&entry.path) {return error("遠端檔名不安全")};
    let base=PathBuf::from(destination); let mut target=base.join(entry.path.replace('\\',"/"));
    if let Some(parent)=target.parent(){if let Err(e)=std::fs::create_dir_all(parent){return error(e.to_string())}}
    if target.exists(){ let stem=target.file_stem().and_then(|x|x.to_str()).unwrap_or("file").to_owned();let ext=target.extension().and_then(|x|x.to_str()).map(|x|format!(".{x}")).unwrap_or_default();let parent=target.parent().unwrap_or(&base).to_owned();let mut i=2;loop{let candidate=parent.join(format!("{stem} ({i}){ext}"));if !candidate.exists(){target=candidate;break}i+=1;} }
    let part=target.with_extension(format!("{}omd-part",target.extension().and_then(|x|x.to_str()).map(|e|format!("{e}.")).unwrap_or_default()));
    let result=(||->Result<(),String>{
        let mut file=File::create(&part).map_err(|e|e.to_string())?;let session=controller.session.clone().ok_or("尚未連線")?;let mut offset=0u64;let mut request=controller.next_request;
        while offset<entry.size {
            let length=(entry.size-offset).min(65536) as u32; let mut message=vec![19];
            for value in [request,offer,index,(offset>>32) as u32,offset as u32,length]{message.extend(value.to_be_bytes())}
            send_raw(controller,&session,&message)?;
            let deadline=std::time::Instant::now()+Duration::from_secs(35);let mut received=None;
            while received.is_none(){let left=deadline.saturating_duration_since(std::time::Instant::now());if left.is_zero(){return Err("等待檔案資料逾時".into())}
                let event=controller.client.events.recv_timeout(left).map_err(|_|"等待檔案資料逾時".to_owned())?;
                if let NetEvent::Binary(packet)=event {if let Some((sid,encrypted))=split_relay_frame(&packet){if sid==session {let channel=controller.crypto.get_mut(sid).ok_or("加密連線已結束")?;let plain=channel.open_bytes(sid,encrypted).map_err(|e|e.to_string())?;if plain.len()>=5 && (plain[0]==20 || plain[0]==21) && u32::from_be_bytes(plain[1..5].try_into().unwrap())==request {if plain[0]==21{return Err("對方拒絕傳送此檔案".into())}received=Some(plain[5..].to_vec());}}}}
            }
            let data=received.unwrap(); if data.len()!=length as usize{return Err("收到的檔案片段長度不正確".into())};file.write_all(&data).map_err(|e|e.to_string())?;offset+=data.len() as u64;request=request.wrapping_add(1).max(1);controller.next_request=request;
        }
        file.sync_all().map_err(|e|e.to_string())?; drop(file);std::fs::rename(&part,&target).map_err(|e|e.to_string())?;Ok(())
    })();
    match result {Ok(())=>json(serde_json::json!({"event":"downloaded","path":target.to_string_lossy()})),Err(e)=>{let _=std::fs::remove_file(&part);error(e)}}
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn omd_controller_close(handle:*mut std::ffi::c_void) { if handle.is_null(){return}; let mut controller=unsafe{Box::from_raw(handle as *mut Controller)}; if let Some(session)=controller.session.take(){let _=controller.client.outbound.send(Outbound::Control(ClientMessage::CloseSession{session_id:session,reason:"iPhone disconnected".into()}));} let _=controller.client.outbound.send(Outbound::Stop); }

#[cfg(test)]
mod file_drop_event_tests {
    use super::{about_event, file_drop_event};

    #[test]
    fn desktop_status_and_progress_are_recognized() {
        for status in ["ready", "accepted", "progress", "completed", "failed"] {
            let body = format!(r#"{{"status":"{status}","done":12,"total":30}}"#);
            let event = file_drop_event(body.as_bytes()).unwrap();
            assert_eq!(event["event"], "file_drop_status");
            assert_eq!(event["status"], status);
        }
        assert!(file_drop_event(br#"{"status":"unknown"}"#).is_none());
        assert!(file_drop_event(&vec![b' '; 4097]).is_none());
    }

    #[test]
    fn desktop_file_drop_about_confirms_readiness_only_for_file_drop() {
        let body = br#"{"role":"file_drop","specs":null}"#;
        assert_eq!(about_event(body, true).unwrap()["status"], "ready");
        assert!(about_event(body, false).is_none());
        let remote = about_event(br#"{"role":"normal","specs":{"system":"Windows"}}"#, false).unwrap();
        assert_eq!(remote["event"], "peer_specs");
    }
}
