//! Objective-C runtime introspection: the `class_copy*` family
//! and `objc_msgSendSuper`.
//!
//! Milestone 43. The real runtime answers these from the class
//! metadata in the image; here they answer from the registered
//! classes, which is what `ObjCRuntime::load` and `register_class`
//! build. `class_copyMethodList` returns only the class's own
//! methods, the way the real function does; the
//! `*_including_super` variants walk the superclass chain with
//! the subclass winning on a name collision, the way method
//! lookup does. `send_super_message` dispatches on the
//! superclass of the receiver's class, the `objc_msgSendSuper`
//! path: a subclass method that calls `super` runs the
//! superclass implementation, not its own.

use super::{ClassId, ObjCError, ObjCMethod, ObjCRuntime, SelectorId};
use native_executor::{enter_guest, GuestState};

/// One instance variable: name, type encoding, byte offset in
/// the object, and size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjCIvar {
    pub name: String,
    pub type_encoding: String,
    pub offset: u64,
    pub size: u64,
}

impl ObjCIvar {
    pub fn new(name: &str, type_encoding: &str, offset: u64, size: u64) -> Self {
        Self {
            name: name.to_string(),
            type_encoding: type_encoding.to_string(),
            offset,
            size,
        }
    }
}

/// One property: name, attribute string (the `T@"NSString",&,N,V_name`
/// form from the metadata), and the backing ivar when one exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjCProperty {
    pub name: String,
    pub attributes: String,
    pub ivar_name: Option<String>,
}

impl ObjCProperty {
    pub fn new(name: &str, attributes: &str, ivar_name: Option<&str>) -> Self {
        Self {
            name: name.to_string(),
            attributes: attributes.to_string(),
            ivar_name: ivar_name.map(|s| s.to_string()),
        }
    }
}

