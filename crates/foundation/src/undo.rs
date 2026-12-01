//! NSUndoManager: undo and redo stacks with grouping.
//!
//! Milestone 32. An undo action is a pair of closures: one to
//! undo, one to redo. Grouping collapses the actions registered
//! between `begin_undo_grouping` and `end_undo_grouping` into a
//! single undoable unit. Undo runs a group's actions in reverse
//! order; redo runs them forward.

use std::fmt;

/// What can go wrong undoing or redoing.
#[derive(Debug)]
pub enum UndoError {
    NothingToUndo,
    NothingToRedo,
    NotGrouping,
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingToUndo => write!(f, "nothing to undo"),
            Self::NothingToRedo => write!(f, "nothing to redo"),
            Self::NotGrouping => write!(f, "no undo group is open"),
        }
    }
}

impl std::error::Error for UndoError {}

/// One undoable action: a name and the two closures that move
/// state back and forward.
pub struct UndoAction {
    pub name: String,
    undo: Box<dyn FnMut()>,
    redo: Box<dyn FnMut()>,
}

impl UndoAction {
    pub fn new(
        name: &str,
        undo: Box<dyn FnMut()>,
        redo: Box<dyn FnMut()>,
    ) -> Self {
        Self {
            name: name.to_string(),
            undo,
            redo,
        }
    }
}

impl fmt::Debug for UndoAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UndoAction")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

enum UndoEntry {
    Single(UndoAction),
    Group(Vec<UndoAction>),
}

impl UndoEntry {
    fn name(&self) -> &str {
        match self {
            Self::Single(action) => &action.name,
            Self::Group(actions) => actions
                .last()
                .map(|a| a.name.as_str())
                .unwrap_or(""),
        }
    }

    fn run_undo(&mut self) {
        match self {
            Self::Single(action) => (action.undo)(),
            Self::Group(actions) => {
                for action in actions.iter_mut().rev() {
                    (action.undo)();
                }
            }
        }
    }

    fn run_redo(&mut self) {
        match self {
            Self::Single(action) => (action.redo)(),
            Self::Group(actions) => {
                for action in actions.iter_mut() {
                    (action.redo)();
                }
            }
        }
    }
}

/// NSUndoManager: two stacks and a grouping level. Actions
/// registered while a group is open collect in the group and
/// land on the undo stack as one entry when the group closes.
pub struct NSUndoManager {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    grouping_level: usize,
    group_buffer: Vec<UndoAction>,
    pub groups_by_event: bool,
}

impl NSUndoManager {
    pub fn new() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            grouping_level: 0,
            group_buffer: Vec::new(),
            groups_by_event: true,
        }
    }

    pub fn grouping_level(&self) -> usize {
        self.grouping_level
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_action_name(&self) -> Option<&str> {
        self.undo_stack.last().map(|e| e.name())
    }

    pub fn redo_action_name(&self) -> Option<&str> {
        self.redo_stack.last().map(|e| e.name())
    }

    /// Register an undoable action. The caller has already
    /// performed the change; `undo` reverts it and `redo`
    /// reapplies it. Registering clears the redo stack.
    pub fn register_undo(
        &mut self,
        name: &str,
        undo: Box<dyn FnMut()>,
        redo: Box<dyn FnMut()>,
    ) {
        self.redo_stack.clear();
        let action = UndoAction::new(name, undo, redo);
        if self.grouping_level > 0 {
            self.group_buffer.push(action);
        } else {
            self.undo_stack.push(UndoEntry::Single(action));
        }
    }

    pub fn begin_undo_grouping(&mut self) {
        self.grouping_level += 1;
    }

    /// Close a group. The buffered actions become one undoable
    /// entry; an empty group adds nothing.
    pub fn end_undo_grouping(&mut self) -> Result<(), UndoError> {
        if self.grouping_level == 0 {
            return Err(UndoError::NotGrouping);
        }
        self.grouping_level -= 1;
        if self.grouping_level == 0 && !self.group_buffer.is_empty() {
            let actions = std::mem::take(&mut self.group_buffer);
            self.undo_stack.push(UndoEntry::Group(actions));
        }
        Ok(())
    }

    pub fn undo(&mut self) -> Result<(), UndoError> {
        let mut entry = self.undo_stack.pop().ok_or(UndoError::NothingToUndo)?;
        entry.run_undo();
        self.redo_stack.push(entry);
        Ok(())
    }

    pub fn redo(&mut self) -> Result<(), UndoError> {
        let mut entry = self.redo_stack.pop().ok_or(UndoError::NothingToRedo)?;
        entry.run_redo();
        self.undo_stack.push(entry);
        Ok(())
    }

    pub fn remove_all_actions(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.group_buffer.clear();
    }
}

