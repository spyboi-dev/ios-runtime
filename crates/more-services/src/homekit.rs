//! HomeKit: homes, rooms, and accessories.
//!
//! A home manager holds homes, each with rooms and accessories.
//! Accessories toggle on and off; toggling counts, and the
//! toggle returns the new state. An unreachable accessory
//! refuses to toggle. Nothing here talks to a home hub; the
//! manager is the record of what the app asked for.

use crate::ServicesError;

/// One characteristic of a service: a name and a string value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HMCharacteristic {
    pub name: String,
    pub value: String,
}

/// One service on an accessory: a name and its characteristics.
#[derive(Debug, Clone)]
pub struct HMService {
    pub name: String,
    pub characteristics: Vec<HMCharacteristic>,
}

/// One accessory: a name, a category (Lightbulb, Thermostat,
/// Lock, ...), reachability, on/off state, services, and how
/// many times it has been toggled.
#[derive(Debug, Clone)]
pub struct HMAccessory {
    pub name: String,
    pub category: String,
    pub reachable: bool,
    pub on: bool,
    pub services: Vec<HMService>,
    /// How many times the accessory has been toggled.
    pub toggle_count: u32,
}

impl HMAccessory {
    /// Read a characteristic value by name, if the accessory
    /// has a service carrying it.
    pub fn characteristic(&self, name: &str) -> Option<&str> {
        self.services
            .iter()
            .flat_map(|s| s.characteristics.iter())
            .find(|c| c.name == name)
            .map(|c| c.value.as_str())
    }
}

/// One room: a name and the accessory names in it.
#[derive(Debug, Clone)]
pub struct HMRoom {
    pub name: String,
    pub accessories: Vec<String>,
}

/// One home: a name, rooms, and the accessories that live in it.
#[derive(Debug, Clone)]
pub struct HMHome {
    pub name: String,
    pub rooms: Vec<HMRoom>,
    pub accessories: Vec<HMAccessory>,
}

/// A home manager: the homes it knows.
#[derive(Debug, Default)]
pub struct HMHomeManager {
    pub homes: Vec<HMHome>,
}

