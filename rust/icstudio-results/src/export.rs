//! Waveform CSV and PNG export over a [`ResultSet`].
//!
//! These are pure functions: they render the stored signals to text or to a
//! raster image without touching the file system, the UI, or any colour
//! token. Callers supply trace colours to [`rasterize_waveform`] and write
//! the returned bytes wherever they mean to.
//!
//! # CSV axis handling
//!
//! Signals normally share one axis, and then the CSV has one row per point
//! of that shared axis. When the axes differ the first signal's axis (in
//! sorted-name order, the result-map order) is the output axis and every
//! other signal is resampled onto it by linear interpolation between its
//! bracketing samples, clamping to its endpoint values outside its own
//! axis range (the same convention as the waveform calculator's
//! interpolation). Points of the output axis before the first signal's
//! first sample or after its last cannot occur, because that axis is the
//! output axis. An interpolation involving a NaN sample yields NaN, which
//! is written as an empty field.

use crate::{ResultSet, Signal};

/// Background pixel of [`rasterize_waveform`]: plain white, so exported
/// waveforms read on the light canvas they are drawn for.
pub const RASTER_BACKGROUND: [u8; 3] = [255, 255, 255];

/// Default trace colours for raster exports, cycled per signal.
///
/// The same six hues as the UI waveform palette, repeated here as plain RGB
/// triples so headless callers (the MCP gateway) need no UI tokens. Callers
/// that own a palette pass their own colours to [`rasterize_waveform`]
/// instead.
pub const DEFAULT_TRACE_COLORS: [[u8; 3]; 6] = [
    [0x25, 0x63, 0xEB],
    [0xDC, 0x26, 0x26],
    [0x16, 0xA3, 0x4A],
    [0xD9, 0x77, 0x06],
    [0x7C, 0x3A, 0xED],
    [0x08, 0x91, 0xB2],
];

/// Formats one CSV number: NaN is an empty field, every other value uses
/// Rust's shortest-round-trip decimal (`Display` for `f64`), so parsing the
/// field back yields the identical bit pattern (infinities read back as
/// `inf`/`-inf`).
fn format_number(value: f64) -> String {
    if value.is_nan() {
        String::new()
    } else {
        format!("{value}")
    }
}

/// One CSV field, quoted (with embedded quotes doubled) when it contains a
/// comma, a quote, or a line break.
fn csv_field(value: &str) -> String {
    if value
        .chars()
        .any(|character| matches!(character, ',' | '"' | '\n' | '\r'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Linearly interpolates `signal` at `x`, clamping outside its axis range.
///
/// See the module docs for the axis/resampling contract this serves.
fn interpolated_value(signal: &Signal, x: f64) -> f64 {
    if signal.axis.is_empty() || x.is_nan() {
        return f64::NAN;
    }
    if x <= signal.axis[0] {
        return signal.values[0];
    }
    let last = signal.axis.len() - 1;
    if x >= signal.axis[last] {
        return signal.values[last];
    }
    let upper = signal.axis.partition_point(|point| *point <= x);
    if upper == 0 {
        return signal.values[0];
    }
    if upper >= signal.axis.len() {
        return signal.values[last];
    }
    let lower = upper - 1;
    let (x0, x1) = (signal.axis[lower], signal.axis[upper]);
    if x1 == x0 {
        return signal.values[upper];
    }
    let fraction = (x - x0) / (x1 - x0);
    signal.values[lower] + fraction * (signal.values[upper] - signal.values[lower])
}

/// Whether two axes are elementwise the same samples.
fn same_axis(left: &[f64], right: &[f64]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a == b)
}

/// Renders a result set as CSV text: a header `axis,<signal names...>` in
/// sorted-name order, then one row per output-axis point (see the module
/// docs for which axis that is when signals disagree).
///
/// Numbers use Rust's shortest-round-trip decimal formatting; NaN samples
/// (and NaN interpolations) are empty fields, so a row can end with a bare
/// comma. Every line, including the last row, ends with `\n`. A result set
/// with no signals renders as just `axis\n`.
pub fn write_csv(results: &ResultSet) -> String {
    let signals: Vec<&Signal> = results.signals().values().collect();
    let mut output = String::from("axis");
    for signal in &signals {
        output.push(',');
        output.push_str(&csv_field(&signal.name));
    }
    output.push('\n');
    let Some(first) = signals.first() else {
        return output;
    };
    // Compared once per signal: an axis can hold millions of samples.
    let shared: Vec<bool> = signals
        .iter()
        .map(|signal| same_axis(&signal.axis, &first.axis))
        .collect();
    for (row, x) in first.axis.iter().enumerate() {
        output.push_str(&format_number(*x));
        for (signal, &shared) in signals.iter().zip(&shared) {
            output.push(',');
            let value = if shared {
                signal.values[row]
            } else {
                interpolated_value(signal, *x)
            };
            output.push_str(&format_number(value));
        }
        output.push('\n');
    }
    output
}

/// A row-major RGB raster: `pixels[y * width + x]` is pixel `(x, y)`, with
/// the origin at the top-left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Row-major `[red, green, blue]` pixels.
    pub pixels: Vec<[u8; 3]>,
}

/// CRC-32 (IEEE, reflected polynomial) of `data`, as the PNG chunks require.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// Adler-32 of `data`, the zlib stream trailer.
fn adler32(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % MODULUS;
        b = (b + a) % MODULUS;
    }
    (b << 16) | a
}

