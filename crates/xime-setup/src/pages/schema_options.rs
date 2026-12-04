//! 输入方案页「选项」tab：把方案声明的 `switches:` 做成可视化开关。
//!
//! 数据全部来自 [`xime_config::load_schema_options`]（读 librime **已部署**的方案
//! 配置），所以：
//!
//! - 标签取自方案自己的 `states:`（`中文 / 英文`、`半角 / 全角`、`简体 / 繁体`…），
//!   不维护内置中文名字典，任何第三方方案都能正确显示；
//! - 写入方式是给 `<方案>.custom.yaml` 的 `patch:` 加 `switches/@N/reset`，
//!   不碰方案目录里的原文件；
//! - 应用后要部署才生效，部署由 `SettingsState::apply_schema_options` 落到后台。

use crate::components::widgets::{
    badge, button_disabled, button_primary, card_style, pick_list_menu_style, pick_list_style,
    semibold, switch, tab_bar, text_button,
};
use crate::state::{Message, SchemaOptionsPageState, SettingsState};
use crate::theme::ThemeColors;
use iced::widget::{column, container, pick_list, row, text, Space};
use iced::{Alignment, Element, Length};
use xime_config::SchemaOptions;

pub fn view<'a>(settings: &'a SettingsState, colors: &'a ThemeColors) -> Element<'a, Message> {
    let colors = *colors;
    let page = &settings.input_schema.options;

    let mut content = column![].spacing(12).width(Length::Fill);

    // 状态徽章：把「读到了 / 没部署 / 读失败 / 读取中」四种情况摆在标题边上，
    // 因为「空列表」和「没部署」在界面上长得一样，必须显式区分。
    let (label, fg, bg) = if page.loading {
        ("读取中…", colors.foreground_muted, colors.surface_variant)
    } else if page.error.is_some() {
        ("读取失败", colors.on_error, colors.error_dim)
    } else {
        match &page.options {
            SchemaOptions::Ready { .. } => ("已就绪", colors.on_primary, colors.primary_dim),
            SchemaOptions::NotDeployed => ("未部署", colors.on_error, colors.error_dim),
        }
    };

    // 标题行：**方案下拉** + 状态徽章 + 右侧动作。
    //
    // 下拉必须长在这一页上：选项是按方案来的，一个方案一套开关。之前这一页只是
    // 跟着「已安装」列表的选中项走，界面上不写方案名，用户看到一张没有主人的开关
    // 列表（比如 melt_eng 只有一个 `ascii_mode` → 只显示「ASCII-OFF」），会以为功能
    // 坏了。选择走 `Message::OptionsSelectSchema`：只换「要编辑哪个方案」，不切换
    // 当前方案、不部署——落盘和部署都只发生在点「应用」时。
    content = content.push(
        row![
            text("方案选项")
                .size(15)
                .font(semibold())
                .color(colors.foreground),
            scheme_picker(settings, &colors),
            badge(label, fg, bg),
            Space::new().width(Length::Fill),
            text_button("显示配置文件", &colors, reveal_message(page)),
            text_button("重新读取", &colors, Message::SchemaOptionsReload),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    );

    let editing = settings
        .input_schema
        .available_schemas
        .get(settings.input_schema.selected_schema)
        .map(|info| format!("正在编辑「{}」（{}）· ", info.name, info.schema_id))
        .unwrap_or_default();
    content = content.push(
        text(format!(
            "{editing}开关由方案自己声明，名称取自方案里的 states；改动写入该方案的 custom 配置，点「应用」后部署生效。"
        ))
        .size(12)
        .color(colors.foreground_muted),
    );

    if let Some(error) = &page.error {
        content = content.push(hint_card(error.as_str(), false, &colors));
        return content.into();
    }

    if page.loading && !page.loaded {
        content = content.push(hint_card("正在读取方案选项…", false, &colors));
        return content.into();
    }

    match &page.options {
        SchemaOptions::NotDeployed => {
            content = content.push(hint_card(
                "这个方案还没有部署产物，读不到它的选项。先点右上角「部署方案」，再回来调整。",
                false,
                &colors,
            ));
        }
        SchemaOptions::Ready { switches, .. } => {
            if switches.is_empty() {
                content = content.push(hint_card(
                    "这个方案没有声明任何开关（switches）。",
                    false,
                    &colors,
                ));
                return content.into();
            }
            let mut list = column![].spacing(0).width(Length::Fill);
            for (index, switch_def) in switches.iter().enumerate() {
                let value = page.value_of(index);
                let changed = value != switch_def.effective_reset();
                list = list.push(switch_row(page, switch_def, index, value, changed, &colors));
            }
            content = content.push(
                container(list)
                    .width(Length::Fill)
                    .style(move |_| card_style(&colors)),
            );

            let dirty = page.is_dirty();
            let mut footer = row![]
                .spacing(12)
                .align_y(Alignment::Center)
                .push(text_button(
                    "恢复方案默认",
                    &colors,
                    Message::SchemaOptionsReset,
                ))
                .push(Space::new().width(Length::Fill));
            if dirty {
                footer = footer.push(button_primary("应用", &colors, Message::SchemaOptionsApply));
            } else {
                footer = footer.push(button_disabled("应用", &colors));
            }
            content = content.push(footer);
            content = content.push(
                text("注：改的是方案的默认状态，输入法进程不会热重载——切到别的输入框（或重启输入法）后生效。")
                    .size(12)
                    .color(colors.foreground_muted),
            );
        }
    }

    content.into()
}

/// 「显示配置文件」：有 custom 文件就选中它，没有就打开配置目录。
///
/// 这一页写入的就是 `<方案>.custom.yaml`，用户想核对/手改时用得着。
fn reveal_message(page: &SchemaOptionsPageState) -> Message {
    if page.schema_id.is_empty() {
        Message::OpenRimeDir
    } else {
        Message::RevealSchemaConfig(page.schema_id.clone())
    }
}

/// 下拉里的一个方案。
///
/// `pick_list` 要求选项实现 `ToString`；直接拿下标当下拉项会显示成数字，所以包
/// 一层。`index` 指回 `available_schemas`，选中后发 [`Message::OptionsSelectSchema`]
/// ——这一页只换「要编辑谁」，不切当前方案、不部署；落盘只发生在点「应用」时。
#[derive(Clone, PartialEq, Eq)]
struct SchemeChoice {
    index: usize,
    label: String,
}

impl std::fmt::Display for SchemeChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// 方案下拉：`显示名（schema_id）`。
///
/// 只列方案名不够——雾凇那套里有 `rime_ice` / `double_pinyin` / `t9` 等，名字都
/// 叫「雾凇拼音」系列，带上 id 才分得清。
fn scheme_picker<'a>(settings: &'a SettingsState, colors: &ThemeColors) -> Element<'a, Message> {
    let choices: Vec<SchemeChoice> = settings
        .input_schema
        .available_schemas
        .iter()
        .enumerate()
        .map(|(index, info)| SchemeChoice {
            index,
            label: format!("{}（{}）", info.name, info.schema_id),
        })
        .collect();
    if choices.is_empty() {
        return text("").size(12).into();
    }
    let colors = *colors;
    let selected = choices
        .get(settings.input_schema.selected_schema)
        .cloned();
    pick_list(choices, selected, |choice: SchemeChoice| {
        Message::OptionsSelectSchema(choice.index)
    })
    .placeholder("选择方案")
    .text_size(12)
    .padding([4, 8])
    .width(Length::Shrink)
    .style(move |_theme, status| pick_list_style(&colors, status))
    .menu_style(pick_list_menu_style(&colors))
    .into()
}

