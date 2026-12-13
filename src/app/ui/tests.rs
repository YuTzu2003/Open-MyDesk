use super::{history::duration, remote::clock_time, *};

#[test]
fn durations_are_short() {
    let text = |seconds| duration(Some(chrono::TimeDelta::seconds(seconds)));
    assert_eq!(text(-3), "0 秒");
    assert_eq!(text(125), "2 分 5 秒");
    assert_eq!(text(7384), "2 小時 3 分");
    assert_eq!(duration(None), "");
    assert_eq!(clock_time(65), "01:05");
    assert_eq!(clock_time(3725), "1:02:05");
}

#[test]
fn device_ids_are_grouped_in_fours() {
    assert_eq!(group_id("ABCD1234EF56"), "ABCD 1234 EF56");
    assert_eq!(group_id(""), "");
}

#[test]
fn chinese_input_is_off_for_ids_and_passwords_only() {
    let ctx = egui::Context::default();
    let mut text = String::new();
    let mut ime = |english: bool| {
        let mut output = None;
        for _ in 0..3 {
            let mut result = ctx.run_ui(Default::default(), |ui| {
                let field = ui.add(input(&mut text, ""));
                field.request_focus();
                if english {
                    english_only(ui, &field);
                }
            });
            result.textures_delta.clear();
            output = result.platform_output.ime;
        }
        output.is_some()
    };
    assert!(ime(false));
    assert!(!ime(true));
}
