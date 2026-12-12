//! Firebase authentication for the desktop client. Remote access continues to
//! require the host's consent and PAKE authentication independently of login.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct AuthSettings {
    pub firebase_api_key: String,
    pub google_client_id: String,
    pub google_client_secret: String,
}

impl AuthSettings {
    pub fn load() -> Result<Self> {
        let path = std::env::current_exe()?.with_file_name("auth-config.json");
        let mut settings: Self = if path.exists() {
            serde_json::from_slice(&std::fs::read(path)?).context("auth-config.json 格式錯誤")?
        } else {
            Self::default()
        };
        for (key, value) in [
            (
                "REMOTEDESK_FIREBASE_API_KEY",
                &mut settings.firebase_api_key,
            ),
            (
                "REMOTEDESK_GOOGLE_CLIENT_ID",
                &mut settings.google_client_id,
            ),
            (
                "REMOTEDESK_GOOGLE_CLIENT_SECRET",
                &mut settings.google_client_secret,
            ),
        ] {
            if let Ok(setting) = std::env::var(key) {
                *value = setting;
            }
        }
        Ok(settings)
    }

    pub fn email_ready(&self) -> bool {
        !self.firebase_api_key.trim().is_empty()
    }
    pub fn google_ready(&self) -> bool {
        self.email_ready() && !self.google_client_id.trim().is_empty()
    }
}

pub struct Account {
    pub email: String,
    pub uid: String,
}

fn http() -> Result<Client> {
    // Use the same provider as axum-server and install it before reqwest's
    // internal runtime builds TLS connections. A prior installation is fine.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(Client::builder().timeout(Duration::from_secs(25)).build()?)
}

fn response(response: reqwest::blocking::Response) -> Result<Value> {
    let status = response.status();
    let value: Value = response.json().context("驗證服務回應無法讀取")?;
    if !status.is_success() {
        let code = value["error"]["message"].as_str().unwrap_or("");
        let message = match code.split(" : ").next().unwrap_or(code) {
            "EMAIL_EXISTS" => "此電子郵件已註冊，請改用登入。",
            "INVALID_LOGIN_CREDENTIALS" | "INVALID_PASSWORD" | "EMAIL_NOT_FOUND" => {
                "電子郵件或密碼不正確。"
            }
            "INVALID_EMAIL" => "請輸入有效的電子郵件。",
            "TOO_MANY_ATTEMPTS_TRY_LATER" => "嘗試次數過多，請稍後再試。",
            "USER_DISABLED" => "此帳號已停用。",
            "OPERATION_NOT_ALLOWED" => "請在 Firebase 啟用此登入方式。",
            "WEAK_PASSWORD" => "請使用至少 8 個字元的密碼。",
            _ => "驗證服務無法完成要求，請檢查專案設定或稍後再試。",
        };
        bail!("{message}");
    }
    Ok(value)
}

fn firebase(settings: &AuthSettings, operation: &str, body: Value) -> Result<Value> {
    ensure!(settings.email_ready(), "尚未設定 Firebase API Key");
    let mut url = Url::parse(&format!(
        "https://identitytoolkit.googleapis.com/v1/accounts:{operation}"
    ))?;
    url.query_pairs_mut()
        .append_pair("key", &settings.firebase_api_key);
    response(
        http()?
            .post(url)
            .json(&body)
            .send()
            .context("無法連線至驗證服務，請檢查網路")?,
    )
}

fn account(value: Value) -> Result<Account> {
    Ok(Account {
        email: value["email"]
            .as_str()
            .context("驗證服務未傳回電子郵件")?
            .to_owned(),
        uid: value["localId"]
            .as_str()
            .context("驗證服務未傳回使用者 ID")?
            .to_owned(),
    })
}

pub fn email_auth(
    settings: &AuthSettings,
    email: &str,
    password: &str,
    register: bool,
) -> Result<Account> {
    ensure!(
        !email.trim().is_empty() && !password.is_empty(),
        "請輸入電子郵件與密碼"
    );
    ensure!(
        !register || password.chars().count() >= 8,
        "密碼至少需要 8 個字元"
    );
    account(firebase(
        settings,
        if register {
            "signUp"
        } else {
            "signInWithPassword"
        },
        json!({
            "email": email.trim(), "password": password, "returnSecureToken": true,
        }),
    )?)
}

