# src/auth.rs

- AuthSettings · struct · L23-L27 — pub struct AuthSettings
- load · function · L30-L56 — pub fn load() -> Result<Self>
- email_ready · function · L58-L60 — pub fn email_ready(&self) -> bool
- google_ready · function · L61-L63 — pub fn google_ready(&self) -> bool
- Account · struct · L66-L69 — pub struct Account
- http · function · L71-L76 — fn http() -> Result<Client>
- response · function · L78-L98 — fn response(response: reqwest::blocking::Response) -> Result<Value>
- firebase · function · L100-L114 — fn firebase(settings: &AuthSettings, operation: &str, body: Value) -> Result<Value>
- account · function · L116-L127 — fn account(value: Value) -> Result<Account>
- email_auth · function · L129-L154 — pub fn email_auth(
- reset_password · function · L156-L164 — pub fn reset_password(settings: &AuthSettings, email: &str) -> Result<()>
- callback_code · function · L166-L176 — fn callback_code(target: &str, expected_state: &str) -> Result<String>
- google_auth · function · L178-L285 — pub fn google_auth(settings: &AuthSettings, cancel: &Arc<AtomicBool>) -> Result<Account>
- tests · module · L288-L311 — mod tests
- https_client_initializes_with_the_servers_crypto_provider · function · L291-L293 — fn https_client_initializes_with_the_servers_crypto_provider()
- callback_requires_matching_state_and_path · function · L295-L304 — fn callback_requires_matching_state_and_path()
- incomplete_configuration_and_empty_input_are_rejected · function · L306-L310 — fn incomplete_configuration_and_empty_input_are_rejected()