/// Wraps `raw` in a zlib stream of stored (uncompressed) blocks.
///
/// Stored blocks carry at most 65535 bytes each: one header byte (BFINAL in
/// bit 0, BTYPE `00` in bits 1-2, padding zero), then `LEN` and its
/// ones-complement `NLEN` little-endian. The stream ends with the Adler-32
/// of `raw`, big-endian. `raw` is never empty in practice (every scanline
/// contributes at least a filter byte), but an empty input still gets one
/// final empty block.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 11);
    // CMF/FLG for deflate with a 32K window and no preset dictionary; the
    // pair satisfies the zlib check-bits constraint (0x7801 % 31 == 0).
    output.extend_from_slice(&[0x78, 0x01]);
    if raw.is_empty() {
        output.push(0x01);
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut chunks = raw.chunks(65_535).peekable();
        while let Some(chunk) = chunks.next() {
            let is_final = chunks.peek().is_none();
            output.push(if is_final { 0x01 } else { 0x00 });
            let len = chunk.len() as u16;
            output.extend_from_slice(&len.to_le_bytes());
            output.extend_from_slice(&(!len).to_le_bytes());
            output.extend_from_slice(chunk);
        }
    }
    output.extend_from_slice(&adler32(raw).to_be_bytes());
    output
}

