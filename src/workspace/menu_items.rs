//! The menu bar's view of a data window: which items can act (`menu_state`) and
//! what the items without a key do (`menu_command`).

use crate::menu::{Command, MenuState};
use crate::settings;

use super::query::QueryTab;
use super::structure::Section;
use super::table_menu::Pick;
use super::{Loadable, Tab, TabId, TableView, Workspace, next_view, table_mut};

impl Workspace {
    /// Which menu items can act just now, and the names that follow what's on screen.
    pub fn menu_state(&self, ctx: &egui::Context) -> MenuState {
        use Command::*;
        let mut s = MenuState::everywhere(ctx);
        let typing = ctx.text_edit_focused();
        // A dialog over the window answers to its own buttons.
        let free = self.confirm.is_none()
            && self.table_dialog.is_none()
            && self.export.is_none()
            && self.import.is_none()
            && self.sheet.is_none();
        if !free {
            return s;
        }
        let table = self.active_table();
        let query = self.active_query();
        let data = table.filter(|t| t.view == TableView::Data);
        let structure = table.filter(|t| t.view == TableView::Structure);
        let editing = table.is_some_and(|t| t.typing(true));
        let staged = !self.changes.is_empty();

        s.light(NewQuery, true);
        s.light(NewWindow, true);
        s.light(Import, true);
        s.light(Export, self.export_target().is_some());
        // With no tab it's grey, which leaves ⌘W to close the window, as it always has.
        s.light(CloseTab, self.active.is_some());
        s.light(CloseWindow, true);

        s.light(Undo, typing || !self.history.back.is_empty());
        s.light(Redo, typing || !self.history.forward.is_empty());
        let editing = editing || self.new_table_typing();
        let lost = matches!(self.reach, super::Reach::Lost { .. });
        s.light(Commit, staged && !editing && !self.committing && !lost);
        s.light(Preview, staged);
        s.light(Discard, staged && !editing);
        let grid = data.map(|t| &t.grid).or_else(|| query.and_then(QueryTab::shown_grid));
        s.light(Copy, typing || grid.is_some_and(|g| g.cursor().is_some()));
        s.light(SelectAll, typing || grid.is_some());

        s.light(Flip, table.is_some() && !editing);
        match table.map(|t| next_view(t.view, t.info.table.is_view)) {
            Some(TableView::Data) => s.name(Flip, "Show Data"),
            Some(TableView::Diagram) => s.name(Flip, "Show Diagram"),
            Some(TableView::Structure) | None => {}
        }
        let tabs = settings::structure_tabs(ctx);
        for (command, ticked) in [(SectionsList, !tabs), (SectionsTabs, tabs)] {
            s.light(command, structure.is_some());
            s.tick(command, ticked);
        }
        // One item and key for the panel on the right: the DDL beside Structure, the row beside Data.
        s.light(DdlPanel, structure.is_some() || data.is_some());
        if let Some(t) = structure
            && !t.structure_view.ddl_shown()
        {
            s.name(DdlPanel, "Show DDL Panel");
        }
        if let Some(t) = data {
            s.name(DdlPanel, if t.row_panel.shown { "Hide Row Panel" } else { "Show Row Panel" });
        }
        // A function's or sequence's tab: its definition, in the DDL panel's place (WS-1).
        let object = self.active_object();
        if let Some(o) = object {
            s.light(DdlPanel, true);
            let name = match (o.ddl_shown(), o.ddl_name()) {
                (true, "DDL") => "Hide DDL Panel",
                (false, "DDL") => "Show DDL Panel",
                (true, _) => "Hide Definition Panel",
                (false, _) => "Show Definition Panel",
            };
            s.name(DdlPanel, name);
        }
        s.light(AiPanel, query.is_some());
        if query.is_some_and(QueryTab::ai_open) {
            s.name(AiPanel, "Hide AI Panel");
        }
        s.light(Refresh, (table.is_some() && !editing) || object.is_some());

        let ready = data.filter(|t| matches!(t.shape, Loadable::Ready(_)) && !editing);
        s.light(Filters, ready.is_some());
        if let Some((t, shape)) = ready.and_then(|t| match &t.shape {
            Loadable::Ready(shape) => Some((t, shape)),
            _ => None,
        }) {
            let asked = t.asked();
            let paged = asked.limit.0.is_some();
            s.light(NextPage, paged && asked.page + 1 < asked.pages(shape.rows));
            s.light(PreviousPage, paged && asked.page > 0);
        }
        // What acts on rows: the keys it uses mean something else in a text box.
        let rows = ready.filter(|t| !typing && !t.info.table.is_view);
        s.light(AddRow, rows.is_some());
        let cell = rows.is_some_and(|t| t.grid.cursor().is_some());
        for command in [DuplicateRow, DeleteRows, OpenEditor, SetNull, SetEmpty] {
            s.light(command, cell);
        }
        s.light(Revert, cell && staged);
        if let Some(selected) = rows.and_then(|t| t.grid.selected_rows())
            && selected.end - selected.start > 1
        {
            s.name(
                DeleteRows,
                format!("Delete {} Rows", crate::grid::thousands(selected.end - selected.start)),
            );
        }
        let new_table = self.active_new_table_ref();
        let drafting = new_table.is_some_and(|t| t.view.is_editing());
        let can_add = structure.is_some_and(|t| !t.info.table.is_view && !editing)
            || (new_table.is_some() && !drafting && !self.committing);
        for command in [AddColumn, AddIndex, AddForeignKey, AddCheck] {
            s.light(command, can_add);
        }
        s.light(NewTable, !editing && !drafting && !self.committing);
        let can_change =
            table.is_some_and(|t| !t.info.table.is_view && self.changes.action(&t.info.table).is_none());
        for command in [RenameTable, TruncateTable, DeleteTable] {
            s.light(command, can_change && !editing);
        }

        s.light(Run, query.is_some_and(|q| !q.is_running()));
        s.light(RunAll, query.is_some_and(|q| !q.is_running()));
        if let Some(name) = query.and_then(|q| q.run_name(ctx)) {
            s.name(Run, name);
        }
        s.light(Stop, self.can_stop());
        s.light(Complete, query.is_some_and(|q| q.editor_focused(ctx)));
        s.light(History, true);

        s.light(Disconnect, true);
        s.light(EditConnection, true);

        let in_cell = table.is_some_and(|t| t.typing(false));
        let open = self.tabs.len();
        s.light(NextTab, open > 1 && !in_cell);
        s.light(PreviousTab, open > 1 && !in_cell);
        for place in 1..=9u8 {
            s.light(Tab(place), usize::from(place) <= open && !in_cell);
            // Named as the tab is; a place with no tab stays "Tab 8", grey.
            if let Some(tab) = self.tabs.get(usize::from(place) - 1) {
                s.name(Tab(place), tab.title());
            }
        }
        s
    }

