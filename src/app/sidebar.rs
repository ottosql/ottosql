//! The connection library: search, rows grouped by environment, new button.

use egui::{
    Frame, Key, Margin, Panel, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2,
    vec2,
};
use uuid::Uuid;

use super::{ConnectApp, Dialog, Link, Target};
use crate::model::{ConnectionConfig, Driver, Environment};
use crate::theme::{Palette, sans, semibold};
use crate::widgets::{self, Dot, InputOpts};

const GROUPS: [(&str, [Environment; 2]); 2] = [
    ("local & dev", [Environment::Local, Environment::Dev]),
    ("staging & prod", [Environment::Staging, Environment::Prod]),
];
const ROW_HEIGHT: f32 = 46.0;

enum Action {
    Select(Uuid),
    Connect(Uuid),
    /// Connect with what's in the form: the new, unsaved connection.
    ConnectDraft,
    NewWindow(Uuid),
    Disconnect(Uuid),
    Duplicate(Uuid),
    Delete(Uuid),
}

struct Row<'a> {
    name: &'a str,
    target: &'a str,
    driver: Driver,
    dot: Dot,
    selected: bool,
}

impl ConnectApp {
    /// Library rows that match the search, in display order, by group.
    fn visible_groups(&self) -> Vec<(&'static str, Vec<&ConnectionConfig>)> {
        let query = self.view.search.trim().to_lowercase();
        let matches = |c: &ConnectionConfig| {
            query.is_empty()
                || c.name.to_lowercase().contains(&query)
                || c.target_label().to_lowercase().contains(&query)
        };
        GROUPS
            .iter()
            .map(|(label, envs)| {
                let rows = self
                    .library
                    .connections()
                    .iter()
                    .filter(|c| envs.contains(&c.environment) && matches(c))
                    .collect();
                (*label, rows)
            })
            .filter(|(_, rows): &(_, Vec<_>)| !rows.is_empty())
            .collect()
    }

    pub(super) fn visible_ids(&self) -> Vec<Uuid> {
        self.visible_groups().into_iter().flat_map(|(_, rows)| rows.into_iter().map(|c| c.id)).collect()
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        Panel::top("library-search")
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 10)))
            .show(ui, |ui| self.search_box(ui, p));

        Panel::bottom("library-foot")
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin {
                left: 12,
                right: 12,
                top: 8,
                bottom: 12,
            }))
            .show(ui, |ui| {
                if new_button(ui, p).clicked() {
                    self.request(Target::New);
                }
            });

        let mut actions = Vec::new();
        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.view.selected.is_none() {
                group_label(ui, p, "new");
                let name = self.view.draft.effective_name();
                let target =
                    if self.view.draft.driver == Driver::Sqlite { "unsaved file" } else { "unsaved" };
                let response = row(
                    ui,
                    p,
                    Row {
                        name: &name,
                        target,
                        driver: self.view.draft.driver,
                        dot: Dot::Idle,
                        selected: true,
                    },
                );
                if response.double_clicked() {
                    actions.push(Action::ConnectDraft);
                }
            }
            let groups = self.visible_groups();
            if groups.is_empty() {
                empty_state(ui, p, &self.view.search, self.library.connections().is_empty());
            }
            for (label, rows) in groups {
                group_label(ui, p, label);
                for config in rows {
                    let link = self.links.get(&config.id);
                    let dot = match link {
                        None => Dot::Idle,
                        Some(Link::Connecting) => Dot::Busy,
                        Some(Link::Connected(_)) => Dot::Ok,
                        Some(Link::Failed(_)) => Dot::Err,
                    };
                    let target = config.target_label();
                    let response = row(
                        ui,
                        p,
                        Row {
                            name: &config.name,
                            target: &target,
                            driver: config.driver,
                            dot,
                            selected: self.view.selected == Some(config.id),
                        },
                    );
                    let response = match link {
                        Some(Link::Connected(probe)) => {
                            let windows = match self.windows_on(config.id) {
                                1 => "1 window".to_owned(),
                                n => format!("{n} windows"),
                            };
                            response.on_hover_text(format!("Connected · {} · {windows}", probe.server))
                        }
                        Some(Link::Failed(f)) => {
                            response.on_hover_text(format!("Last connect failed: {}", f.message))
                        }
                        Some(Link::Connecting) => response.on_hover_text("Connecting…"),
                        None => response,
                    };
                    // A double-click connects, as Connect and ↩ do; its first click selects.
                    if response.double_clicked() {
                        actions.push(Action::Connect(config.id));
                    } else if response.clicked() {
                        actions.push(Action::Select(config.id));
                    }
                    response.context_menu(|ui| {
                        let live = matches!(link, Some(Link::Connected(_)));
                        let connecting = matches!(link, Some(Link::Connecting));
                        if !connecting {
                            let label = if live { "Open" } else { "Connect" };
                            if ui.button(label).clicked() {
                                actions.push(Action::Connect(config.id));
                            }
                            if ui.button("Open in new window").clicked() {
                                actions.push(Action::NewWindow(config.id));
                            }
                        }
                        if live && ui.button("Disconnect").clicked() {
                            actions.push(Action::Disconnect(config.id));
                        }
                        ui.separator();
                        if ui.button("Duplicate").clicked() {
                            actions.push(Action::Duplicate(config.id));
                        }
                        ui.separator();
                        if ui.button(RichText::new("Delete…").color(p.err)).clicked() {
                            actions.push(Action::Delete(config.id));
                        }
                        widgets::menu_width(ui);
                    });
                }
            }
            ui.add_space(4.0);
        });

        for action in actions {
            match action {
                Action::Select(id) => self.request(Target::Saved(id)),
                Action::Connect(id) => {
                    self.request(Target::Saved(id));
                    if self.view.selected == Some(id) && self.view.dialog.is_none() {
                        self.primary_action(ui.ctx());
                    }
                }
                Action::ConnectDraft => self.primary_action(ui.ctx()),
                Action::NewWindow(id) => self.open_new_window(id, None, None, false, ui.ctx()),
                Action::Disconnect(id) => self.request_disconnect(id, ui.ctx()),
                Action::Duplicate(id) => self.duplicate(id),
                Action::Delete(id) => self.view.dialog = Some(Dialog::Delete(id)),
            }
        }
    }

    fn search_box(&mut self, ui: &mut Ui, p: &Palette) {
        let id = self.search_id();
        let response = widgets::input(
            ui,
            p,
            &mut self.view.search,
            InputOpts { hint: "Search connections", mono: false, id: Some(id), ..Default::default() },
        );
        if std::mem::take(&mut self.view.focus_search) {
            response.request_focus();
        }
        if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.view.search.clear();
        }
        // ↩ in the search box opens the first match.
        if response.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter))
            && let Some(first) = self.visible_ids().first().copied()
        {
            self.request(Target::Saved(first));
        }
    }
}

