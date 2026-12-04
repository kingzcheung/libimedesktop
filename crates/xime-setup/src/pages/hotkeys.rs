use crate::components::settings::{settings_group, settings_item, settings_page};
use crate::components::widgets::{
    button_disabled, button_primary, card_style, kbd, pick_list_menu_style, pick_list_style,
    switch, text_button, text_input_style,
};
use crate::state::{Message, ModifierKey, SettingsState, MODIFIER_ACTIONS};
use crate::theme::ThemeColors;
use iced::widget::{column, container, pick_list, row, text, text_input, Space};
use iced::{Alignment, Element, Length};

pub fn view<'a>(settings: &'a SettingsState, colors: &'a ThemeColors) -> Element<'a, Message> {
    let display_name = xime_config::app_metadata().display_name;
    settings_page(
        "快捷键",
        colors,
        vec![
            settings_group(
                "常用快捷键",
                Some(format!("{display_name} 输入法快捷键配置")),
                colors,
                vec![
                    settings_item(
                        "中/英切换",
                        Some("切换中文/英文输入模式"),
                        colors,
                        kbd("Shift", colors),
                    ),
                    settings_item(
                        "中/英切换",
                        Some("切换中文/英文输入模式（备选）"),
                        colors,
                        kbd("Ctrl+Space", colors),
                    ),
                    settings_item(
                        "全/半角切换",
                        Some("切换全角/半角符号"),
                        colors,
                        kbd("Ctrl+.", colors),
                    ),
                    settings_item(
                        "中/英标点切换",
                        Some("切换中文/英文标点"),
                        colors,
                        kbd("Ctrl+,", colors),
                    ),
                ],
            ),
            settings_group(
                "候选词选择",
                Some("候选词翻页和选择"),
                colors,
                vec![
                    settings_item("下一页", Some("候选词翻到下一页"), colors, kbd("[", colors)),
                    settings_item("上一页", Some("候选词翻到上一页"), colors, kbd("]", colors)),
                ],
            ),
            modifier_group(settings, colors),
            settings_group(
                "操作",
                None::<String>,
                colors,
                vec![
                    settings_item(
                        "显示字根",
                        Some("按住 Ctrl 键显示当前按键对应的五笔字根"),
                        colors,
                        kbd("Ctrl", colors),
                    ),
                    row![button_primary("重新部署", colors, Message::DeploySchemas)].into(),
                ],
            ),
        ],
    )
}