    /// Readies the window for a menu item, or does what one without a key does.
    pub fn menu_command(&mut self, command: Command, ctx: &egui::Context) {
        use Command::*;
        match command {
            // Keys the grid only takes with the focus.
            AddRow | DuplicateRow | DeleteRows | OpenEditor | SetNull => self.focus_grid(),
            SelectAll | Copy if !ctx.text_edit_focused() => self.focus_grid(),
            SetEmpty => {
                let chosen = self.active_table().and_then(|t| t.grid.selected_cells());
                if let (Some(TabId::Table(generation)), Some((rows, cols))) = (self.active, chosen) {
                    self.grid_command(generation, crate::grid::Command::SetEmpty(rows, cols), ctx);
                }
            }
            Revert => {
                let cursor = self.active_table().and_then(|t| t.grid.cursor());
                if let (Some(TabId::Table(generation)), Some(cell)) = (self.active, cursor) {
                    self.grid_command(generation, crate::grid::Command::Revert(cell), ctx);
                }
            }
            SectionsList | SectionsTabs => {
                settings::set_structure_tabs(ctx, command == SectionsTabs);
                self.save_settings = true;
            }
            AddColumn => self.add_to_structure(Section::Columns),
            AddIndex => self.add_to_structure(Section::Indexes),
            AddForeignKey => self.add_to_structure(Section::ForeignKeys),
            AddCheck => self.add_to_structure(Section::Checks),
            NewTable => self.new_table(),
            RenameTable => self.table_action(Pick::Rename),
            TruncateTable => self.table_action(Pick::Truncate),
            DeleteTable => self.table_action(Pick::Delete),
            _ => {}
        }
    }

    fn focus_grid(&mut self) {
        match self.active {
            Some(TabId::Table(generation)) => {
                if let Some(open) = table_mut(&mut self.tabs, generation) {
                    open.grid.focus();
                }
            }
            Some(TabId::Query(id)) => {
                if let Some(grid) = super::query_mut(&mut self.tabs, id).and_then(QueryTab::shown_grid_mut) {
                    grid.focus();
                }
            }
            Some(TabId::Object(_) | TabId::NewTable(_) | TabId::History(_)) | None => {}
        }
    }

    fn add_to_structure(&mut self, section: Section) {
        if let Some(TabId::Table(generation)) = self.active
            && let Some(open) = table_mut(&mut self.tabs, generation)
        {
            open.structure_view.add(section);
        }
        if let Some(new) = self.active_new_table() {
            new.view.add(section);
        }
    }

    /// The Rename, Truncate or Delete dialog, for the table in front.
    fn table_action(&mut self, pick: Pick) {
        if let Some(info) = self.active_table().map(|t| t.info.clone()) {
            self.open_table_dialog(pick, info);
        }
    }

    pub(super) fn active_object(&self) -> Option<&super::objects::ObjectTab> {
        let Some(TabId::Object(generation)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Object(o) if o.generation == generation => Some(o),
            _ => None,
        })
    }

    pub(super) fn active_query(&self) -> Option<&QueryTab> {
        let Some(TabId::Query(id)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Query(query) if query.id == id => Some(query),
            _ => None,
        })
    }
}
