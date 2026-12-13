//! Bilingual localization support: Traditional Chinese (`zh-TW`) and English (`en`).
use std::sync::atomic::{AtomicBool, Ordering};

static IS_ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn is_english(code: &str) -> bool {
    code == "en"
}

pub fn set_language_code(code: &str) {
    IS_ENGLISH.store(is_english(code), Ordering::Relaxed);
}

pub fn current_is_english() -> bool {
    IS_ENGLISH.load(Ordering::Relaxed)
}

#[inline]
pub fn tr_bool(en: bool, zh: &'static str, en_text: &'static str) -> &'static str {
    if en { en_text } else { zh }
}

#[inline]
pub fn tr(zh: &'static str, en_text: &'static str) -> &'static str {
    tr_bool(current_is_english(), zh, en_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_switches_and_translates() {
        assert_eq!(tr_bool(false, "設定", "Settings"), "設定");
        assert_eq!(tr_bool(true, "設定", "Settings"), "Settings");
        let prev = current_is_english();
        set_language_code("en");
        assert_eq!(tr("連線", "Connect"), "Connect");
        set_language_code(if prev { "en" } else { "zh-TW" });
    }
}
