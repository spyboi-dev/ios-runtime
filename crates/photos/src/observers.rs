//! Photo library change observers.
//!
//! `PHPhotoLibrary` change observers run synchronously when the
//! library changes: a save inserts, a delete removes, an edit
//! changes. Each observer is a closure the caller registers; it
//! receives one `PHChange` per mutation, listing the asset ids in
//! each bucket. Observers are not retained across library
//! instances, and unregistering stops delivery.

use crate::{PHPhotoLibrary, PhotoError};

/// What changed in one library mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PHChange {
    pub inserted: Vec<u64>,
    pub removed: Vec<u64>,
    pub changed: Vec<u64>,
}

impl PHChange {
    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

impl PHPhotoLibrary {
    /// Register a change observer; returns its id for
    /// `unregister_change_observer`.
    pub fn register_change_observer(
        &mut self,
        observer: Box<dyn FnMut(&PHChange)>,
    ) -> u64 {
        let id = self.next_observer;
        self.next_observer += 1;
        self.change_observers.push((id, observer));
        id
    }

    /// Stop delivering changes to an observer. Unknown ids are a
    /// typed error, not a silent no-op.
    pub fn unregister_change_observer(&mut self, id: u64) -> Result<(), PhotoError> {
        let before = self.change_observers.len();
        self.change_observers.retain(|(oid, _)| *oid != id);
        if self.change_observers.len() == before {
            return Err(PhotoError::InvalidImageData(format!(
                "unknown change observer {id}"
            )));
        }
        Ok(())
    }

    pub fn observer_count(&self) -> usize {
        self.change_observers.len()
    }

    pub(crate) fn notify_change(&mut self, change: PHChange) {
        if change.is_empty() {
            return;
        }
        for (_, observer) in self.change_observers.iter_mut() {
            observer(&change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthorizationStatus, UIImage};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn recording() -> (Rc<RefCell<Vec<PHChange>>>, Box<dyn FnMut(&PHChange)>) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let log_in = Rc::clone(&log);
        let observer = Box::new(move |change: &PHChange| {
            log_in.borrow_mut().push(change.clone());
        });
        (log, observer)
    }

    #[test]
    fn observers_see_insert_remove_and_change() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let (log, observer) = recording();
        let id = library.register_change_observer(observer);
        assert_eq!(library.observer_count(), 1);
        let asset = library
            .save_image(UIImage::solid(2, 2, [1, 2, 3, 255]))
            .unwrap();
        library.delete_asset(asset).unwrap();
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[0].inserted, vec![asset]);
        assert_eq!(log.borrow()[1].removed, vec![asset]);
        library.unregister_change_observer(id).unwrap();
        assert_eq!(library.observer_count(), 0);
        library
            .save_image(UIImage::solid(2, 2, [1, 2, 3, 255]))
            .unwrap();
        assert_eq!(log.borrow().len(), 2);
    }

    #[test]
    fn unregistering_an_unknown_observer_is_an_error() {
        let mut library = PHPhotoLibrary::new();
        assert!(library.unregister_change_observer(99).is_err());
        assert_eq!(
            library.authorization_status(),
            AuthorizationStatus::NotDetermined
        );
    }

    #[test]
    fn multiple_observers_each_get_every_change() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let (first_log, first) = recording();
        let (second_log, second) = recording();
        library.register_change_observer(first);
        library.register_change_observer(second);
        library
            .save_image(UIImage::solid(1, 1, [0, 0, 0, 255]))
            .unwrap();
        assert_eq!(first_log.borrow().len(), 1);
        assert_eq!(second_log.borrow().len(), 1);
        assert_eq!(first_log.borrow()[0], second_log.borrow()[0]);
    }
}
