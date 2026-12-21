//! `ProjectCodec`: deterministic `.icst` text <-> `Project`. Pure; no I/O.

use std::collections::BTreeMap;

use crate::ids::PROJECT_FORMAT_VERSION;
use crate::names::ProjectNames;
use crate::{Cell, Library, ObjectId, Project, ProjectError, Revision, View};

/// `ProjectCodec`.
pub struct ProjectCodec;

impl ProjectCodec {
    /// `ProjectCodec.FORMAT_MAGIC`.
    pub const FORMAT_MAGIC: &'static str = crate::FORMAT_MAGIC;

    /// `ProjectCodec.encode`. Deterministic ordering; `\t \n \r \\` escaped.
    pub fn encode(project: &Project) -> String {
        let mut output = String::new();
        output.push_str(Self::FORMAT_MAGIC);
        output.push('\t');
        output.push_str(&PROJECT_FORMAT_VERSION.to_string());
        output.push('\n');
        output.push_str("project\t");
        output.push_str(&project.id.to_hex());
        output.push('\t');
        output.push_str(&project.revision.to_unsigned_string());
        output.push('\t');
        output.push_str(&escape_field(&project.name));
        output.push('\n');

        for library in project.libraries.values() {
            output.push_str("library\t");
            output.push_str(&library.id.to_hex());
            output.push('\t');
            output.push_str(&escape_field(&library.name));
            output.push('\n');

            for cell in library.cells.values() {
                output.push_str("cell\t");
                output.push_str(&cell.id.to_hex());
                output.push('\t');
                output.push_str(&escape_field(&library.name));
                output.push('\t');
                output.push_str(&escape_field(&cell.name));
                output.push('\n');

                for view in cell.views.values() {
                    output.push_str("view\t");
                    output.push_str(&view.id.to_hex());
                    output.push('\t');
                    output.push_str(&escape_field(&library.name));
                    output.push('\t');
                    output.push_str(&escape_field(&cell.name));
                    output.push('\t');
                    output.push_str(&escape_field(&view.name));
                    output.push('\t');
                    output.push_str(&escape_field(&view.kind));
                    output.push('\n');
                }
            }
        }
        output
    }

