//! All-or-nothing semantic patches over an immutable schematic value.
//!
//! Operations apply in order to a clone of the input. A failing operation
//! discards the whole result, so the caller's value is never partially
//! modified. Applying a patch does not advance the revision; committing the
//! result through the store does.

use std::collections::BTreeMap;

use crate::PinDirection;
use crate::SchematicError;
use crate::ir::{
    Instance, Master, NetLabel, Orientation, ParameterDef, PinRef, Schematic, Wire,
    validate_instance_position, validate_label, validate_name, validate_net_ref, validate_value,
    validate_via_list, validate_wire,
};

/// One semantic schematic edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    AddInstance(Instance),
    RemoveInstance(String),
    AddPort(String),
    RemovePort(String),
    SetPortDirection {
        port: String,
        direction: PinDirection,
    },
    SetParameter {
        name: String,
        value: String,
    },
    RemoveParameter(String),
    /// Inserts or replaces the typed definition of a declared
    /// parameter (set semantics, unlike the add-only
    /// [`Schematic::with_parameter_def`] builder).
    SetParameterDef(ParameterDef),
    /// Removes a parameter definition; the declared parameter
    /// itself stays (remove it with
    /// [`RemoveParameter`](PatchOp::RemoveParameter)).
    RemoveParameterDef(String),
    SetInstanceParameter {
        instance: String,
        name: String,
        value: String,
    },
    SetPosition {
        instance: String,
        position: (i64, i64),
    },
    SetOrientation {
        instance: String,
        orientation: Orientation,
    },
    AddWire(Wire),
    RemoveWire(Wire),
    /// Removes the wire at `index` in the schematic being patched
    /// (insertion order). Index-addressed counterpart of
    /// [`RemoveWire`](PatchOp::RemoveWire) for callers holding the IR
    /// index (the UI wire-selection identity, as used by
    /// [`SetWireVia`](PatchOp::SetWireVia)); the index range is
    /// checked when the patch applies.
    RemoveWireAtIndex {
        /// Index into the schematic's wire list.
        index: usize,
    },
    SetWireVia {
        index: usize,
        via: Vec<(i64, i64)>,
    },
    AddLabel(NetLabel),
    RemoveLabel(NetLabel),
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

    /// Sets a port's electrical direction (replacing any existing
    /// one; [`PinDirection::Bidirectional`] clears the record). The
    /// port net reference is checked here; existence is checked when
    /// the patch applies.
    pub fn set_port_direction(
        port: impl Into<String>,
        direction: PinDirection,
    ) -> Result<Self, SchematicError> {
        let port = port.into();
        validate_net_ref("port", &port)?;
        Ok(PatchOp::SetPortDirection { port, direction })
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

    /// Sets a parameter definition (inserting or replacing by name).
    /// The name syntax is checked here; whether the parameter is
    /// declared and the definition's semantic rules are checked when
    /// the whole patch re-validates.
    pub fn set_parameter_def(def: ParameterDef) -> Result<Self, SchematicError> {
        validate_name("parameter", &def.name)?;
        Ok(PatchOp::SetParameterDef(def))
    }

    /// Removes a parameter definition, erroring at apply time when
    /// no such definition exists.
    pub fn remove_parameter_def(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("parameter", &name)?;
        Ok(PatchOp::RemoveParameterDef(name))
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

    /// Sets an instance's graphical position (replacing any existing
    /// one). The name and the on-grid, bounded coordinate are checked
    /// here; existence is checked when the patch applies.
    pub fn set_position(
        instance: impl Into<String>,
        position: (i64, i64),
    ) -> Result<Self, SchematicError> {
        let instance = instance.into();
        validate_instance_position(&instance, position)?;
        Ok(PatchOp::SetPosition { instance, position })
    }

    /// Sets an instance's graphical orientation (replacing any
    /// existing one; [`Orientation::R0`] clears the record). The
    /// instance name is checked here; existence is checked when the
    /// patch applies.
    pub fn set_orientation(
        instance: impl Into<String>,
        orientation: Orientation,
    ) -> Result<Self, SchematicError> {
        let instance = instance.into();
        validate_name("instance", &instance)?;
        Ok(PatchOp::SetOrientation {
            instance,
            orientation,
        })
    }

    /// Adds a graphical wire joining two pins. Endpoint-name syntax is
    /// checked here; endpoint existence, pin range, and duplication
    /// are checked when the patch applies (the whole patch is
    /// re-validated, so a dangling endpoint discards the patch).
    pub fn add_wire(wire: impl Into<Wire>) -> Result<Self, SchematicError> {
        let wire = wire.into();
        validate_wire(&wire)?;
        Ok(PatchOp::AddWire(wire))
    }

    /// Adds a graphical wire joining two pins and carrying editable via
    /// points. Endpoint and via syntax are checked here; endpoint
    /// existence, pin range, and duplication are checked when the patch
    /// applies.
    pub fn add_wire_with_via(
        from: PinRef,
        to: PinRef,
        via: Vec<(i64, i64)>,
    ) -> Result<Self, SchematicError> {
        let wire = Wire::with_via_points(from, to, via)?;
        Ok(PatchOp::AddWire(wire))
    }

    /// Removes the wire joining two pins (endpoint order ignored),
    /// erroring at apply time when no such wire exists.
    pub fn remove_wire(wire: impl Into<Wire>) -> Result<Self, SchematicError> {
        let wire = wire.into();
        validate_wire(&wire)?;
        Ok(PatchOp::RemoveWire(wire))
    }

    /// Removes the wire at `index` (insertion order in the schematic
    /// being patched). The index range is checked when the patch
    /// applies, all-or-nothing like every other operation (an
    /// out-of-range index discards the whole patch).
    pub fn remove_wire_at_index(index: usize) -> Result<Self, SchematicError> {
        Ok(PatchOp::RemoveWireAtIndex { index })
    }

    /// Replaces the via list of the wire at `index` (insertion order in
    /// the schematic being patched), leaving its endpoints unchanged.
    /// The via list is checked here (count, grid, bounds); the index
    /// range is checked when the patch applies, all-or-nothing like
    /// every other operation.
    pub fn set_wire_via(index: usize, via: Vec<(i64, i64)>) -> Result<Self, SchematicError> {
        validate_via_list(&via)?;
        Ok(PatchOp::SetWireVia { index, via })
    }

    /// Adds a net label. The net reference and bounded position are
    /// checked here; whether the net is used by a terminal or port is
    /// checked when the whole patch re-validates.
    pub fn add_label(label: impl Into<NetLabel>) -> Result<Self, SchematicError> {
        let label = label.into();
        validate_label(&label)?;
        Ok(PatchOp::AddLabel(label))
    }

    /// Removes a net label. An exact `(net, position)` label is
    /// removed first; a bare net name (converted to a label at the
    /// origin) removes the first label carrying that net. Erroring at
    /// apply time when no such label exists.
    pub fn remove_label(label: impl Into<NetLabel>) -> Result<Self, SchematicError> {
        let label = label.into();
        validate_label(&label)?;
        Ok(PatchOp::RemoveLabel(label))
    }

    /// Stable operation name used by [`SchematicPatch::describe`].
    pub fn kind(&self) -> &'static str {
        match self {
            PatchOp::AddInstance(_) => "add_instance",
            PatchOp::RemoveInstance(_) => "remove_instance",
            PatchOp::AddPort(_) => "add_port",
            PatchOp::RemovePort(_) => "remove_port",
            PatchOp::SetPortDirection { .. } => "set_port_direction",
            PatchOp::SetParameter { .. } => "set_parameter",
            PatchOp::RemoveParameter(_) => "remove_parameter",
            PatchOp::SetParameterDef(_) => "set_parameter_def",
            PatchOp::RemoveParameterDef(_) => "remove_parameter_def",
            PatchOp::SetInstanceParameter { .. } => "set_instance_parameter",
            PatchOp::SetPosition { .. } => "set_position",
            PatchOp::SetOrientation { .. } => "set_orientation",
            PatchOp::AddWire(_) => "add_wire",
            PatchOp::RemoveWire(_) => "remove_wire",
            PatchOp::RemoveWireAtIndex { .. } => "remove_wire_at_index",
            PatchOp::SetWireVia { .. } => "set_wire_via",
            PatchOp::AddLabel(_) => "add_label",
            PatchOp::RemoveLabel(_) => "remove_label",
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
            PatchOp::SetPortDirection { port, direction } => {
                schematic.set_port_direction(port, *direction)?;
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
            PatchOp::SetParameterDef(def) => {
                schematic.set_parameter_def(def.clone())?;
                Ok(schematic)
            }
            PatchOp::RemoveParameterDef(name) => {
                schematic.remove_parameter_def(name)?;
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
            PatchOp::SetPosition { instance, position } => {
                schematic.set_position(instance, *position)?;
                Ok(schematic)
            }
            PatchOp::SetOrientation {
                instance,
                orientation,
            } => {
                schematic.set_orientation(instance, *orientation)?;
                Ok(schematic)
            }
            PatchOp::AddWire(wire) => {
                schematic.add_wire(wire.clone())?;
                Ok(schematic)
            }
            PatchOp::RemoveWire(wire) => {
                schematic.remove_wire(wire)?;
                Ok(schematic)
            }
            PatchOp::RemoveWireAtIndex { index } => {
                schematic.remove_wire_at_index(*index)?;
                Ok(schematic)
            }
            PatchOp::SetWireVia { index, via } => {
                schematic.set_wire_via(*index, via.clone())?;
                Ok(schematic)
            }
            PatchOp::AddLabel(label) => {
                schematic.add_label(label.clone())?;
                Ok(schematic)
            }
            PatchOp::RemoveLabel(label) => {
                schematic.remove_label(label)?;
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