impl ObjCRuntime {
    /// Register an ivar on a class. An ivar with the same name
    /// replaces the existing one.
    pub fn add_ivar(&mut self, class_name: &str, ivar: ObjCIvar) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let target = self
            .classes
            .iter_mut()
            .find(|c| c.id == class)
            .expect("class id just resolved");
        if let Some(pos) = target.ivars.iter().position(|i| i.name == ivar.name) {
            target.ivars[pos] = ivar;
        } else {
            target.ivars.push(ivar);
        }
        Ok(())
    }

    /// Register a property on a class. A property with the same
    /// name replaces the existing one.
    pub fn add_property(
        &mut self,
        class_name: &str,
        property: ObjCProperty,
    ) -> Result<(), ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let target = self
            .classes
            .iter_mut()
            .find(|c| c.id == class)
            .expect("class id just resolved");
        if let Some(pos) = target
            .properties
            .iter()
            .position(|p| p.name == property.name)
        {
            target.properties[pos] = property;
        } else {
            target.properties.push(property);
        }
        Ok(())
    }

    /// `class_copyMethodList`: the class's own methods, in
    /// registration order. Unknown class is an error.
    pub fn class_copy_method_list(
        &self,
        class_name: &str,
    ) -> Result<Vec<ObjCMethod>, ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        Ok(self.class(class).unwrap().methods.clone())
    }

    /// The class's methods plus every superclass method, walking
    /// up the chain. A subclass method with the same name as a
    /// superclass method wins; the superclass copy is dropped.
    pub fn class_copy_method_list_including_super(
        &self,
        class_name: &str,
    ) -> Result<Vec<ObjCMethod>, ObjCError> {
        let mut methods = Vec::new();
        let mut current = self.class_id(class_name);
        while let Some(id) = current {
            let class = self.class(id).expect("class id came from the chain");
            for method in &class.methods {
                if !methods.iter().any(|m: &ObjCMethod| m.name == method.name) {
                    methods.push(method.clone());
                }
            }
            current = class
                .superclass
                .as_deref()
                .and_then(|name| self.class_id(name));
        }
        if methods.is_empty() && self.class_id(class_name).is_none() {
            return Err(ObjCError::UnknownClass(class_name.to_string()));
        }
        Ok(methods)
    }

    /// `class_copyIvarList`: the class's own ivars.
    pub fn class_copy_ivar_list(&self, class_name: &str) -> Result<Vec<ObjCIvar>, ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        Ok(self.class(class).unwrap().ivars.clone())
    }

    /// `class_copyPropertyList`: the class's own properties.
    pub fn class_copy_property_list(
        &self,
        class_name: &str,
    ) -> Result<Vec<ObjCProperty>, ObjCError> {
        let class = self
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        Ok(self.class(class).unwrap().properties.clone())
    }

    /// `class_getInstanceMethod`: look a method up on the class
    /// or any superclass, the way dispatch does.
    pub fn class_get_instance_method(
        &self,
        class_name: &str,
        selector: &str,
    ) -> Result<ObjCMethod, ObjCError> {
        let sel = self
            .selector_id(selector)
            .ok_or_else(|| ObjCError::UnknownSelector(selector.to_string()))?;
        let mut current = self.class_id(class_name);
        while let Some(id) = current {
            if let Some(method) = self.lookup_method(id, sel) {
                return Ok(method.clone());
            }
            current = self
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| self.class_id(name));
        }
        if self.class_id(class_name).is_none() {
            return Err(ObjCError::UnknownClass(class_name.to_string()));
        }
        Err(ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector.to_string(),
        })
    }

    /// Resolve the method `objc_msgSendSuper` would run for a
    /// message to `class`: the first implementation found
    /// starting at the superclass, not the class itself. Returns
    /// the method and the class that owns it.
    pub fn super_method(
        &self,
        class: ClassId,
        selector: SelectorId,
    ) -> Result<(String, ObjCMethod), ObjCError> {
        let class_name = self
            .class(class)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let selector_name = self
            .selectors
            .iter()
            .find(|(_, id)| **id == selector)
            .map(|(n, _)| n.clone())
            .unwrap_or_default();
        let mut current = self
            .class(class)
            .and_then(|c| c.superclass.as_deref())
            .and_then(|name| self.class_id(name));
        while let Some(id) = current {
            if let Some(method) = self.lookup_method(id, selector) {
                let owner = self.class(id).unwrap().name.clone();
                return Ok((owner, method.clone()));
            }
            current = self
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| self.class_id(name));
        }
        Err(ObjCError::NoMethod {
            class: class_name,
            selector: selector_name,
        })
    }

    /// `objc_msgSendSuper`: dispatch a message on the superclass
    /// of `class`. The receiver and selector are passed exactly
    /// as in `send_message`; only the lookup starts one class
    /// higher. AArch64 only; other hosts return
    /// `UnsupportedHost`.
    pub fn send_super_message(
        &self,
        class: ClassId,
        selector: SelectorId,
        receiver_host: u64,
        stack_top: u64,
        resolve: &dyn Fn(u64) -> Option<u64>,
    ) -> Result<u64, ObjCError> {
        let (_, method) = self.super_method(class, selector)?;
        let host_imp = resolve(method.imp).ok_or(ObjCError::UnresolvedImp(method.imp))?;
        let sel_host = resolve(method.sel_ptr).unwrap_or(0);
        let mut state = GuestState {
            regs: [0; 31],
            sp: stack_top,
            pc: host_imp,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, receiver_host);
        state.set_x(1, sel_host);
        state.validate_entry()?;
        let ret = enter_guest(&mut state)?;
        Ok(ret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClassId, ObjCMethod, ObjCRuntime};

    fn runtime_with_hierarchy() -> ObjCRuntime {
        let mut rt = ObjCRuntime::new();
        rt.register_class("Base", None);
        rt.register_class("Child", Some("Base"));
        let mut n = 0;
        for name in ["baseA", "baseB"] {
            n += 1;
            rt.add_method(
                "Base",
                ObjCMethod {
                    name: name.to_string(),
                    types: "v@:".to_string(),
                    imp: 0x1000 + n,
                    sel_ptr: 0,
                },
            )
            .unwrap();
        }
        // Child overrides baseA and adds its own method.
        rt.add_method(
            "Child",
            ObjCMethod {
                name: "baseA".to_string(),
                types: "v@:".to_string(),
                imp: 0x2000,
                sel_ptr: 0,
            },
        )
        .unwrap();
        rt.add_method(
            "Child",
            ObjCMethod {
                name: "childOnly".to_string(),
                types: "v@:".to_string(),
                imp: 0x2001,
                sel_ptr: 0,
            },
        )
        .unwrap();
        rt.add_ivar(
            "Base",
            ObjCIvar::new("_count", "q", 8, 8),
        )
        .unwrap();
        rt.add_ivar("Base", ObjCIvar::new("_name", "@", 16, 8))
            .unwrap();
        rt.add_property(
            "Base",
            ObjCProperty::new("count", "Tq,N,V_count", Some("_count")),
        )
        .unwrap();
        rt
    }

    #[test]
    fn method_list_is_own_methods_only() {
        let rt = runtime_with_hierarchy();
        let own = rt.class_copy_method_list("Child").unwrap();
        assert_eq!(own.len(), 2);
        assert!(own.iter().any(|m| m.name == "baseA"));
        assert!(own.iter().any(|m| m.name == "childOnly"));
        let base = rt.class_copy_method_list("Base").unwrap();
        assert_eq!(base.len(), 2);
        assert!(rt.class_copy_method_list("Missing").is_err());
    }

    #[test]
    fn method_list_including_super_dedupes_with_subclass_winning() {
        let rt = runtime_with_hierarchy();
        let all = rt.class_copy_method_list_including_super("Child").unwrap();
        assert_eq!(all.len(), 3);
        let base_a = all.iter().find(|m| m.name == "baseA").unwrap();
        assert_eq!(base_a.imp, 0x2000);
        assert!(all.iter().any(|m| m.name == "baseB"));
        assert!(all.iter().any(|m| m.name == "childOnly"));
        assert!(rt.class_copy_method_list_including_super("Missing").is_err());
    }

    #[test]
    fn ivar_and_property_lists_round_trip() {
        let mut rt = runtime_with_hierarchy();
        let ivars = rt.class_copy_ivar_list("Base").unwrap();
        assert_eq!(ivars.len(), 2);
        assert_eq!(ivars[0].name, "_count");
        assert_eq!(ivars[0].offset, 8);
        assert_eq!(ivars[1].type_encoding, "@");
        // Re-adding an ivar with the same name replaces it.
        rt.add_ivar("Base", ObjCIvar::new("_count", "q", 24, 8))
            .unwrap();
        let ivars = rt.class_copy_ivar_list("Base").unwrap();
        assert_eq!(ivars.len(), 2);
        assert_eq!(ivars[0].offset, 24);
        let props = rt.class_copy_property_list("Base").unwrap();
        assert_eq!(props.len(), 1);
        assert_eq!(props[0].name, "count");
        assert_eq!(props[0].attributes, "Tq,N,V_count");
        assert_eq!(props[0].ivar_name.as_deref(), Some("_count"));
        assert!(rt.class_copy_ivar_list("Child").unwrap().is_empty());
        assert!(rt.class_copy_property_list("Missing").is_err());
        assert!(rt.add_ivar("Missing", ObjCIvar::new("x", "i", 0, 4)).is_err());
    }

    #[test]
    fn instance_method_lookup_walks_superclasses() {
        let rt = runtime_with_hierarchy();
        let method = rt.class_get_instance_method("Child", "baseB").unwrap();
        assert_eq!(method.imp, 0x1002);
        let method = rt.class_get_instance_method("Child", "baseA").unwrap();
        assert_eq!(method.imp, 0x2000);
        assert!(rt.class_get_instance_method("Child", "missing").is_err());
        assert!(rt.class_get_instance_method("Missing", "baseA").is_err());
    }

    #[test]
    fn super_method_resolves_to_the_superclass_implementation() {
        let rt = runtime_with_hierarchy();
        let child = rt.class_id("Child").unwrap();
        let sel = rt.selector_id("baseA").unwrap();
        let (owner, method) = rt.super_method(child, sel).unwrap();
        assert_eq!(owner, "Base");
        assert_eq!(method.imp, 0x1001);
        // baseB lives only on Base; super still finds it.
        let sel_b = rt.selector_id("baseB").unwrap();
        let (owner, method) = rt.super_method(child, sel_b).unwrap();
        assert_eq!(owner, "Base");
        assert_eq!(method.imp, 0x1002);
        // childOnly has no superclass implementation.
        let sel_c = rt.selector_id("childOnly").unwrap();
        assert!(rt.super_method(child, sel_c).is_err());
        // Base has no superclass at all.
        let base = rt.class_id("Base").unwrap();
        assert!(rt.super_method(base, sel).is_err());
        let _ = ClassId(0);
    }

    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn super_dispatch_refuses_on_x86_64_host() {
        let rt = runtime_with_hierarchy();
        let child = rt.class_id("Child").unwrap();
        let sel = rt.selector_id("baseA").unwrap();
        assert!(matches!(
            rt.send_super_message(child, sel, 0, 0x1000, &|_| Some(0x2000)),
            Err(crate::ObjCError::UnsupportedHost)
        ));
    }
}