/// Appends one PNG chunk: big-endian length, type, data, and the CRC-32 of
/// type+data.
fn png_chunk(output: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    output.extend_from_slice(&(data.len() as u32).to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    output.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// Encodes a raster as PNG bytes: the 8-byte signature, one `IHDR`
/// (8-bit truecolour RGB, no interlace), one `IDAT` holding a zlib stream
/// of stored blocks over the filter-0 scanlines, and an empty `IEND`.
///
/// The output is a pure function of the image: identical inputs produce
/// identical bytes. Pixels missing from a short `pixels` vector read as
/// black and surplus pixels are ignored, so the declared dimensions are
/// always honoured.
pub fn write_png(image: &RasterImage) -> Vec<u8> {
    let width = image.width as usize;
    let height = image.height as usize;
    let mut raw = Vec::with_capacity(height * (1 + width * 3));
    for y in 0..height {
        raw.push(0u8);
        for x in 0..width {
            let pixel = image
                .pixels
                .get(y * width + x)
                .copied()
                .unwrap_or([0, 0, 0]);
            raw.extend_from_slice(&pixel);
        }
    }
    let mut output = Vec::new();
    output.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&image.width.to_be_bytes());
    ihdr.extend_from_slice(&image.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut output, b"IHDR", &ihdr);
    png_chunk(&mut output, b"IDAT", &zlib_stored(&raw));
    png_chunk(&mut output, b"IEND", &[]);
    output
}

/// Maps `value` into `[0, 1]` over `[min, max]`, like the waveform overlay
/// view: a degenerate range or a non-finite input maps to the middle (0.5).
fn normalize(value: f64, min: f64, max: f64) -> f64 {
    if !value.is_finite() || !min.is_finite() || !max.is_finite() || max <= min {
        0.5
    } else {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    }
}

/// Union `(min, max)` of every finite sample of `extract` over all signals,
/// or `None` when there is no finite sample.
fn finite_union(results: &ResultSet, extract: fn(&Signal) -> &[f64]) -> Option<(f64, f64)> {
    let mut range: Option<(f64, f64)> = None;
    for signal in results.signals().values() {
        for value in extract(signal) {
            if value.is_finite() {
                range = Some(match range {
                    Some((low, high)) => (low.min(*value), high.max(*value)),
                    None => (*value, *value),
                });
            }
        }
    }
    range
}

/// Plots one pixel when it falls inside the image.
fn plot(image: &mut RasterImage, x: i64, y: i64, color: [u8; 3]) {
    if x >= 0 && y >= 0 && (x as u32) < image.width && (y as u32) < image.height {
        let index = y as usize * image.width as usize + x as usize;
        if let Some(pixel) = image.pixels.get_mut(index) {
            *pixel = color;
        }
    }
}

/// Draws a 1px line between two pixel points with Bresenham's algorithm.
fn draw_line(image: &mut RasterImage, mut x0: i64, mut y0: i64, x1: i64, y1: i64, color: [u8; 3]) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        plot(image, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * error;
        if e2 >= dy {
            error += dy;
            x0 += sx;
        }
        if e2 <= dx {
            error += dx;
            y0 += sy;
        }
    }
}