impl Default for NSUndoManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn counter() -> Rc<RefCell<i64>> {
        Rc::new(RefCell::new(0))
    }

    fn add_action(manager: &mut NSUndoManager, value: Rc<RefCell<i64>>, by: i64) {
        let undo_value = Rc::clone(&value);
        let redo_value = Rc::clone(&value);
        manager.register_undo(
            &format!("add {by}"),
            Box::new(move || *undo_value.borrow_mut() -= by),
            Box::new(move || *redo_value.borrow_mut() += by),
        );
    }

    #[test]
    fn undo_and_redo_move_the_counter_back_and_forward() {
        let value = counter();
        let mut manager = NSUndoManager::new();
        assert!(!manager.can_undo());
        assert!(manager.undo().is_err());
        *value.borrow_mut() += 10;
        add_action(&mut manager, Rc::clone(&value), 10);
        assert!(manager.can_undo());
        assert_eq!(manager.undo_action_name(), Some("add 10"));
        manager.undo().unwrap();
        assert_eq!(*value.borrow(), 0);
        assert!(manager.can_redo());
        assert_eq!(manager.redo_action_name(), Some("add 10"));
        manager.redo().unwrap();
        assert_eq!(*value.borrow(), 10);
        manager.undo().unwrap();
        manager.undo().unwrap_err();
    }

    #[test]
    fn a_group_undoes_as_one_unit() {
        let value = counter();
        let mut manager = NSUndoManager::new();
        manager.begin_undo_grouping();
        *value.borrow_mut() += 1;
        add_action(&mut manager, Rc::clone(&value), 1);
        *value.borrow_mut() += 2;
        add_action(&mut manager, Rc::clone(&value), 2);
        assert_eq!(manager.grouping_level(), 1);
        manager.end_undo_grouping().unwrap();
        assert_eq!(*value.borrow(), 3);
        manager.undo().unwrap();
        assert_eq!(*value.borrow(), 0);
        assert!(!manager.can_undo());
        manager.redo().unwrap();
        assert_eq!(*value.borrow(), 3);
    }

    #[test]
    fn nested_groups_collapse_into_the_outer_group() {
        let value = counter();
        let mut manager = NSUndoManager::new();
        manager.begin_undo_grouping();
        manager.begin_undo_grouping();
        *value.borrow_mut() += 5;
        add_action(&mut manager, Rc::clone(&value), 5);
        manager.end_undo_grouping().unwrap();
        assert_eq!(manager.grouping_level(), 1);
        assert!(!manager.can_undo());
        manager.end_undo_grouping().unwrap();
        assert!(manager.can_undo());
        manager.undo().unwrap();
        assert_eq!(*value.borrow(), 0);
        assert!(manager.end_undo_grouping().is_err());
    }

    #[test]
    fn registering_clears_the_redo_stack() {
        let value = counter();
        let mut manager = NSUndoManager::new();
        *value.borrow_mut() += 1;
        add_action(&mut manager, Rc::clone(&value), 1);
        manager.undo().unwrap();
        assert!(manager.can_redo());
        *value.borrow_mut() += 2;
        add_action(&mut manager, Rc::clone(&value), 2);
        assert!(!manager.can_redo());
        manager.remove_all_actions();
        assert!(!manager.can_undo());
        assert!(!manager.can_redo());
    }
}