/// 一行开关：左边是当前状态名 + 选项名，右边是控件。
///
/// `states` 只有两项（或没有）时渲染成开关；三项以上渲染成分段选择——Rime 的
/// 开关可以是多态（例如 `[简体, 繁体, 香港]`），硬当布尔处理会写错 reset。
fn switch_row<'a>(
    page: &'a SchemaOptionsPageState,
    switch_def: &'a xime_config::SchemaSwitch,
    index: usize,
    value: i32,
    changed: bool,
    colors: &ThemeColors,
) -> Element<'a, Message> {
    let colors = *colors;

    let title_color = if changed {
        colors.primary
    } else {
        colors.foreground
    };
    let mut labels = column![
        text(switch_def.label_at(value))
            .size(14)
            .font(semibold())
            .color(title_color),
        text(switch_def.name.clone())
            .size(11)
            .color(colors.foreground_muted),
    ]
    .spacing(2);

    // 未应用的改动加一行「原值」提示，避免用户忘了自己拨过什么。
    if changed {
        labels = labels.push(
            text(format!(
                "未应用 · 原为「{}」",
                switch_def.label_at(switch_def.effective_reset())
            ))
            .size(11)
            .color(colors.primary),
        );
    }

    let control: Element<'a, Message> = if switch_def.is_toggle() {
        let on = value != 0;
        let mut toggle = row![].spacing(8).align_y(Alignment::Center);
        // 两端各标一下状态名，比裸开关好认（方案自己给的词最准）。
        if switch_def.states.len() >= 2 {
            toggle = toggle
                .push(
                    text(switch_def.states[0].clone())
                        .size(12)
                        .color(colors.foreground_muted),
                )
                .push(switch(on, &colors, move |checked| {
                    Message::SchemaOptionSet(index, if checked { 1 } else { 0 })
                }))
                .push(
                    text(switch_def.states[1].clone())
                        .size(12)
                        .color(colors.foreground_muted),
                );
        } else {
            toggle = toggle.push(switch(on, &colors, move |checked| {
                Message::SchemaOptionSet(index, if checked { 1 } else { 0 })
            }));
        }
        toggle.into()
    } else {
        let names: Vec<&'a str> = switch_def.states.iter().map(String::as_str).collect();
        let active = value.max(0) as usize;
        tab_bar(
            &names,
            active.min(names.len().saturating_sub(1)),
            &colors,
            move |i| Message::SchemaOptionSet(index, i as i32),
        )
    };

    let _ = page;
    container(
        row![labels, Space::new().width(Length::Fill), control]
            .spacing(16)
            .align_y(Alignment::Center)
            .padding([10, 14]),
    )
    .width(Length::Fill)
    .style(move |_| container::Style {
        border: iced::Border {
            color: colors.border,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

fn hint_card<'a>(message: &'a str, _warn: bool, colors: &ThemeColors) -> Element<'a, Message> {
    let colors = *colors;
    container(text(message).size(13).color(colors.foreground_muted))
        .width(Length::Fill)
        .padding(16)
        .style(move |_| card_style(&colors))
        .into()
}
