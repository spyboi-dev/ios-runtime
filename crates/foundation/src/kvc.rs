//! Key-value coding and collection operators.
//!
//! Milestone 35. `valueForKey:` reads a named property: on a
//! dictionary it is the value for the key, on an array it is a
//! new array of each element's value for the key. A key path
//! walks dotted keys, and a leading collection operator
//! (`@count`, `@sum`, `@avg`, `@min`, `@max`) aggregates a
//! collection, optionally over one key of each element, as in
//! `@sum.price`. A missing key reads as nil; a non-numeric value
//! under a numeric operator is a type error.

use crate::{FoundationError, FoundationRuntime, FoundationValue, ObjectId};

/// The five collection operators KVC defines over a collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionOperator {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl CollectionOperator {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "@count" => Some(Self::Count),
            "@sum" => Some(Self::Sum),
            "@avg" => Some(Self::Avg),
            "@min" => Some(Self::Min),
            "@max" => Some(Self::Max),
            _ => None,
        }
    }
}

fn capitalize_key(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn int_or_double(v: f64) -> FoundationValue {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        FoundationValue::Int(v as i64)
    } else {
        FoundationValue::Double(v)
    }
}

impl FoundationRuntime {
    /// `valueForKey:`: the value for `key` on a dictionary, or a
    /// new array of each element's value for `key` on an array.
    /// A missing dictionary key reads as nil. On other objects
    /// the key resolves through the accessor methods KVC
    /// searches (`<key>`, `get<Key>`, `is<Key>`); a key with no
    /// accessor is an unknown-key error.
    pub fn value_for_key(
        &mut self,
        object: ObjectId,
        key: &str,
    ) -> Result<FoundationValue, FoundationError> {
        match self.object_class_name(object)?.as_str() {
            "NSDictionary" | "NSMutableDictionary" if !key.starts_with('@') => {
                let key_id = self.nsstring(key);
                match self.nsdictionary_object_for_key(object, key_id)? {
                    Some(value) => Ok(FoundationValue::Object(value)),
                    None => Ok(FoundationValue::Null),
                }
            }
            "NSArray" | "NSMutableArray" => {
                let count = self.nsarray_count(object)?;
                let mut values = Vec::with_capacity(count);
                for i in 0..count {
                    let element = self.nsarray_object_at(object, i)?;
                    let value = self.value_for_key(element, key)?;
                    match value {
                        FoundationValue::Object(id) => values.push(id),
                        FoundationValue::Null => values.push(self.nsnull()),
                        FoundationValue::Int(v) => values.push(self.nsnumber_int(v)),
                        FoundationValue::Double(v) => values.push(self.nsnumber_double(v)),
                        FoundationValue::Bool(v) => values.push(self.nsnumber_bool(v)),
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "object value",
                                value: format!("{other:?}"),
                            })
                        }
                    }
                }
                Ok(FoundationValue::Object(self.nsarray(&values)))
            }
            _ => {
                // Accessor search: <key>, get<Key>, is<Key>.
                let class = self.object_class_name(object)?;
                let capitalized = capitalize_key(key);
                for selector in [
                    key.to_string(),
                    format!("get{capitalized}"),
                    format!("is{capitalized}"),
                ] {
                    match self.send_message(&class, &selector, object, &[]) {
                        Ok(value) => return Ok(value),
                        Err(FoundationError::NoMethod { .. }) => continue,
                        Err(e) => return Err(e),
                    }
                }
                Err(FoundationError::Cocoa {
                    domain: "NSUnknownKeyException".to_string(),
                    code: 0,
                    description: format!(
                        "[{class} valueForUndefinedKey:]: this class is not key value coding-compliant for the key {key}."
                    ),
                })
            }
        }
    }

    /// `setValue:forKey:`: on a mutable dictionary sets or
    /// removes the key; on an array forwards to each element;
    /// elsewhere invokes the `set<Key>:` accessor.
    pub fn set_value_for_key(
        &mut self,
        object: ObjectId,
        value: FoundationValue,
        key: &str,
    ) -> Result<(), FoundationError> {
        match self.object_class_name(object)?.as_str() {
            "NSMutableDictionary" => {
                let key_id = self.nsstring(key);
                match value {
                    FoundationValue::Object(id) => {
                        self.nsmutabledictionary_set_object_for_key(object, id, key_id)
                    }
                    FoundationValue::Null => {
                        self.nsmutabledictionary_remove_object_for_key(object, key_id)
                    }
                    other => {
                        let boxed = self.box_scalar(other);
                        self.nsmutabledictionary_set_object_for_key(object, boxed, key_id)
                    }
                }
            }
            "NSArray" | "NSMutableArray" => {
                let count = self.nsarray_count(object)?;
                for i in 0..count {
                    let element = self.nsarray_object_at(object, i)?;
                    self.set_value_for_key(element, value.clone(), key)?;
                }
                Ok(())
            }
            _ => {
                let class = self.object_class_name(object)?;
                let selector = format!("set{}:", capitalize_key(key));
                match self.send_message(&class, &selector, object, &[value]) {
                    Ok(_) => Ok(()),
                    Err(FoundationError::NoMethod { .. }) => Err(FoundationError::Cocoa {
                        domain: "NSUnknownKeyException".to_string(),
                        code: 0,
                        description: format!(
                            "[{class} setValue:forUndefinedKey:]: this class is not key value coding-compliant for the key {key}."
                        ),
                    }),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// `setValue:forKeyPath:`: walk to the parent object and
    /// set the last component.
    pub fn set_value_for_key_path(
        &mut self,
        object: ObjectId,
        value: FoundationValue,
        path: &str,
    ) -> Result<(), FoundationError> {
        match path.rfind('.') {
            Some(at) => {
                let parent = self.value_for_key_path(object, &path[..at])?;
                match parent {
                    FoundationValue::Object(id) => {
                        self.set_value_for_key(id, value, &path[at + 1..])
                    }
                    other => Err(FoundationError::TypeMismatch {
                        expected: "object",
                        value: format!("{other:?}"),
                    }),
                }
            }
            None => self.set_value_for_key(object, value, path),
        }
    }

    fn box_scalar(&mut self, value: FoundationValue) -> ObjectId {
        match value {
            FoundationValue::Object(id) => id,
            FoundationValue::Int(v) => self.nsnumber_int(v),
            FoundationValue::Double(v) => self.nsnumber_double(v),
            FoundationValue::Bool(v) => self.nsnumber_bool(v),
            FoundationValue::String(s) => self.nsstring(&s),
            _ => self.nsnull(),
        }
    }

    /// `valueForKeyPath:`: dotted keys walked one at a time. A
    /// `@operator` component runs a collection operator on the
    /// current collection, and for `@sum`, `@avg`, `@min`, and
    /// `@max` the next component is the key to aggregate over,
    /// as in `@sum.price`. `@count` takes no key.
    pub fn value_for_key_path(
        &mut self,
        object: ObjectId,
        path: &str,
    ) -> Result<FoundationValue, FoundationError> {
        let mut current = FoundationValue::Object(object);
        let mut parts = path.split('.').peekable();
        while let Some(component) = parts.next() {
            if component.starts_with('@') {
                let op = CollectionOperator::parse(component).ok_or(
                    FoundationError::InvalidArgument {
                        call: "valueForKeyPath:",
                        value: format!("unknown collection operator {component}"),
                    },
                )?;
                // The key is the next path component, except
                // @count, which aggregates the whole collection.
                let key = if op == CollectionOperator::Count {
                    None
                } else {
                    parts.next()
                };
                let array = match current {
                    FoundationValue::Object(id) => id,
                    other => {
                        return Err(FoundationError::TypeMismatch {
                            expected: "NSArray",
                            value: format!("{other:?}"),
                        })
                    }
                };
                current = self.collection_operator(array, op, key)?;
            } else {
                let id = match current {
                    FoundationValue::Object(id) => id,
                    other => {
                        return Err(FoundationError::TypeMismatch {
                            expected: "object",
                            value: format!("{other:?}"),
                        })
                    }
                };
                current = self.value_for_key(id, component)?;
            }
        }
        Ok(current)
    }

    /// Run a collection operator over an array of NSNumbers, or
    /// over one key of each NSDictionary element when `key` is
    /// given. Missing key values are skipped, as nils are in
    /// KVC; a present non-numeric value is a type error.
    pub fn collection_operator(
        &mut self,
        array: ObjectId,
        op: CollectionOperator,
        key: Option<&str>,
    ) -> Result<FoundationValue, FoundationError> {
        let count = self.nsarray_count(array)?;
        if op == CollectionOperator::Count {
            return Ok(FoundationValue::Int(count as i64));
        }
        let mut values: Vec<f64> = Vec::with_capacity(count);
        for i in 0..count {
            let element = self.nsarray_object_at(array, i)?;
            let number = match key {
                Some(k) => match self.value_for_key(element, k)? {
                    FoundationValue::Object(id) => Some(id),
                    FoundationValue::Null => None,
                    other => {
                        return Err(FoundationError::TypeMismatch {
                            expected: "NSNumber",
                            value: format!("{other:?}"),
                        })
                    }
                },
                None => Some(element),
            };
            if let Some(id) = number {
                values.push(self.nsnumber_double_value(id)?);
            }
        }
        match op {
            CollectionOperator::Count => unreachable!(),
            CollectionOperator::Sum => Ok(int_or_double(values.iter().sum())),
            CollectionOperator::Avg => {
                if values.is_empty() {
                    return Err(FoundationError::InvalidArgument {
                        call: "@avg",
                        value: "average of an empty collection".to_string(),
                    });
                }
                Ok(FoundationValue::Double(
                    values.iter().sum::<f64>() / values.len() as f64,
                ))
            }
            CollectionOperator::Min => values
                .iter()
                .copied()
                .reduce(f64::min)
                .map(int_or_double)
                .ok_or(FoundationError::InvalidArgument {
                    call: "@min",
                    value: "minimum of an empty collection".to_string(),
                }),
            CollectionOperator::Max => values
                .iter()
                .copied()
                .reduce(f64::max)
                .map(int_or_double)
                .ok_or(FoundationError::InvalidArgument {
                    call: "@max",
                    value: "maximum of an empty collection".to_string(),
                }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(rt: &mut FoundationRuntime, values: &[i64]) -> ObjectId {
        let ids: Vec<ObjectId> = values.iter().map(|v| rt.nsnumber_int(*v)).collect();
        rt.nsarray(&ids)
    }

    fn priced(rt: &mut FoundationRuntime, prices: &[i64]) -> ObjectId {
        let mut items = Vec::new();
        for price in prices {
            let key = rt.nsstring("price");
            let value = rt.nsnumber_int(*price);
            items.push(rt.nsdictionary(&[(key, value)]).unwrap());
        }
        rt.nsarray(&items)
    }

    #[test]
    fn value_for_key_on_dictionary_and_missing_key_is_nil() {
        let mut rt = FoundationRuntime::new();
        let key = rt.nsstring("answer");
        let value = rt.nsnumber_int(42);
        let dict = rt.nsdictionary(&[(key, value)]).unwrap();
        assert_eq!(
            rt.value_for_key(dict, "answer").unwrap(),
            FoundationValue::Object(value)
        );
        assert_eq!(
            rt.value_for_key(dict, "missing").unwrap(),
            FoundationValue::Null
        );
    }

    #[test]
    fn value_for_key_on_array_collects_each_element() {
        let mut rt = FoundationRuntime::new();
        let dicts = priced(&mut rt, &[10, 20, 12]);
        let values = rt.value_for_key(dicts, "price").unwrap();
        let array = match values {
            FoundationValue::Object(id) => id,
            other => panic!("expected array, got {other:?}"),
        };
        assert_eq!(rt.nsarray_count(array).unwrap(), 3);
        assert_eq!(rt.array_sum_ints(array).unwrap(), 42);
    }

    #[test]
    fn collection_operators_over_numbers() {
        let mut rt = FoundationRuntime::new();
        let array = numbers(&mut rt, &[10, 20, 12]);
        assert_eq!(
            rt.collection_operator(array, CollectionOperator::Count, None)
                .unwrap(),
            FoundationValue::Int(3)
        );
        assert_eq!(
            rt.collection_operator(array, CollectionOperator::Sum, None)
                .unwrap(),
            FoundationValue::Int(42)
        );
        assert_eq!(
            rt.collection_operator(array, CollectionOperator::Avg, None)
                .unwrap(),
            FoundationValue::Double(14.0)
        );
        assert_eq!(
            rt.collection_operator(array, CollectionOperator::Min, None)
                .unwrap(),
            FoundationValue::Int(10)
        );
        assert_eq!(
            rt.collection_operator(array, CollectionOperator::Max, None)
                .unwrap(),
            FoundationValue::Int(20)
        );
    }

    #[test]
    fn collection_operators_over_a_key() {
        let mut rt = FoundationRuntime::new();
        let dicts = priced(&mut rt, &[10, 20, 12]);
        assert_eq!(
            rt.collection_operator(dicts, CollectionOperator::Sum, Some("price"))
                .unwrap(),
            FoundationValue::Int(42)
        );
        assert_eq!(
            rt.collection_operator(dicts, CollectionOperator::Avg, Some("price"))
                .unwrap(),
            FoundationValue::Double(14.0)
        );
        assert_eq!(
            rt.collection_operator(dicts, CollectionOperator::Max, Some("price"))
                .unwrap(),
            FoundationValue::Int(20)
        );
    }

    #[test]
    fn key_path_with_operator() {
        let mut rt = FoundationRuntime::new();
        let dicts = priced(&mut rt, &[10, 20, 12]);
        assert_eq!(
            rt.value_for_key_path(dicts, "@sum.price").unwrap(),
            FoundationValue::Int(42)
        );
        assert_eq!(
            rt.value_for_key_path(dicts, "@count").unwrap(),
            FoundationValue::Int(3)
        );
        assert_eq!(
            rt.value_for_key_path(dicts, "@avg.price").unwrap(),
            FoundationValue::Double(14.0)
        );
    }

    #[test]
    fn operator_after_a_key_in_the_path() {
        let mut rt = FoundationRuntime::new();
        let dicts = priced(&mut rt, &[10, 20, 12]);
        let key = rt.nsstring("items");
        let outer = rt.nsdictionary(&[(key, dicts)]).unwrap();
        assert_eq!(
            rt.value_for_key_path(outer, "items.@sum.price").unwrap(),
            FoundationValue::Int(42)
        );
        assert_eq!(
            rt.value_for_key_path(outer, "items.@count").unwrap(),
            FoundationValue::Int(3)
        );
    }

    #[test]
    fn key_path_walks_nested_dictionaries() {
        let mut rt = FoundationRuntime::new();
        let inner_key = rt.nsstring("answer");
        let inner_value = rt.nsnumber_int(42);
        let inner = rt.nsdictionary(&[(inner_key, inner_value)]).unwrap();
        let outer_key = rt.nsstring("inner");
        let outer = rt.nsdictionary(&[(outer_key, inner)]).unwrap();
        assert_eq!(
            rt.value_for_key_path(outer, "inner.answer").unwrap(),
            FoundationValue::Object(inner_value)
        );
    }

    #[test]
    fn avg_min_max_of_empty_collection_are_errors() {
        let mut rt = FoundationRuntime::new();
        let empty = numbers(&mut rt, &[]);
        assert_eq!(
            rt.collection_operator(empty, CollectionOperator::Sum, None)
                .unwrap(),
            FoundationValue::Int(0)
        );
        assert!(matches!(
            rt.collection_operator(empty, CollectionOperator::Avg, None),
            Err(FoundationError::InvalidArgument { .. })
        ));
        assert!(matches!(
            rt.collection_operator(empty, CollectionOperator::Min, None),
            Err(FoundationError::InvalidArgument { .. })
        ));
        assert!(matches!(
            rt.value_for_key_path(empty, "@bogus"),
            Err(FoundationError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn non_numeric_value_under_sum_is_a_type_error() {
        let mut rt = FoundationRuntime::new();
        let text = rt.nsstring("not a number");
        let array = rt.nsarray(&[text]);
        assert!(matches!(
            rt.collection_operator(array, CollectionOperator::Sum, None),
            Err(FoundationError::TypeMismatch { .. })
        ));
    }
}
