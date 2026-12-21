//! `ProjectNames.component`: restricted component names.

/// Error for invalid component names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectNamesError(pub String);

impl std::fmt::Display for ProjectNamesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProjectNamesError {}

/// `ProjectNames`.
pub struct ProjectNames;

impl ProjectNames {
    /// `ProjectNames.component(kind, value)`.
    ///
    /// 1..=128 (byte) length; `[A-Za-z0-9_\-.]` only. (Java checks UTF-16 length;
    /// since only ASCII is supported, byte length is equivalent.)
    pub fn component(kind: &str, value: String) -> Result<String, ProjectNamesError> {
        if value.is_empty() || value.len() > 128 {
            return Err(ProjectNamesError::new(format!(
                "{kind} name must contain 1 to 128 bytes"
            )));
        }
        for character in value.chars() {
            let supported = character.is_ascii_alphanumeric()
                || character == '_'
                || character == '-'
                || character == '.';
            if !supported {
                return Err(ProjectNamesError::new(format!(
                    "{kind} name '{value}' contains unsupported characters"
                )));
            }
        }
        Ok(value)
    }
}

impl ProjectNamesError {
    fn new(message: String) -> Self {
        ProjectNamesError(message)
    }
}
