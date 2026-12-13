//! Bounded GDSII record-framing reader.
//!
//! M1 validates record framing and the HEADER prefix only. It does not
//! interpret hierarchy, geometry, properties or units. The GDSII writer and
//! layout reader live in [`crate::layout`] (`write_gds` / `read_gds`).
//! Rust port of `dev.icstudio.io.GdsRecordReader`.

/// Maximum framed records accepted before the safety limit trips.
pub const MAX_RECORDS: usize = 10_000_000;

/// One framed record; `payload` is the record body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub offset: usize,
    pub record_type: u8,
    pub data_type: u8,
    pub payload: Vec<u8>,
}

/// GDSII framing error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GdsError(pub String);

impl std::fmt::Display for GdsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GdsError {}

fn invalid(message: impl Into<String>) -> GdsError {
    GdsError(message.into())
}

/// Parses the full record framing of a GDSII byte stream.
pub fn parse(input: &[u8]) -> Result<Vec<Record>, GdsError> {
    let mut records = Vec::new();
    let mut offset = 0usize;
    while offset < input.len() {
        if records.len() >= MAX_RECORDS {
            return Err(invalid("GDSII record count exceeds the M1 safety limit"));
        }
        if input.len() - offset < 4 {
            return Err(invalid(format!(
                "truncated GDSII record header at byte {offset}"
            )));
        }
        let length = ((input[offset] as usize) << 8) | input[offset + 1] as usize;
        if length < 4 {
            return Err(invalid(format!(
                "invalid GDSII record length {length} at byte {offset}: minimum is 4"
            )));
        }
        if !length.is_multiple_of(2) {
            return Err(invalid(format!(
                "invalid odd GDSII record length {length} at byte {offset}"
            )));
        }
        if input.len() - offset < length {
            return Err(invalid(format!(
                "truncated GDSII record at byte {offset}: needs {length} bytes"
            )));
        }
        records.push(Record {
            offset,
            record_type: input[offset + 2],
            data_type: input[offset + 3],
            payload: input[offset + 4..offset + length].to_vec(),
        });
        offset += length;
    }
    Ok(records)
}

/// Validates that the stream begins with a non-zero HEADER/int2 record.
pub fn validate_library_prefix(input: &[u8]) -> Result<(), GdsError> {
    let records = parse(input)?;
    let Some(header) = records.first() else {
        return Err(invalid("GDSII stream contains no records"));
    };
    if header.record_type != 0x00 || header.data_type != 0x02 || header.payload.len() != 2 {
        return Err(invalid(format!(
            "GDSII stream must begin with HEADER/int2 payload, found type 0x{:02x}/0x{:02x}",
            header.record_type, header.data_type
        )));
    }
    let version = ((header.payload[0] as u16) << 8) | header.payload[1] as u16;
    if version == 0 {
        return Err(invalid("GDSII HEADER version must be non-zero"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_records_with_offsets_and_payloads() {
        let input = [0x00, 0x06, 0x00, 0x02, 0x02, 0x58, 0x00, 0x04, 0x04, 0x00];
        let records = parse(&input).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0],
            Record {
                offset: 0,
                record_type: 0x00,
                data_type: 0x02,
                payload: vec![0x02, 0x58]
            }
        );
        assert_eq!(records[1].offset, 6);
        validate_library_prefix(&input).unwrap();
    }

    #[test]
    fn truncation_is_reported_with_the_offset() {
        let error = parse(&[0x00, 0x08, 0x00, 0x00, 0x00, 0x00]).unwrap_err();
        assert_eq!(error.0, "truncated GDSII record at byte 0: needs 8 bytes");
    }
}