fn group_label(ui: &mut Ui, p: &Palette, text: &str) {
    Frame::new().inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 5 }).show(ui, |ui| {
        widgets::caps_sans(ui, p, text);
    });
}

fn row(ui: &mut Ui, p: &Palette, row: Row<'_>) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, row.selected, row.name));

    let painter = ui.painter();
    if row.selected || response.hovered() {
        painter.rect_filled(rect, 0, p.hov);
    }
    if row.selected {
        painter.rect_filled(egui::Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0, p.accent);
    }
    // The database's mark, in its colour (proposal 14).
    let mark = pos2(rect.left() + 16.0, rect.top() + 16.0);
    widgets::driver_icon(row.driver).paint(painter, mark, p.muted);

    let text_left = rect.left() + 31.0;
    let text_width = rect.right() - 28.0 - text_left;
    let name = widgets::one_line(ui, row.name, semibold(13.0), p.fg, text_width);
    let target = widgets::one_line(ui, row.target, sans(11.5), p.muted, text_width);
    painter.galley(pos2(text_left, rect.top() + 7.0), name, p.fg);
    painter.galley(pos2(text_left, rect.top() + 25.0), target, p.muted);
    widgets::status_dot(ui, p, pos2(rect.right() - 16.0, rect.top() + 16.0), row.dot);
    response
}

fn new_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "New connection"));
    let hovered = response.hovered();
    ui.painter().rect(
        rect,
        8,
        if hovered { p.hov } else { p.panel },
        Stroke::new(1.0, p.border_strong),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "+ New connection",
        sans(12.5),
        if hovered { p.fg } else { p.muted },
    );
    response
}

fn empty_state(ui: &mut Ui, p: &Palette, search: &str, library_empty: bool) {
    Frame::new().inner_margin(Margin::symmetric(14, 14)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if library_empty {
            ui.label(RichText::new("No saved connections yet").font(sans(12.5)).color(p.muted));
            ui.label(
                RichText::new("Fill in the form, then Save or Connect.").font(sans(12.0)).color(p.faint),
            );
        } else {
            ui.label(
                RichText::new(format!("Nothing matches “{}”", search.trim())).font(sans(12.5)).color(p.muted),
            );
        }
    });
}
