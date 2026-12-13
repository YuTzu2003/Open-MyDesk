use crate::share::RemoteFiles;

pub fn text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}
pub enum SystemClipboard {}
impl SystemClipboard {
    pub fn read_for(&self, _: String) {
        match *self {}
    }
    pub fn forget(&self, _: String) {
        match *self {}
    }
    pub fn set_text(&self, _: String) {
        match *self {}
    }
    pub fn set_files(&self, _: RemoteFiles) {
        match *self {}
    }
}