pub fn reset_password(settings: &AuthSettings, email: &str) -> Result<()> {
    ensure!(!email.trim().is_empty(), "請先填寫電子郵件");
    firebase(
        settings,
        "sendOobCode",
        json!({"requestType": "PASSWORD_RESET", "email": email.trim()}),
    )?;
    Ok(())
}

fn callback_code(target: &str, expected_state: &str) -> Result<String> {
    let url = Url::parse(&format!("http://127.0.0.1{target}"))?;
    ensure!(url.path() == "/callback", "無效的回呼路徑");
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    ensure!(
        query.get("state").map(String::as_str) == Some(expected_state),
        "登入驗證狀態不符，請重新登入"
    );
    ensure!(!query.contains_key("error"), "Google 登入已取消或未獲授權");
    query.get("code").cloned().context("Google 未傳回授權碼")
}

pub fn google_auth(settings: &AuthSettings, cancel: &Arc<AtomicBool>) -> Result<Account> {
    ensure!(settings.google_ready(), "尚未設定 Google 登入");
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let state = Uuid::new_v4().simple().to_string();
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse("https://accounts.google.com/o/oauth2/v2/auth")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", settings.google_client_id.as_str()),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", "openid email profile"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ]);
    webbrowser::open(url.as_str()).context("無法開啟瀏覽器")?;
    let deadline = Instant::now() + Duration::from_secs(180);
    let code = loop {
        ensure!(!cancel.load(Ordering::Relaxed), "登入已取消");
        ensure!(Instant::now() < deadline, "Google 登入逾時，請重試");
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while request.len() < 16_384 && !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let target = request
                    .lines()
                    .next()
                    .unwrap_or("")
                    .strip_prefix("GET ")
                    .and_then(|line| line.split_whitespace().next())
                    .unwrap_or("");
                let result = callback_code(target, &state);
                let body = "<!doctype html><meta charset=utf-8><title>Open-MyDesk</title><p>請返回 Open-MyDesk 完成登入。您可以關閉此分頁。</p>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                if let Ok(code) = result {
                    break code;
                }
                // Ignore unrelated or forged localhost requests. Only the
                // browser callback carrying our unpredictable state can finish.
                if let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) {
                    if url.query_pairs().any(|(k, v)| k == "state" && v == state)
                        && url.query_pairs().any(|(k, _)| k == "error")
                    {
                        bail!("Google 登入已取消或未獲授權");
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(error) => return Err(error.into()),
        }
    };
    ensure!(!cancel.load(Ordering::Relaxed), "登入已取消");
    let mut form = vec![
        ("client_id", settings.google_client_id.as_str()),
        ("code", &code),
        ("code_verifier", &verifier),
        ("redirect_uri", &redirect),
        ("grant_type", "authorization_code"),
    ];
    if !settings.google_client_secret.is_empty() {
        form.push(("client_secret", &settings.google_client_secret));
    }
    let token = response(
        http()?
            .post("https://oauth2.googleapis.com/token")
            .form(&form)
            .send()?,
    )?;
    let id_token = token["id_token"]
        .as_str()
        .context("Google 未傳回身分憑證")?;
    let post_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("id_token", id_token)
        .append_pair("providerId", "google.com")
        .finish();
    // Firebase verifies the Google credential; no client-side JWT decoding or
    // unverified email is used to declare a successful login.
    account(firebase(
        settings,
        "signInWithIdp",
        json!({
            "postBody": post_body, "requestUri": "http://localhost", "returnSecureToken": true,
        }),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn https_client_initializes_with_the_servers_crypto_provider() {
        assert!(http().is_ok());
    }
    #[test]
    fn callback_requires_matching_state_and_path() {
        assert_eq!(
            callback_code("/callback?state=expected&code=a%2Bb", "expected").unwrap(),
            "a+b"
        );
        assert!(callback_code("/callback?state=forged&code=abc", "expected").is_err());
        assert!(callback_code("/other?state=expected&code=abc", "expected").is_err());
        assert!(callback_code("/callback?state=expected&error=access_denied", "expected").is_err());
        assert!(callback_code("/callback?state=expected", "expected").is_err());
    }
    #[test]
    fn incomplete_configuration_and_empty_input_are_rejected() {
        assert!(!AuthSettings::default().google_ready());
        assert!(email_auth(&AuthSettings::default(), "", "", true).is_err());
        assert!(email_auth(&AuthSettings::default(), "a@b.com", "short", true).is_err());
    }
}