/// 「修饰键行为」分组：Caps Lock / Shift / Control 按下时干什么。
///
/// 这组不是快捷键的展示，而是 rime `ascii_composer` 的配置：它属于**全局**
/// （写 `default.custom.yaml`），不属于任何一个方案——`AsciiComposer::LoadConfig`
/// 先读当前方案的 config，方案没声明才回落到全局 `default`，而我们的方案都不声明。
/// 真要按方案定制必须整套写 5 个键：只写一个会让该方案的 `switch_key` map 只剩
/// 一项，其余键全部退化成 `noop`。
fn modifier_group<'a>(
    settings: &'a SettingsState,
    colors: &'a ThemeColors,
) -> Element<'a, Message> {
    let colors = *colors;
    let page = &settings.hotkeys;

    if page.loading && !page.loaded {
        return settings_group(
            "按键行为",
            Some("读取中…"),
            &colors,
            vec![text("正在读取修饰键配置…")
                .size(13)
                .color(colors.foreground_muted)
                .into()],
        );
    }

    if let Some(error) = &page.error {
        return settings_group(
            "按键行为",
            Some("读取失败"),
            &colors,
            vec![text(error.as_str())
                .size(13)
                .color(colors.error_dim)
                .into()],
        );
    }

    let draft = &page.draft;
    let mut items: Vec<Element<'a, Message>> = Vec::with_capacity(8);

    let hotkey_input = text_input("F4", &page.switcher)
        .size(13)
        .padding([6, 8])
        .width(Length::Fixed(190.0))
        .style(move |_theme, status| text_input_style(&colors, status))
        .on_input(Message::ModifierHotkeysChanged);
    items.push(settings_item(
        "方案选单快捷键",
        Some("switcher/hotkeys · 弹出方案选单的键，多个用逗号分隔"),
        &colors,
        hotkey_input.into(),
    ));

    items.push(settings_item(
        "Caps Lock 保持系统行为",
        Some("ascii_composer/good_old_caps_lock · 打开时不拿 Caps Lock 切中英文"),
        &colors,
        row![
            text(if draft.good_old_caps_lock {
                "保持原样"
            } else {
                "用来切中英文"
            })
            .size(12)
            .color(colors.foreground_muted),
            switch(
                draft.good_old_caps_lock,
                &colors,
                Message::ModifierGoodOldCapsLock
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    ));

    for (key, label, hint) in [
        (
            ModifierKey::CapsLock,
            "Caps Lock 按下时",
            "ascii_composer/switch_key/Caps_Lock",
        ),
        (
            ModifierKey::ShiftL,
            "左 Shift 按下时",
            "ascii_composer/switch_key/Shift_L",
        ),
        (
            ModifierKey::ShiftR,
            "右 Shift 按下时",
            "ascii_composer/switch_key/Shift_R",
        ),
        (
            ModifierKey::ControlL,
            "左 Control 按下时",
            "ascii_composer/switch_key/Control_L",
        ),
        (
            ModifierKey::ControlR,
            "右 Control 按下时",
            "ascii_composer/switch_key/Control_R",
        ),
    ] {
        items.push(settings_item(
            label,
            Some(hint),
            &colors,
            modifier_picker(key, draft.action(key), &colors),
        ));
    }

    // 应用 / 恢复默认：与「选项」页同一套规矩——点应用才写文件并部署。
    let dirty = page.is_dirty();
    let mut footer = column![].spacing(8).width(Length::Fill);
    footer = footer.push(
        text("改的是全局配置；点「应用」后写入并部署，切换输入框或重启输入法后生效。")
            .size(12)
            .color(colors.foreground_muted),
    );
    let mut actions = row![]
        .spacing(12)
        .align_y(Alignment::Center)
        .push(text_button("恢复默认", &colors, Message::ModifiersReset))
        .push(Space::new().width(Length::Fill));
    if dirty {
        actions = actions.push(button_primary("应用", &colors, Message::ModifiersApply));
    } else {
        actions = actions.push(button_disabled("应用", &colors));
    }
    footer = footer.push(actions);
    items.push(footer.into());

    settings_group(
        "按键行为",
        Some("方案选单快捷键 + Caps Lock / Shift / Control 按下时的动作（全局设置）"),
        &colors,
        items,
    )
}

/// 修饰键动作下拉：显示中文名，回传 rime 认的英文值。
fn modifier_picker<'a>(
    key: ModifierKey,
    current: &str,
    colors: &ThemeColors,
) -> Element<'a, Message> {
    let colors = *colors;
    let choices: Vec<ModifierChoice> = MODIFIER_ACTIONS
        .iter()
        .map(|(value, label)| ModifierChoice {
            value,
            label,
        })
        .collect();
    let selected = choices.iter().find(|c| c.value == current).cloned();
    pick_list(choices, selected, move |choice: ModifierChoice| {
        Message::ModifierSet(key, choice.value.to_string())
    })
    .text_size(12)
    .padding([4, 8])
    .width(Length::Fixed(170.0))
    .style(move |_theme, status| pick_list_style(&colors, status))
    .menu_style(pick_list_menu_style(&colors))
    .into()
}

/// 修饰键下拉项：值和显示名分开（rime 认的是 `commit_code` 这种英文值）。
#[derive(Clone, PartialEq, Eq)]
struct ModifierChoice {
    value: &'static str,
    label: &'static str,
}

impl std::fmt::Display for ModifierChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

/// 卡片样式（与其它页保持一致；这里只用一次，留着方便以后加分组）。
#[allow(dead_code)]
fn card(colors: &ThemeColors) -> impl Fn(&iced::Theme) -> container::Style {
    let colors = *colors;
    move |_| card_style(&colors)
}
