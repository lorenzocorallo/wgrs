//! Which rows of the list are selected: the usual rules of click, Ctrl, Shift and the arrow keys.
//!
//! Rows are identified by name, because filtering, renaming and changes from outside move them.

use gpui_kit::SharedString;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    names: BTreeSet<SharedString>,
    /// Where the arrow keys continue.
    cursor: Option<SharedString>,
    /// The fixed end of a range made with Shift.
    anchor: Option<SharedString>,
}

impl Selection {
    pub fn only(name: SharedString) -> Self {
        Self { names: [name.clone()].into(), cursor: Some(name.clone()), anchor: Some(name) }
    }

    pub fn names(&self) -> &BTreeSet<SharedString> {
        &self.names
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    pub fn cursor(&self) -> Option<&SharedString> {
        self.cursor.as_ref()
    }

    /// Ctrl-click. The last one stays selected, so that there is something to show.
    pub fn toggle(&mut self, name: SharedString) {
        if self.names.len() == 1 || !self.names.remove(&name) {
            self.names.insert(name.clone());
        }
        self.cursor = Some(name.clone());
        self.anchor = Some(name);
    }

    /// Shift-click: everything between the anchor and `name`, in the order of `rows`.
    pub fn extend_to(&mut self, name: SharedString, rows: &[SharedString]) {
        let position = |name: &SharedString| rows.iter().position(|row| row == name);
        let Some(end) = position(&name) else { return };
        let start = self.anchor.as_ref().and_then(position).unwrap_or(end);
        self.names = rows[start.min(end)..=start.max(end)].iter().cloned().collect();
        self.anchor = Some(rows[start].clone());
        self.cursor = Some(name);
    }

    /// The arrow keys. Returns whether there is a row to go to.
    pub fn step(&mut self, by: isize, extend: bool, rows: &[SharedString]) -> bool {
        let Some(last) = rows.len().checked_sub(1) else { return false };
        let current = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        let next = match current {
            Some(current) => current.saturating_add_signed(by).min(last),
            None if by < 0 => last,
            None => 0,
        };
        let name = rows[next].clone();
        if extend {
            self.extend_to(name, rows);
        } else {
            *self = Self::only(name);
        }
        true
    }

    pub fn select_all(&mut self, rows: &[SharedString]) {
        self.names = rows.iter().cloned().collect();
        if !self.cursor.as_ref().is_some_and(|cursor| rows.contains(cursor)) {
            self.cursor = rows.first().cloned();
            self.anchor = self.cursor.clone();
        }
    }

    /// Forgets rows that are gone.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.names.retain(|name| keep(name));
        self.cursor.take_if(|name| !keep(name));
        self.anchor.take_if(|name| !keep(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<SharedString> {
        ["a", "b", "c", "d", "e"].map(SharedString::from).to_vec()
    }

    fn selected(selection: &Selection) -> String {
        selection.names().iter().map(|name| name.as_str()).collect()
    }

    #[test]
    fn ranges_keep_their_anchor() {
        let rows = rows();
        let mut selection = Selection::only("c".into());
        selection.extend_to("e".into(), &rows);
        assert_eq!(selected(&selection), "cde");
        selection.extend_to("a".into(), &rows);
        assert_eq!(selected(&selection), "abc");
        selection.step(1, true, &rows);
        assert_eq!(selected(&selection), "bc");
        selection.step(1, false, &rows);
        assert_eq!(selected(&selection), "c");
    }

    #[test]
    fn stepping_stops_at_the_ends() {
        let rows = rows();
        let mut selection = Selection::default();
        selection.step(-1, false, &rows);
        assert_eq!(selected(&selection), "e");
        selection.step(1, false, &rows);
        assert_eq!(selected(&selection), "e");
        selection.step(isize::MIN, false, &rows);
        assert_eq!(selected(&selection), "a");
        assert!(!selection.step(1, false, &[]));
    }

    #[test]
    fn survives_rows_going_away() {
        let rows = rows();
        let mut selection = Selection::only("b".into());
        selection.toggle("d".into());
        selection.retain(|name| name != "d");
        assert_eq!(selected(&selection), "b");
        // The cursor went with `d`, so a range starts where the user clicks next.
        selection.extend_to("e".into(), &rows);
        assert_eq!(selected(&selection), "e");
    }
}
