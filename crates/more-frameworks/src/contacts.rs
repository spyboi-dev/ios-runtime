//! Contacts: CNContactStore, fetch, save, delete.
//!
//! All state is in memory. Access starts as not granted and
//! `request_access` grants it; saving before access is a typed
//! error. Fetch filters by a case-insensitive substring of the
//! full name.

use crate::FrameworkError;

#[derive(Debug, Clone, PartialEq)]
pub struct CNContact {
    /// Empty on save: the store assigns `contact-N`.
    pub id: String,
    pub given_name: String,
    pub family_name: String,
    pub phone_numbers: Vec<String>,
    pub email_addresses: Vec<String>,
}

impl CNContact {
    pub fn new(given_name: &str, family_name: &str) -> Self {
        Self {
            id: String::new(),
            given_name: given_name.to_string(),
            family_name: family_name.to_string(),
            phone_numbers: Vec::new(),
            email_addresses: Vec::new(),
        }
    }

    pub fn full_name(&self) -> String {
        format!("{} {}", self.given_name, self.family_name)
    }
}

/// `CNContactStore`.
#[derive(Debug, Default)]
pub struct CNContactStore {
    authorized: bool,
    contacts: Vec<CNContact>,
    next_id: u64,
}

impl CNContactStore {
    pub fn new() -> Self {
        Self {
            authorized: false,
            contacts: Vec::new(),
            next_id: 1,
        }
    }

    pub fn request_access(&mut self) -> bool {
        self.authorized = true;
        true
    }

    pub fn is_authorized(&self) -> bool {
        self.authorized
    }

    fn require_access(&self) -> Result<(), FrameworkError> {
        if !self.authorized {
            return Err(FrameworkError::NotAuthorized(
                "contacts access not granted".to_string(),
            ));
        }
        Ok(())
    }

    /// Save a contact, assigning an id when it has none. Saving
    /// with an existing id replaces that contact.
    pub fn save_contact(&mut self, mut contact: CNContact) -> Result<String, FrameworkError> {
        self.require_access()?;
        if contact.id.is_empty() {
            contact.id = format!("contact-{}", self.next_id);
            self.next_id += 1;
        }
        let id = contact.id.clone();
        if let Some(existing) = self.contacts.iter_mut().find(|c| c.id == id) {
            *existing = contact;
        } else {
            self.contacts.push(contact);
        }
        Ok(id)
    }

    /// Fetch contacts whose full name contains `name_query`
    /// (case-insensitive); `None` returns all contacts.
    pub fn fetch_contacts(
        &self,
        name_query: Option<&str>,
    ) -> Result<Vec<&CNContact>, FrameworkError> {
        self.require_access()?;
        Ok(match name_query {
            Some(query) => {
                let query = query.to_lowercase();
                self.contacts
                    .iter()
                    .filter(|c| c.full_name().to_lowercase().contains(&query))
                    .collect()
            }
            None => self.contacts.iter().collect(),
        })
    }

    pub fn contact(&self, id: &str) -> Option<&CNContact> {
        self.contacts.iter().find(|c| c.id == id)
    }

    pub fn delete_contact(&mut self, id: &str) -> Result<(), FrameworkError> {
        self.require_access()?;
        let before = self.contacts.len();
        self.contacts.retain(|c| c.id != id);
        if self.contacts.len() == before {
            return Err(FrameworkError::NotFound(format!(
                "contact {id} not found"
            )));
        }
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.contacts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_before_access_is_not_authorized() {
        let mut store = CNContactStore::new();
        assert!(store
            .save_contact(CNContact::new("Ada", "Lovelace"))
            .is_err());
        assert!(store.fetch_contacts(None).is_err());
        assert!(store.request_access());
    }

    #[test]
    fn save_fetch_by_name_and_delete() {
        let mut store = CNContactStore::new();
        store.request_access();
        let mut ada = CNContact::new("Ada", "Lovelace");
        ada.phone_numbers.push("+1 555 0100".to_string());
        ada.email_addresses.push("ada@example.com".to_string());
        let id = store.save_contact(ada).unwrap();
        assert_eq!(id, "contact-1");
        store.save_contact(CNContact::new("Alan", "Turing")).unwrap();
        assert_eq!(store.count(), 2);
        let found = store.fetch_contacts(Some("lovelace")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].full_name(), "Ada Lovelace");
        assert_eq!(found[0].phone_numbers.len(), 1);
        let all = store.fetch_contacts(None).unwrap();
        assert_eq!(all.len(), 2);
        let none = store.fetch_contacts(Some("nobody")).unwrap();
        assert!(none.is_empty());
        store.delete_contact(&id).unwrap();
        assert_eq!(store.count(), 1);
        assert!(store.contact(&id).is_none());
        assert!(store.delete_contact(&id).is_err());
    }

    #[test]
    fn save_with_existing_id_replaces() {
        let mut store = CNContactStore::new();
        store.request_access();
        let id = store.save_contact(CNContact::new("Ada", "Lovelace")).unwrap();
        let mut updated = CNContact::new("Ada", "Byron");
        updated.id = id.clone();
        store.save_contact(updated).unwrap();
        assert_eq!(store.count(), 1);
        assert_eq!(store.contact(&id).unwrap().family_name, "Byron");
    }
}
