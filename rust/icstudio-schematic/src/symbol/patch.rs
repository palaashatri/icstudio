//! All-or-nothing semantic patches over an immutable symbol value.
//!
//! Operations apply in order to a clone of the input. A failing operation
//! discards the whole result, so the caller's value is never partially
//! modified. Applying a patch does not advance the revision; committing the
//! result through the store does.

use super::ir::{
    Symbol, SymbolError, SymbolPin, SymbolShape, validate_grid_position, validate_pin_name,
};
use crate::ir::validate_name;

/// One semantic symbol edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolPatchOp {
    /// Appends a pin; the duplicate check happens at apply time.
    AddPin(SymbolPin),
    /// Removes a pin by name.
    RemovePin(String),
    /// Moves a pin anchor to a grid position.
    MovePin { name: String, position: (i64, i64) },
    /// Appends a graphic shape.
    AddShape(SymbolShape),
    /// Removes the shape at a zero-based index.
    RemoveShape(usize),
    /// Renames the symbol.
    RenameSymbol(String),
}

impl SymbolPatchOp {
    /// Adds a pin (already validated by [`SymbolPin::new`]).
    pub fn add_pin(pin: SymbolPin) -> Self {
        SymbolPatchOp::AddPin(pin)
    }

    /// Removes a pin by name.
    pub fn remove_pin(name: impl Into<String>) -> Result<Self, SymbolError> {
        let name = name.into();
        validate_pin_name(&name)?;
        Ok(SymbolPatchOp::RemovePin(name))
    }

    /// Moves a pin anchor; the position must be on the symbol grid.
    pub fn move_pin(name: impl Into<String>, position: (i64, i64)) -> Result<Self, SymbolError> {
        let name = name.into();
        validate_pin_name(&name)?;
        validate_grid_position("pin", &name, position)?;
        Ok(SymbolPatchOp::MovePin { name, position })
    }

    /// Adds a graphic shape (validated at apply time).
    pub fn add_shape(shape: SymbolShape) -> Self {
        SymbolPatchOp::AddShape(shape)
    }

    /// Removes the shape at a zero-based index.
    pub fn remove_shape(index: usize) -> Self {
        SymbolPatchOp::RemoveShape(index)
    }

    /// Renames the symbol.
    pub fn rename_symbol(name: impl Into<String>) -> Result<Self, SymbolError> {
        let name = name.into();
        validate_name("symbol", &name).map_err(|error| SymbolError(error.0))?;
        Ok(SymbolPatchOp::RenameSymbol(name))
    }

    /// Stable operation name used by [`SymbolPatch::describe`].
    pub fn kind(&self) -> &'static str {
        match self {
            SymbolPatchOp::AddPin(_) => "add_pin",
            SymbolPatchOp::RemovePin(_) => "remove_pin",
            SymbolPatchOp::MovePin { .. } => "move_pin",
            SymbolPatchOp::AddShape(_) => "add_shape",
            SymbolPatchOp::RemoveShape(_) => "remove_shape",
            SymbolPatchOp::RenameSymbol(_) => "rename_symbol",
        }
    }

    fn apply(&self, mut symbol: Symbol) -> Result<Symbol, SymbolError> {
        match self {
            SymbolPatchOp::AddPin(pin) => symbol.with_pin(pin.clone()),
            SymbolPatchOp::RemovePin(name) => {
                symbol.remove_pin(name)?;
                Ok(symbol)
            }
            SymbolPatchOp::MovePin { name, position } => {
                symbol.move_pin(name, *position)?;
                Ok(symbol)
            }
            SymbolPatchOp::AddShape(shape) => symbol.with_shape(shape.clone()),
            SymbolPatchOp::RemoveShape(index) => {
                symbol.remove_shape(*index)?;
                Ok(symbol)
            }
            SymbolPatchOp::RenameSymbol(name) => {
                symbol.rename(name)?;
                Ok(symbol)
            }
        }
    }
}

/// An ordered, all-or-nothing list of [`SymbolPatchOp`]s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SymbolPatch {
    operations: Vec<SymbolPatchOp>,
}

impl SymbolPatch {
    pub fn new(operations: Vec<SymbolPatchOp>) -> Self {
        SymbolPatch { operations }
    }

    pub fn operations(&self) -> &[SymbolPatchOp] {
        &self.operations
    }

    /// Applies every operation in order; any failure discards all of them.
    ///
    /// The returned symbol keeps the input revision.
    pub fn apply(&self, symbol: &Symbol) -> Result<Symbol, SymbolError> {
        let mut next = symbol.clone();
        for operation in &self.operations {
            next = operation.apply(next)?;
        }
        Ok(next)
    }

    /// Compact summary such as `3 operations: add_pin x2, rename_symbol x1`.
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
