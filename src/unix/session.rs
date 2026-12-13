use anyhow::{Result, bail};
pub const BACKGROUND: &str = "--background";
pub fn screen_available() -> bool {
    true
}
pub fn in_remote_desktop() -> bool {
    false
}
pub fn starts_with_windows() -> bool {
    false
}
pub fn can_take_over() -> bool {
    false
}
pub fn set_start_with_windows(_: bool) -> Result<()> {
    bail!("Windows only")
}
pub fn set_take_over(_: bool) -> Result<()> {
    bail!("Windows only")
}
pub fn take_over() -> Result<()> {
    bail!("Windows only")
}
