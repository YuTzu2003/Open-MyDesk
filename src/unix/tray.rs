pub enum Tray {}
impl Tray {
    pub fn notify(&self, _: &str) {
        match *self {}
    }
}
