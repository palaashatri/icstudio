//! All-or-nothing semantic patches over an immutable schematic value.
//!
//! Operations apply in order to a clone of the input. A failing operation
//! discards the whole result, so the caller's value is never partially
//! modified. Applying a patch does not advance the revision; committing the
//! result through the store does.

use std::collections::BTreeMap;

use crate::SchematicError;
use crate::ir::{Instance, Master, Schematic, validate_name, validate_net_ref, validate_value};

/// One semantic schematic edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    AddInstance(Instance),
    RemoveInstance(String),
    AddPort(String),
    RemovePort(String),
    SetParameter {
        name: String,
        value: String,
    },
    RemoveParameter(String),
    SetInstanceParameter {
        instance: String,
        name: String,
        value: String,
    },
}

impl PatchOp {
    /// Adds a validated instance; the duplicate check happens at apply time.
    pub fn add_instance(
        name: impl Into<String>,
        master: Master,
        terminals: Vec<String>,
        model_or_value: Option<String>,
        parameters: BTreeMap<String, String>,
    ) -> Result<Self, SchematicError> {
        let instance = Instance::from_parts(
            name,
            master,
            terminals,
            model_or_value.unwrap_or_default(),
            parameters,
        )?;
        Ok(PatchOp::AddInstance(instance))
    }

    pub fn remove_instance(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("instance", &name)?;
        Ok(PatchOp::RemoveInstance(name))
    }

    pub fn add_port(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_net_ref("port", &name)?;
        Ok(PatchOp::AddPort(name))
    }

    pub fn remove_port(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("port", &name)?;
        Ok(PatchOp::RemovePort(name))
    }

    pub fn set_parameter(
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        let value = value.into();
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        Ok(PatchOp::SetParameter { name, value })
    }

    pub fn remove_parameter(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("parameter", &name)?;
        Ok(PatchOp::RemoveParameter(name))
    }

    pub fn set_instance_parameter(
        instance: impl Into<String>,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let instance = instance.into();
        let name = name.into();
        let value = value.into();
        validate_name("instance", &instance)?;
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        Ok(PatchOp::SetInstanceParameter {
            instance,
            name,
            value,
        })
    }

    /// Stable operation name used by [`SchematicPatch::describe`].
    pub fn kind(&self) -> &'static str {
        match self {
            PatchOp::AddInstance(_) => "add_instance",
            PatchOp::RemoveInstance(_) => "remove_instance",
            PatchOp::AddPort(_) => "add_port",
            PatchOp::RemovePort(_) => "remove_port",
            PatchOp::SetParameter { .. } => "set_parameter",
            PatchOp::RemoveParameter(_) => "remove_parameter",
            PatchOp::SetInstanceParameter { .. } => "set_instance_parameter",
        }
    }

    fn apply(&self, mut schematic: Schematic) -> Result<Schematic, SchematicError> {
        match self {
            PatchOp::AddInstance(instance) => schematic.with_instance(instance.clone()),
            PatchOp::RemoveInstance(name) => {
                schematic.remove_instance(name)?;
                Ok(schematic)
            }
            PatchOp::AddPort(name) => schematic.with_port(name.clone()),
            PatchOp::RemovePort(name) => {
                schematic.remove_port(name)?;
                Ok(schematic)
            }
            PatchOp::SetParameter { name, value } => {
                schematic.set_parameter(name, value)?;
                Ok(schematic)
            }
            PatchOp::RemoveParameter(name) => {
                schematic.remove_parameter(name)?;
                Ok(schematic)
            }
            PatchOp::SetInstanceParameter {
                instance,
                name,
                value,
            } => {
                schematic.set_instance_parameter(instance, name, value)?;
                Ok(schematic)
            }
        }
    }
}

/// An ordered, all-or-nothing list of [`PatchOp`]s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchematicPatch {
    operations: Vec<PatchOp>,
}

impl SchematicPatch {
    pub fn new(operations: Vec<PatchOp>) -> Self {
        SchematicPatch { operations }
    }

    pub fn operations(&self) -> &[PatchOp] {
        &self.operations
    }

    /// Applies every operation in order; any failure discards all of them.
    ///
    /// The returned schematic keeps the input revision.
    ///
    /// The result is re-validated as a whole, so a patch that creates a
    /// schematic-wide violation that constructors cannot see (for example a
    /// scalar net colliding with a bus of the same base name) fails and the
    /// input is left untouched.
    pub fn apply(&self, schematic: &Schematic) -> Result<Schematic, SchematicError> {
        let mut next = schematic.clone();
        for operation in &self.operations {
            next = operation.apply(next)?;
        }
        next.validate()?;
        Ok(next)
    }

    /// Compact summary such as `7 operations: add_instance x2, set_parameter x5`.
    pub fn describe(&self) -> String {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for operation in &self.operations {
            match counts
                .iter_mut()
                .find(|(kind, _)| *kind == operation.kind())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((operation.kind(), 1)),
            }
        }
        let detail = counts
            .iter()
            .map(|(kind, count)| format!("{kind} x{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        if detail.is_empty() {
            "0 operations".to_string()
        } else {
            format!("{} operations: {detail}", self.operations.len())
        }
    }
}