/// Rasterizes every signal of `results` as a 1px polyline over a light
/// ([`RASTER_BACKGROUND`]) background.
///
/// Normalization follows the waveform overlay view: the X axis spans the
/// union of all signals' finite axis points and the Y axis the union of
/// their finite values, both mapped onto the full image extent; a
/// degenerate range maps to the middle. Successive samples of a signal are
/// joined with 1px Bresenham lines; a non-finite axis point or sample
/// breaks the polyline (no point is plotted for it and no segment crosses
/// it). A single-sample signal plots one pixel.
///
/// `colors` holds one RGB triple per signal in sorted-name order; when it
/// is shorter than the signal count the colours cycle, and when it is
/// empty every trace is black. Signals draw in sorted order, so a later
/// signal's colour wins where traces overlap. A zero width or height
/// yields an image with no pixels.
pub fn rasterize_waveform(
    results: &ResultSet,
    width: u32,
    height: u32,
    colors: &[[u8; 3]],
) -> RasterImage {
    let count = (width as usize).checked_mul(height as usize).unwrap_or(0);
    let mut image = RasterImage {
        width,
        height,
        pixels: vec![RASTER_BACKGROUND; count],
    };
    if width == 0 || height == 0 {
        return image;
    }
    let (Some((x_min, x_max)), Some((y_min, y_max))) = (
        finite_union(results, |signal| &signal.axis),
        finite_union(results, |signal| &signal.values),
    ) else {
        return image;
    };
    let to_pixel = |x: f64, y: f64| -> Option<(i64, i64)> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let px = (normalize(x, x_min, x_max) * (f64::from(width - 1))).round() as i64;
        let py = ((1.0 - normalize(y, y_min, y_max)) * (f64::from(height - 1))).round() as i64;
        Some((px, py))
    };
    for (index, signal) in results.signals().values().enumerate() {
        let color = if colors.is_empty() {
            [0, 0, 0]
        } else {
            colors[index % colors.len()]
        };
        let mut previous: Option<(i64, i64)> = None;
        for (x, y) in signal.axis.iter().zip(signal.values.iter()) {
            let point = to_pixel(*x, *y);
            match (previous, point) {
                (Some((x0, y0)), Some((x1, y1))) => {
                    draw_line(&mut image, x0, y0, x1, y1, color);
                }
                (None, Some((px, py))) => plot(&mut image, px, py, color),
                _ => {}
            }
            previous = point;
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RunManifest, Signal};

    fn manifest() -> RunManifest {
        RunManifest {
            run_id: "export-1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 1,
            analysis: "transient".to_string(),
            input_hash: "export".to_string(),
            solver: "test".to_string(),
            solver_version: "0.1.0".to_string(),
        }
    }

    fn result_set(signals: Vec<Signal>) -> ResultSet {
        ResultSet::new(manifest(), signals).expect("fixture")
    }

    fn fixture() -> ResultSet {
        result_set(vec![
            Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![0.5, -0.25, 2.0],
            },
            Signal {
                name: "clk".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![0.0, 1.0, f64::NAN],
            },
        ])
    }

    /// Parses CSV text back into `(axis, per-signal values)`; an empty field
    /// reads back as NaN. Only used for fixtures whose names need no quoting.
    fn parse_csv(text: &str) -> (Vec<String>, Vec<Vec<f64>>) {
        let mut lines = text.lines();
        let header: Vec<String> = lines
            .next()
            .unwrap()
            .split(',')
            .map(str::to_string)
            .collect();
        let mut rows: Vec<Vec<f64>> = vec![Vec::new(); header.len()];
        for line in lines {
            for (slot, field) in rows.iter_mut().zip(line.split(',')) {
                slot.push(if field.is_empty() {
                    f64::NAN
                } else {
                    field.parse().expect("numeric field")
                });
            }
        }
        (header, rows)
    }

    #[test]
    fn csv_exact_text_and_parse_back_equality() {
        let results = fixture();
        let text = write_csv(&results);
        // Sorted-name order: clk before v(out); its NaN is the empty field
        // ending the last row.
        assert_eq!(text, "axis,clk,v(out)\n0,0,0.5\n1,1,-0.25\n2,,2\n");

        let (header, columns) = parse_csv(&text);
        assert_eq!(header, ["axis", "clk", "v(out)"]);
        let axis = &columns[0];
        assert_eq!(axis, &first_axis(&results));
        for (column, signal) in columns[1..].iter().zip(results.signals().values()) {
            assert_eq!(column.len(), signal.values.len());
            for (parsed, expected) in column.iter().zip(signal.values.iter()) {
                if expected.is_nan() {
                    assert!(parsed.is_nan());
                } else {
                    assert_eq!(parsed.to_bits(), expected.to_bits());
                }
            }
        }
    }

    fn first_axis(results: &ResultSet) -> Vec<f64> {
        results.signals().values().next().unwrap().axis.clone()
    }

    #[test]
    fn csv_resamples_other_signals_onto_the_first_axis() {
        // Sorted order makes "a" the first signal, so its axis drives the
        // rows; "b" only has endpoints and interpolates linearly between.
        let results = result_set(vec![
            Signal {
                name: "b".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 4.0],
                values: vec![0.0, 40.0],
            },
            Signal {
                name: "a".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0, 3.0, 4.0],
                values: vec![0.0, 10.0, 20.0, 30.0, 40.0],
            },
        ]);
        let text = write_csv(&results);
        assert_eq!(
            text,
            "axis,a,b\n0,0,0\n1,10,10\n2,20,20\n3,30,30\n4,40,40\n"
        );

        let (_, columns) = parse_csv(&text);
        assert_eq!(columns[2], [0.0, 10.0, 20.0, 30.0, 40.0]);
    }

    #[test]
    fn csv_empty_result_set_is_just_the_header() {
        let results = result_set(vec![]);
        assert_eq!(write_csv(&results), "axis\n");
    }

    #[test]
    fn csv_quotes_signal_names_with_commas() {
        let results = result_set(vec![Signal {
            name: "v(a,b)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0],
            values: vec![1.5],
        }]);
        assert_eq!(write_csv(&results), "axis,\"v(a,b)\"\n0,1.5\n");
    }

    /// Independent CRC-32 used to verify the encoder's chunk CRCs.
    fn test_crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        crc ^ 0xFFFF_FFFF
    }

    /// Splits PNG bytes into `(kind, data)` chunks, verifying every CRC.
    fn png_chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
        let mut chunks = Vec::new();
        let mut cursor = 8usize;
        while cursor < bytes.len() {
            let len = u32::from_be_bytes(bytes[cursor..cursor + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = bytes[cursor + 4..cursor + 8].try_into().unwrap();
            let data = bytes[cursor + 8..cursor + 8 + len].to_vec();
            let crc = u32::from_be_bytes(
                bytes[cursor + 8 + len..cursor + 12 + len]
                    .try_into()
                    .unwrap(),
            );
            let mut crc_input = kind.to_vec();
            crc_input.extend_from_slice(&data);
            assert_eq!(crc, test_crc32(&crc_input), "CRC of {kind:?}");
            chunks.push((kind, data));
            cursor += 12 + len;
        }
        assert_eq!(cursor, bytes.len());
        chunks
    }

    /// Decodes a zlib stream of stored blocks by hand.
    fn decode_zlib_stored(stream: &[u8]) -> Vec<u8> {
        assert_eq!(&stream[..2], &[0x78, 0x01], "zlib header");
        let mut raw = Vec::new();
        let mut cursor = 2usize;
        loop {
            let header = stream[cursor];
            cursor += 1;
            assert_eq!(header >> 1, 0, "stored blocks have BTYPE 00");
            let is_final = header & 1 == 1;
            let len = u16::from_le_bytes(stream[cursor..cursor + 2].try_into().unwrap());
            let nlen = u16::from_le_bytes(stream[cursor + 2..cursor + 4].try_into().unwrap());
            assert_eq!(nlen, !len, "NLEN complements LEN");
            cursor += 4;
            raw.extend_from_slice(&stream[cursor..cursor + len as usize]);
            cursor += len as usize;
            if is_final {
                break;
            }
        }
        // The Adler-32 trailer over the decoded bytes.
        let stored = u32::from_be_bytes(stream[cursor..cursor + 4].try_into().unwrap());
        let mut a = 1u32;
        let mut b = 0u32;
        for byte in &raw {
            a = (a + u32::from(*byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        assert_eq!(stored, (b << 16) | a, "Adler-32 trailer");
        assert_eq!(cursor + 4, stream.len(), "no bytes after the trailer");
        raw
    }

    #[test]
    fn png_signature_ihdr_and_stored_idat_round_trip() {
        let image = RasterImage {
            width: 2,
            height: 2,
            pixels: vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [10, 20, 30]],
        };
        let bytes = write_png(&image);
        // Deterministic: identical input, identical bytes.
        assert_eq!(bytes, write_png(&image));

        let chunks = png_chunks(&bytes);
        let kinds: Vec<[u8; 4]> = chunks.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [*b"IHDR", *b"IDAT", *b"IEND"]);

        let ihdr = &chunks[0].1;
        assert_eq!(ihdr.len(), 13);
        assert_eq!(
            u32::from_be_bytes(ihdr[0..4].try_into().unwrap()),
            2,
            "width"
        );
        assert_eq!(
            u32::from_be_bytes(ihdr[4..8].try_into().unwrap()),
            2,
            "height"
        );
        assert_eq!(&ihdr[8..], &[8, 2, 0, 0, 0], "8-bit RGB, no interlace");

        // Each scanline is a filter byte 0 followed by the row's pixels.
        let mut expected_raw = vec![0u8];
        expected_raw.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
        expected_raw.push(0);
        expected_raw.extend_from_slice(&[0, 0, 255, 10, 20, 30]);
        assert_eq!(decode_zlib_stored(&chunks[1].1), expected_raw);
        assert!(chunks[2].1.is_empty(), "IEND carries no data");
    }

    #[test]
    fn png_stored_blocks_split_at_65535_bytes() {
        // 300x80 RGB scanlines with filter bytes are 72_240 raw bytes, so
        // the zlib stream needs two stored blocks.
        let image = RasterImage {
            width: 300,
            height: 80,
            pixels: vec![[7, 8, 9]; 300 * 80],
        };
        let bytes = write_png(&image);
        let chunks = png_chunks(&bytes);
        let raw = decode_zlib_stored(&chunks[1].1);
        assert_eq!(raw.len(), 80 * (1 + 300 * 3));
        assert!(raw.iter().step_by(901).all(|byte| *byte == 0));
        assert!(
            raw.iter()
                .enumerate()
                .filter(|(index, _)| index % 901 != 0)
                .all(|(_, byte)| matches!(byte, 7..=9))
        );
    }

    fn pixel(image: &RasterImage, x: u32, y: u32) -> [u8; 3] {
        image.pixels[y as usize * image.width as usize + x as usize]
    }

    #[test]
    fn rasterized_sine_touches_the_expected_rows() {
        // One full sine period on a 9x9 image: sample i maps to column i,
        // the +1 peak to the top row and the -1 trough to the bottom row.
        let axis: Vec<f64> = (0..=8).map(f64::from).collect();
        let values: Vec<f64> = axis
            .iter()
            .map(|x| (x * std::f64::consts::FRAC_PI_4).sin())
            .collect();
        let results = result_set(vec![Signal {
            name: "sin".to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }]);
        let color = [200, 30, 30];
        let image = rasterize_waveform(&results, 9, 9, &[color]);
        assert_eq!(image.pixels.len(), 81);
        // Zero crossing at the left edge sits mid-height; the peak at
        // column 2 is the top row; the trough at column 6 the bottom row.
        assert_eq!(pixel(&image, 0, 4), color);
        assert_eq!(pixel(&image, 2, 0), color);
        assert_eq!(pixel(&image, 6, 8), color);
        for row in [0u32, 4, 8] {
            assert!(
                (0..9).any(|x| pixel(&image, x, row) != RASTER_BACKGROUND),
                "row {row} carries trace pixels"
            );
        }
        // Corners away from the trace stay background.
        assert_eq!(pixel(&image, 0, 0), RASTER_BACKGROUND);
        assert_eq!(pixel(&image, 8, 8), RASTER_BACKGROUND);
    }

    #[test]
    fn rasterize_cycles_colours_and_breaks_at_nan() {
        let results = result_set(vec![
            Signal {
                name: "a".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![0.0, 1.0, 0.0],
            },
            Signal {
                name: "b".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0],
                values: vec![1.0, f64::NAN, 1.0],
            },
        ]);
        // Only one colour supplied: both traces use it (cycling).
        let color = [1, 2, 3];
        let image = rasterize_waveform(&results, 3, 3, &[color]);
        // "a" peaks in the top middle; "b" is 1 at both ends (top corners)
        // with its NaN sample plotting nothing in the middle top.
        assert_eq!(pixel(&image, 1, 0), color);
        assert_eq!(pixel(&image, 0, 0), color);
        assert_eq!(pixel(&image, 2, 0), color);

        // No signals: a plain background canvas of the requested size.
        let empty = rasterize_waveform(&result_set(vec![]), 4, 2, &[color]);
        assert_eq!(empty.pixels, vec![RASTER_BACKGROUND; 8]);

        // Zero dimensions carry no pixels.
        let zero = rasterize_waveform(&results, 0, 5, &[color]);
        assert!(zero.pixels.is_empty());
    }
}