impl HMHomeManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn home_mut(&mut self, name: &str) -> Result<&mut HMHome, ServicesError> {
        self.homes
            .iter_mut()
            .find(|h| h.name == name)
            .ok_or_else(|| ServicesError::UnknownHome(name.to_string()))
    }

    fn home(&self, name: &str) -> Result<&HMHome, ServicesError> {
        self.homes
            .iter()
            .find(|h| h.name == name)
            .ok_or_else(|| ServicesError::UnknownHome(name.to_string()))
    }

    /// Add a home. A home with the same name already is an error.
    pub fn add_home(&mut self, name: &str) -> Result<(), ServicesError> {
        if self.homes.iter().any(|h| h.name == name) {
            return Err(ServicesError::InvalidState(format!(
                "home {name} already exists"
            )));
        }
        self.homes.push(HMHome {
            name: name.to_string(),
            rooms: Vec::new(),
            accessories: Vec::new(),
        });
        Ok(())
    }

    /// Add a room to a home. A room with the same name already
    /// is an error.
    pub fn add_room(&mut self, home: &str, room: &str) -> Result<(), ServicesError> {
        let home = self.home_mut(home)?;
        if home.rooms.iter().any(|r| r.name == room) {
            return Err(ServicesError::InvalidState(format!(
                "room {room} already exists in home {}",
                home.name
            )));
        }
        home.rooms.push(HMRoom {
            name: room.to_string(),
            accessories: Vec::new(),
        });
        Ok(())
    }

    /// Add an accessory to a room. The accessory must not already
    /// exist in the home.
    pub fn add_accessory(
        &mut self,
        home: &str,
        room: &str,
        accessory: HMAccessory,
    ) -> Result<(), ServicesError> {
        let home = self.home_mut(home)?;
        if !home.rooms.iter().any(|r| r.name == room) {
            return Err(ServicesError::UnknownRoom(room.to_string()));
        }
        if home.accessories.iter().any(|a| a.name == accessory.name) {
            return Err(ServicesError::InvalidState(format!(
                "accessory {} already exists in home {}",
                accessory.name, home.name
            )));
        }
        let room = home
            .rooms
            .iter_mut()
            .find(|r| r.name == room)
            .ok_or_else(|| ServicesError::UnknownRoom(room.to_string()))?;
        room.accessories.push(accessory.name.clone());
        home.accessories.push(accessory);
        Ok(())
    }

    /// Toggle an accessory: flips its on/off state, counts the
    /// toggle, and returns the new state. An unreachable
    /// accessory refuses.
    pub fn toggle_accessory(&mut self, home: &str, name: &str) -> Result<bool, ServicesError> {
        let home = self.home_mut(home)?;
        let accessory = home
            .accessories
            .iter_mut()
            .find(|a| a.name == name)
            .ok_or_else(|| ServicesError::UnknownAccessory(name.to_string()))?;
        if !accessory.reachable {
            return Err(ServicesError::InvalidState(format!(
                "accessory {name} is unreachable"
            )));
        }
        accessory.on = !accessory.on;
        accessory.toggle_count += 1;
        Ok(accessory.on)
    }

    pub fn accessory(&self, home: &str, name: &str) -> Option<&HMAccessory> {
        self.home(home).ok()?.accessories.iter().find(|a| a.name == name)
    }

    /// The accessories in one room, in the order they were added.
    pub fn accessories_in_room(
        &self,
        home: &str,
        room: &str,
    ) -> Result<Vec<&HMAccessory>, ServicesError> {
        let home = self.home(home)?;
        let room = home
            .rooms
            .iter()
            .find(|r| r.name == room)
            .ok_or_else(|| ServicesError::UnknownRoom(room.to_string()))?;
        Ok(room
            .accessories
            .iter()
            .filter_map(|name| home.accessories.iter().find(|a| &a.name == name))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lamp() -> HMAccessory {
        HMAccessory {
            name: "Lamp".to_string(),
            category: "Lightbulb".to_string(),
            reachable: true,
            on: false,
            services: vec![HMService {
                name: "Lightbulb".to_string(),
                characteristics: vec![HMCharacteristic {
                    name: "Brightness".to_string(),
                    value: "80".to_string(),
                }],
            }],
            toggle_count: 0,
        }
    }

    #[test]
    fn homes_rooms_accessories_and_toggles() {
        let mut manager = HMHomeManager::new();
        manager.add_home("Home").unwrap();
        assert!(matches!(
            manager.add_home("Home"),
            Err(ServicesError::InvalidState(_))
        ));
        manager.add_room("Home", "Living Room").unwrap();
        assert!(matches!(
            manager.add_room("Home", "Living Room"),
            Err(ServicesError::InvalidState(_))
        ));
        manager.add_accessory("Home", "Living Room", lamp()).unwrap();
        assert!(matches!(
            manager.add_accessory("Home", "Living Room", lamp()),
            Err(ServicesError::InvalidState(_))
        ));
        assert!(matches!(
            manager.add_accessory("Home", "Nope", lamp()),
            Err(ServicesError::UnknownRoom(_))
        ));
        assert_eq!(
            manager.accessory("Home", "Lamp").unwrap().characteristic("Brightness"),
            Some("80")
        );
        // Toggle flips the state and counts.
        assert!(manager.toggle_accessory("Home", "Lamp").unwrap());
        assert!(!manager.toggle_accessory("Home", "Lamp").unwrap());
        assert_eq!(manager.accessory("Home", "Lamp").unwrap().toggle_count, 2);
        assert_eq!(
            manager.accessories_in_room("Home", "Living Room").unwrap().len(),
            1
        );
        assert!(matches!(
            manager.toggle_accessory("Home", "Nope"),
            Err(ServicesError::UnknownAccessory(_))
        ));
        assert!(matches!(
            manager.toggle_accessory("Nope", "Lamp"),
            Err(ServicesError::UnknownHome(_))
        ));
    }

    #[test]
    fn unreachable_accessory_refuses_to_toggle() {
        let mut manager = HMHomeManager::new();
        manager.add_home("Home").unwrap();
        manager.add_room("Home", "Garage").unwrap();
        let mut lock = lamp();
        lock.name = "Lock".to_string();
        lock.category = "Lock".to_string();
        lock.reachable = false;
        manager.add_accessory("Home", "Garage", lock).unwrap();
        assert!(matches!(
            manager.toggle_accessory("Home", "Lock"),
            Err(ServicesError::InvalidState(_))
        ));
        assert_eq!(manager.accessory("Home", "Lock").unwrap().toggle_count, 0);
    }
}
