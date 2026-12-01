//! `AVRoutePickerView`: the route picker control.
//!
//! Milestone 39. The picker shows the routes the audio session
//! offers and records the selection. Routes are the same fixed
//! mock devices as `AVAudioSession::available_routes`: the
//! built-in speaker, one AirPlay TV, one Bluetooth headset.
//! Selecting one records the route; no device is reached from
//! this VM.

use crate::{AudioSessionRoute, AVAudioSession, AVError};

/// A route picker: the available routes, the selected one, and
/// whether the picker sheet is up.
#[derive(Debug, Clone)]
pub struct AVRoutePickerView {
    routes: Vec<AudioSessionRoute>,
    selected: AudioSessionRoute,
    presented: bool,
}

impl AVRoutePickerView {
    pub fn new() -> Self {
        Self {
            routes: AVAudioSession::available_routes(),
            selected: AudioSessionRoute::BuiltInSpeaker,
            presented: false,
        }
    }

    /// The routes the picker offers.
    pub fn routes(&self) -> &[AudioSessionRoute] {
        &self.routes
    }

    /// The currently selected route.
    pub fn selected_route(&self) -> &AudioSessionRoute {
        &self.selected
    }

    /// Select a route. An unknown route is a typed error and the
    /// selection does not change.
    pub fn select(&mut self, route: AudioSessionRoute) -> Result<(), AVError> {
        if !self.routes.contains(&route) {
            return Err(AVError::UnknownRoute(route.name()));
        }
        self.selected = route;
        Ok(())
    }

    /// Show the picker sheet.
    pub fn present(&mut self) {
        self.presented = true;
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }
}

impl Default for AVRoutePickerView {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_lists_routes_and_selects() {
        let mut picker = AVRoutePickerView::new();
        assert_eq!(picker.routes().len(), 3);
        assert_eq!(
            picker.selected_route(),
            &AudioSessionRoute::BuiltInSpeaker
        );
        assert!(!picker.is_presented());
        picker.present();
        assert!(picker.is_presented());
        let tv = AudioSessionRoute::AirPlay("Living Room TV".to_string());
        picker.select(tv.clone()).unwrap();
        assert_eq!(picker.selected_route(), &tv);
        picker.dismiss();
        assert!(!picker.is_presented());
    }

    #[test]
    fn unknown_route_is_a_typed_error() {
        let mut picker = AVRoutePickerView::new();
        let err = picker
            .select(AudioSessionRoute::AirPlay("Unknown TV".to_string()))
            .unwrap_err();
        assert_eq!(
            err,
            AVError::UnknownRoute("AirPlay: Unknown TV".to_string())
        );
        assert_eq!(
            picker.selected_route(),
            &AudioSessionRoute::BuiltInSpeaker
        );
    }
}
