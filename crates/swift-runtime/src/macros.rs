//! Swift macros: mock expansion of `#name(arg, ...)` call sites.
//!
//! Milestone 43. Real Swift macros run at compile time inside
//! the compiler; this is a textual stand-in for the shape of
//! one: a definition names a macro and its expansion template,
//! and `expand` rewrites each `#name(args)` call site in a
//! source string by substituting `$1`, `$2`, ... with the
//! arguments. A call to a macro that was never defined is a
//! typed error, and an expansion that still contains an
//! unfilled `$n` placeholder is one too. Nothing here compiles
//! Swift; the output is text a test can compare exactly.

use super::SwiftError;

/// One macro definition: name and expansion template. `$1`,
/// `$2`, ... in the template are replaced by the call-site
/// arguments in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroDefinition {
    pub name: String,
    pub expansion: String,
}

impl MacroDefinition {
    pub fn new(name: &str, expansion: &str) -> Self {
        Self {
            name: name.to_string(),
            expansion: expansion.to_string(),
        }
    }
}

/// The registry of defined macros, and the expander.
#[derive(Debug, Default)]
pub struct MacroExpander {
    definitions: Vec<MacroDefinition>,
}

impl MacroExpander {
    pub fn new() -> Self {
        Self::default()
    }

    /// Define a macro. Defining the same name twice replaces
    /// the first definition.
    pub fn define(&mut self, definition: MacroDefinition) {
        if let Some(pos) = self
            .definitions
            .iter()
            .position(|d| d.name == definition.name)
        {
            self.definitions[pos] = definition;
        } else {
            self.definitions.push(definition);
        }
    }

    /// True when a macro with this name is defined.
    pub fn is_defined(&self, name: &str) -> bool {
        self.definitions.iter().any(|d| d.name == name)
    }

    /// Expand every `#name(args)` and bare `#name` call site
    /// in `source`. Text outside a call site passes through
    /// unchanged. A call to an undefined macro, or an expansion
    /// that leaves a `$n` placeholder unfilled, is a typed
    /// error.
    pub fn expand(&self, source: &str) -> Result<String, SwiftError> {
        let mut out = String::with_capacity(source.len());
        let mut rest = source;
        while let Some(hash) = rest.find('#') {
            out.push_str(&rest[..hash]);
            let after = &rest[hash + 1..];
            let name_end = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            let name = &after[..name_end];
            let after_name = &after[name_end..];
            if name.is_empty() {
                // A lone `#` that is not a macro call: keep it.
                out.push('#');
                rest = after;
                continue;
            }
            if !after_name.starts_with('(') {
                // A bare `#name` is a zero-argument call.
                match self.definitions.iter().find(|d| d.name == name) {
                    Some(definition) => {
                        let expanded = substitute(&definition.expansion, &[])?;
                        out.push_str(&expanded);
                        rest = after_name;
                    }
                    None => {
                        out.push('#');
                        rest = after;
                    }
                }
                continue;
            }
            let definition = self
                .definitions
                .iter()
                .find(|d| d.name == name)
                .ok_or_else(|| SwiftError::UnknownMacro(name.to_string()))?;
            let close = after_name.find(')').ok_or_else(|| {
                SwiftError::InvalidMacro(format!("macro #{name} has no closing ')'"))
            })?;
            let args_text = &after_name[1..close];
            let args: Vec<String> = if args_text.trim().is_empty() {
                Vec::new()
            } else {
                args_text
                    .split(',')
                    .map(|a| a.trim().to_string())
                    .collect()
            };
            let expanded = substitute(&definition.expansion, &args)?;
            out.push_str(&expanded);
            rest = &after_name[close + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

/// Replace `$1`, `$2`, ... in `template` with the arguments.
/// A placeholder with no matching argument is an error.
fn substitute(template: &str, args: &[String]) -> Result<String, SwiftError> {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let mut digits = String::new();
        while let Some(&d) = chars.peek() {
            if d.is_ascii_digit() {
                digits.push(d);
                chars.next();
            } else {
                break;
            }
        }
        if digits.is_empty() {
            out.push('$');
            continue;
        }
        let index: usize = digits.parse().map_err(|_| {
            SwiftError::InvalidMacro(format!("bad placeholder ${digits}"))
        })?;
        if index == 0 || index > args.len() {
            return Err(SwiftError::InvalidMacro(format!(
                "placeholder ${index} has no argument"
            )));
        }
        out.push_str(&args[index - 1]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expander() -> MacroExpander {
        let mut e = MacroExpander::new();
        e.define(MacroDefinition::new("answer", "42"));
        e.define(MacroDefinition::new("add", "($1 + $2)"));
        e.define(MacroDefinition::new("greet", "\"Hello, $1\""));
        e
    }

    #[test]
    fn expansion_replaces_call_sites() {
        let e = expander();
        assert_eq!(e.expand("let x = #answer").unwrap(), "let x = 42");
        assert_eq!(
            e.expand("let y = #add(21, 21)").unwrap(),
            "let y = (21 + 21)"
        );
        assert_eq!(
            e.expand("#greet(World)").unwrap(),
            "\"Hello, World\""
        );
        assert_eq!(
            e.expand("a #answer and #answer again").unwrap(),
            "a 42 and 42 again"
        );
        assert_eq!(e.expand("no macros here").unwrap(), "no macros here");
    }

    #[test]
    fn unknown_macro_is_a_typed_error() {
        let e = expander();
        assert!(matches!(
            e.expand("#missing()"),
            Err(SwiftError::UnknownMacro(_))
        ));
        assert!(e.is_defined("answer"));
        assert!(!e.is_defined("missing"));
    }

    #[test]
    fn unfilled_placeholder_is_an_error() {
        let mut e = MacroExpander::new();
        e.define(MacroDefinition::new("pair", "($1, $2)"));
        assert!(matches!(
            e.expand("#pair(only)"),
            Err(SwiftError::InvalidMacro(_))
        ));
        assert_eq!(e.expand("#pair(a, b)").unwrap(), "(a, b)");
    }

    #[test]
    fn unclosed_call_and_lone_hash() {
        let e = expander();
        assert!(matches!(
            e.expand("#answer("),
            Err(SwiftError::InvalidMacro(_))
        ));
        assert_eq!(e.expand("100 # 200").unwrap(), "100 # 200");
        // Redefining a macro replaces it.
        let mut e = expander();
        e.define(MacroDefinition::new("answer", "43"));
        assert_eq!(e.expand("#answer").unwrap(), "43");
    }
}