    /// `ProjectCodec.decode`.
    pub fn decode(input: &str) -> Result<Project, ProjectError> {
        if input.is_empty() {
            return Err(ProjectError::new("project file is empty"));
        }
        let lines: Vec<&str> = input.split('\n').collect();
        if lines.len() < 2
            || lines[0] != format!("{}\t{}", Self::FORMAT_MAGIC, PROJECT_FORMAT_VERSION)
        {
            let header = lines.first().copied().unwrap_or("");
            return Err(ProjectError::new(format!(
                "unsupported project header '{header}'"
            )));
        }

        let project_fields = split_fields(lines[1]);
        if project_fields.len() != 4 || project_fields[0] != "project" {
            return Err(ProjectError::new("invalid project record"));
        }
        let project_id = ObjectId::parse_hex(project_fields[1])?;
        let revision = Revision::parse_unsigned(project_fields[2])?;
        let project_name = ProjectNames::component("project", unescape_field(project_fields[3])?)?;

        let mut libraries: BTreeMap<String, Library> = BTreeMap::new();

        for (line_index, line) in lines.iter().enumerate().skip(2) {
            if line.is_empty() {
                continue;
            }
            let fields = split_fields(line);
            match fields[0] {
                "library" => {
                    require_field_count(&fields, 3, line_index)?;
                    let name = ProjectNames::component("library", unescape_field(fields[2])?)?;
                    if libraries.contains_key(&name) {
                        return Err(ProjectError::new(format!("duplicate library '{name}'")));
                    }
                    libraries.insert(
                        name.clone(),
                        Library {
                            id: ObjectId::parse_hex(fields[1])?,
                            name,
                            cells: BTreeMap::new(),
                        },
                    );
                }
                "cell" => {
                    require_field_count(&fields, 4, line_index)?;
                    let library_name =
                        ProjectNames::component("library", unescape_field(fields[2])?)?;
                    let cell_name = ProjectNames::component("cell", unescape_field(fields[3])?)?;
                    let id = ObjectId::parse_hex(fields[1])?;
                    let library = libraries.get_mut(&library_name).ok_or_else(|| {
                        ProjectError::new(format!(
                            "cell references missing library '{library_name}'"
                        ))
                    })?;
                    if library.cells.contains_key(&cell_name) {
                        return Err(ProjectError::new(format!(
                            "duplicate cell '{library_name}/{cell_name}'"
                        )));
                    }
                    library.cells.insert(
                        cell_name.clone(),
                        Cell {
                            id,
                            name: cell_name,
                            views: BTreeMap::new(),
                        },
                    );
                }
                "view" => {
                    require_field_count(&fields, 6, line_index)?;
                    let library_name =
                        ProjectNames::component("library", unescape_field(fields[2])?)?;
                    let cell_name = ProjectNames::component("cell", unescape_field(fields[3])?)?;
                    let view_name = ProjectNames::component("view", unescape_field(fields[4])?)?;
                    let kind = ProjectNames::component("view kind", unescape_field(fields[5])?)?;
                    let id = ObjectId::parse_hex(fields[1])?;
                    let library = libraries.get_mut(&library_name).ok_or_else(|| {
                        ProjectError::new(format!(
                            "view references missing cell '{library_name}/{cell_name}'"
                        ))
                    })?;
                    let cell = library.cells.get_mut(&cell_name).ok_or_else(|| {
                        ProjectError::new(format!(
                            "view references missing cell '{library_name}/{cell_name}'"
                        ))
                    })?;
                    if cell.views.contains_key(&view_name) {
                        return Err(ProjectError::new(format!(
                            "duplicate view '{library_name}/{cell_name}/{view_name}'"
                        )));
                    }
                    cell.views.insert(
                        view_name.clone(),
                        View {
                            id,
                            name: view_name,
                            kind,
                        },
                    );
                }
                other => {
                    return Err(ProjectError::new(format!(
                        "invalid project record at line {}: '{}'",
                        line_index + 1,
                        other
                    )));
                }
            }
        }

        Project::restore(project_id, project_name, revision, libraries)
    }
}

fn split_fields(line: &str) -> Vec<&str> {
    line.split('\t').collect()
}

fn require_field_count(
    fields: &[&str],
    expected: usize,
    zero_based_line_index: usize,
) -> Result<(), ProjectError> {
    if fields.len() != expected {
        return Err(ProjectError::new(format!(
            "invalid project record at line {}",
            zero_based_line_index + 1
        )));
    }
    Ok(())
}

/// `ProjectCodec.escapeField`.
pub(crate) fn escape_field(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => output.push_str("\\\\"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            c => output.push(c),
        }
    }
    output
}

/// `ProjectCodec.unescapeField`.
pub(crate) fn unescape_field(value: &str) -> Result<String, ProjectError> {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            output.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some(other) => {
                return Err(ProjectError::new(format!(
                    "unsupported project field escape '\\{other}'"
                )));
            }
            None => return Err(ProjectError::new("unterminated project field escape")),
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_unescape_roundtrip() {
        assert_eq!(
            unescape_field(&escape_field("a\\b\tc\nd\re")).unwrap(),
            "a\\b\tc\nd\re"
        );
    }

    #[test]
    fn decode_header_version_comes_from_the_format_version_constant() {
        // The accepted header is built from `PROJECT_FORMAT_VERSION`
        // (the same source `encode` uses), so a header naming any
        // other version is unsupported.
        let project_line = "project\t8edcffed14f32d0a3b5c7ce748f49995\t0\tproj\n";
        let current = format!(
            "{}\t{}\n{project_line}",
            ProjectCodec::FORMAT_MAGIC,
            PROJECT_FORMAT_VERSION
        );
        assert!(ProjectCodec::decode(&current).is_ok());
        let other = format!(
            "{}\t{}\n{project_line}",
            ProjectCodec::FORMAT_MAGIC,
            PROJECT_FORMAT_VERSION + 1
        );
        let error = ProjectCodec::decode(&other).unwrap_err();
        assert!(
            error.to_string().contains(&format!(
                "unsupported project header 'ICSTUDIO_PROJECT\t{}'",
                PROJECT_FORMAT_VERSION + 1
            )),
            "{error}"
        );
    }
}
