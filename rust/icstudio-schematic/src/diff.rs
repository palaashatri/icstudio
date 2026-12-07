//! Semantic schematic diffs between two schematic values.
//!
//! Revisions are deliberately ignored: two schematics with equal content but
//! different revisions compare equal. All collections are ordered, so the
//! canonical JSON and text are byte-identical across runs.

use std::collections::BTreeSet;

use crate::ir::{Instance, Schematic};

/// One parameter whose value differs between two schematics.
///
/// `instance` is the owning instance name; an empty `instance` means the
/// parameter belongs to the schematic itself. `old`/`new` are `None` when the
/// parameter exists only on one side.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParameterChange {
    pub instance: String,
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

impl ParameterChange {
    /// Renders the old value, using `<absent>` when the parameter is new.
    pub fn old_text(&self) -> &str {
        self.old.as_deref().unwrap_or("<absent>")
    }

    /// Renders the new value, using `<absent>` when the parameter was removed.
    pub fn new_text(&self) -> &str {
        self.new.as_deref().unwrap_or("<absent>")
    }
}

/// Semantic difference between two schematics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchematicDiff {
    /// Instance names present only in the later schematic.
    pub instances_added: Vec<String>,
    /// Instance names present only in the earlier schematic.
    pub instances_removed: Vec<String>,
    /// Instances present on both sides whose master, terminals, or model/value changed.
    pub instances_changed: Vec<String>,
    /// Parameter changes on the schematic itself (`instance` empty) or its instances.
    pub parameters_changed: Vec<ParameterChange>,
    /// Ports present only in the later schematic, in the later order.
    pub ports_added: Vec<String>,
    /// Ports present only in the earlier schematic, in the earlier order.
    pub ports_removed: Vec<String>,
}

impl SchematicDiff {
    /// Computes the semantic difference `before -> after`.
    pub fn between(before: &Schematic, after: &Schematic) -> Self {
        let mut diff = SchematicDiff::default();

        for (name, instance) in after.instances() {
            match before.instances().get(name) {
                None => diff.instances_added.push(name.clone()),
                Some(previous) if instance_changed(previous, instance) => {
                    diff.instances_changed.push(name.clone())
                }
                Some(_) => {}
            }
        }
        for name in before.instances().keys() {
            if !after.instances().contains_key(name) {
                diff.instances_removed.push(name.clone());
            }
        }

        // Schematic-level parameters (instance field left empty).
        collect_parameters(
            "",
            before.parameters(),
            after.parameters(),
            &mut diff.parameters_changed,
        );
        for (name, instance) in after.instances() {
            if let Some(previous) = before.instances().get(name) {
                collect_parameters(
                    name,
                    previous.parameters(),
                    instance.parameters(),
                    &mut diff.parameters_changed,
                );
            }
        }
        diff.parameters_changed.sort();

        let before_ports: BTreeSet<&String> = before.ports().iter().collect();
        let after_ports: BTreeSet<&String> = after.ports().iter().collect();
        diff.ports_added = after
            .ports()
            .iter()
            .filter(|port| !before_ports.contains(port))
            .cloned()
            .collect();
        diff.ports_removed = before
            .ports()
            .iter()
            .filter(|port| !after_ports.contains(port))
            .cloned()
            .collect();

        diff
    }

    /// True when the schematics have the same content.
    pub fn is_empty(&self) -> bool {
        self.instances_added.is_empty()
            && self.instances_removed.is_empty()
            && self.instances_changed.is_empty()
            && self.parameters_changed.is_empty()
            && self.ports_added.is_empty()
            && self.ports_removed.is_empty()
    }

    /// Total number of reported entries.
    pub fn len(&self) -> usize {
        self.instances_added.len()
            + self.instances_removed.len()
            + self.instances_changed.len()
            + self.parameters_changed.len()
            + self.ports_added.len()
            + self.ports_removed.len()
    }

    /// Canonical one-line JSON with a fixed key order.
    pub fn to_json(&self) -> String {
        let parameters = self
            .parameters_changed
            .iter()
            .map(|change| {
                format!(
                    "{{\"instance\":\"{}\",\"name\":\"{}\",\"old\":{},\"new\":{}}}",
                    escape(&change.instance),
                    escape(&change.name),
                    optional_string(change.old.as_deref()),
                    optional_string(change.new.as_deref())
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"instancesAdded\":{},\"instancesRemoved\":{},\"instancesChanged\":{},\
\"parametersChanged\":[{}],\"portsAdded\":{},\"portsRemoved\":{}}}",
            string_array(&self.instances_added),
            string_array(&self.instances_removed),
            string_array(&self.instances_changed),
            parameters,
            string_array(&self.ports_added),
            string_array(&self.ports_removed)
        )
    }

    /// Canonical line-oriented text; empty for an empty diff.
    pub fn to_text(&self) -> String {
        let mut lines = Vec::with_capacity(self.len());
        for name in &self.instances_added {
            lines.push(format!("instance + {name}"));
        }
        for name in &self.instances_removed {
            lines.push(format!("instance - {name}"));
        }
        for name in &self.instances_changed {
            lines.push(format!("instance ~ {name}"));
        }
        for change in &self.parameters_changed {
            let owner = if change.instance.is_empty() {
                String::new()
            } else {
                format!("{}.", change.instance)
            };
            lines.push(format!(
                "parameter {owner}{}: {} -> {}",
                change.name,
                change.old_text(),
                change.new_text()
            ));
        }
        for name in &self.ports_added {
            lines.push(format!("port + {name}"));
        }
        for name in &self.ports_removed {
            lines.push(format!("port - {name}"));
        }
        lines.join("\n")
    }
}

impl Schematic {
    /// Semantic diff from this schematic to `after`; revisions are ignored.
    pub fn diff(&self, after: &Schematic) -> SchematicDiff {
        SchematicDiff::between(self, after)
    }
}

fn instance_changed(before: &Instance, after: &Instance) -> bool {
    before.master() != after.master()
        || before.terminals() != after.terminals()
        || before.model_or_value() != after.model_or_value()
}

fn collect_parameters(
    instance: &str,
    before: &std::collections::BTreeMap<String, String>,
    after: &std::collections::BTreeMap<String, String>,
    changes: &mut Vec<ParameterChange>,
) {
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for name in names {
        let old = before.get(name).cloned();
        let new = after.get(name).cloned();
        if old != new {
            changes.push(ParameterChange {
                instance: instance.to_string(),
                name: name.clone(),
                old,
                new,
            });
        }
    }
}

fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other => output.push(other),
        }
    }
    output
}

fn optional_string(value: Option<&str>) -> String {
    value
        .map(|text| format!("\"{}\"", escape(text)))
        .unwrap_or_else(|| "null".to_string())
}

fn string_array(values: &[String]) -> String {
    let items = values
        .iter()
        .map(|value| format!("\"{}\"", escape(value)))
        .collect::<Vec<_>>();
    format!("[{}]", items.join(","))
}
