//! Tray-иконка через ksni (StatusNotifierItem / D-Bus).

use std::sync::mpsc::Sender;

use ksni::menu::{MenuItem, StandardItem};
use ksni::{Category, ToolTip, Tray};

/// Команды, которые tray отправляет основному потоку.
#[derive(Clone, Copy, Debug)]
pub enum TrayCmd {
    /// Пользователь нажал «Выключить» в меню трея.
    Quit,
    /// Пользователь кликнул по иконке — переключить выделение.
    Activate,
    /// Показать информацию «работает / горячая клавиша».
    About,
}

/// Состояние tray-сервиса. Команды уходят в mpsc-канал,
/// который читает главный цикл.
pub struct TrayService {
    pub tx: Sender<TrayCmd>,
    /// Имя иконки для трея: «punto-lincher», если иконка, установленная
    /// install.sh, найдена в $HOME/.local/share/icons/, иначе None
    /// (ksni тогда покажет стандартную «input-keyboard»).
    pub icon_name: Option<String>,
}

impl Tray for TrayService {
    fn id(&self) -> String {
        "punto-lincher".into()
    }

    fn title(&self) -> String {
        "Раскладка: переключение выделенного текста".into()
    }

    fn category(&self) -> Category {
        Category::Hardware
    }

    fn icon_name(&self) -> String {
        match &self.icon_name {
            Some(name) => name.clone(),
            // стандартная системная иконка клавиатуры, есть в большинстве тем
            None => "input-keyboard".into(),
        }
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Punto Lincher (Win+Z)".into(),
            description: "Выделите текст и нажмите Win+Z,\nчтобы сменить его раскладку".into(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        // Клик левой кнопкой — переключить выделение
        let _ = self.tx.send(TrayCmd::Activate);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCmd::Activate);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            MenuItem::Standard(StandardItem {
                label: "Переключить выделение сейчас (Win+Z)".into(),
                icon_name: "document-edit-symbolic".into(),
                activate: Box::new(|tray| {
                    let _ = tray.tx.send(TrayCmd::Activate);
                }),
                ..StandardItem::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "О программе…".into(),
                icon_name: "help-about".into(),
                activate: Box::new(|tray| {
                    let _ = tray.tx.send(TrayCmd::About);
                }),
                ..StandardItem::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "Выключить".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|tray| {
                    let _ = tray.tx.send(TrayCmd::Quit);
                }),
                ..StandardItem::default()
            }),
        ]
    }
}
