# FST fixtures — provenance

Real GTKWave-generated `.fst` fixtures for validating this crate's FST
reader (`read_fst` in `rust/icstudio-results/src/vcd.rs`) and writer
(`write_fst`) against an external implementation. The `.vcd` sources are
hand-written for this fixture; every signal name and value in them was
invented here. The generated `.fst` files are functional data (encodings of
those invented signals), not a derivative work of any tool source.

## Tool

- GTKWave: https://github.com/gtkwave/gtkwave.git at commit
  `e40ba7937336824f12f7db870ea36f6f090dd90d` ("Reduce minimum width of main
  window (#529)", 2026-11-03). Meson project version `4.0.0-prealpha`
  (the binaries have no `--version` output; `-h`/`--help`/no-args all print
  usage and exit 0 — verbatim `-h` output is at the end of this file).
- libfst subproject (meson wrap revision, confirmed with `git rev-parse` in
  the fetched subproject): `74301348450701727776c1a0522a3f512738e9ae`.
- Licence split (verified in-tree, 2026-12-13): the GTKWave programme is
  GPL-2.0-or-later (`meson.build` project `license`), but the converter
  sources used here are MIT per-file — `src/helpers/vcd2fst.c` and
  `src/helpers/fst2vcd.c` carry Tony Bybell MIT headers, and libfst's
  `fstapi.c` carries an MIT header with `SPDX-License-Identifier: MIT`.
  Only the two converter binaries were built and used; no GTKWave source is
  committed here.

## Build recipe (macOS, 2026-12-13)

Primary source: https://gtkwave.github.io/gtkwave/install/mac.html (also the
repo README). Its Homebrew line is
`brew install desktop-file-utils shared-mime-info gobject-introspection gtk-mac-integration meson ninja pkg-config gtk+3 gtk4 json-glib`.
Already present: gtk+3 3.24.52_1, glib 2.90.2, ninja 1.13.2, pkgconf 3.0.11,
gperf 3.0.3 and flex 2.6.4 (Xcode CLT). Installed for this build (brew pour
sizes): meson 1.12.1_1 (4.4 MB), gtk4 4.24.2 (69.1 MB; deps graphene 1.10.8
1 MB, librsvg 2.63.4_1 13.3 MB), json-glib 1.10.8 (1.8 MB),
gtk-mac-integration 3.0.2 (333.3 KB), gobject-introspection 1.86.0_6 (6 MB),
desktop-file-utils 0.29 (461 KB), shared-mime-info 2.5.1 (6.2 MB), and
python@3.15 upgraded 3.15.2 → 3.15.3 as a dependency. Meson's top level
requires the GTK/JSON dependencies unconditionally, so setup needs them
even though only the helper targets were compiled.

The clone and build lived in scratch space outside the repo
(`/private/var/folders/.../T/opencode/gtkwave-build`, clone 13 MB):

```sh
git clone --depth 1 https://github.com/gtkwave/gtkwave.git gtkwave
meson setup build --prefix=<scratch>/prefix \
    -Dintrospection=false -Dtests=false -Dupdate_mime_database=false
meson compile -C build vcd2fst fst2vcd   # 55 steps, ~2.1 s, build dir 9.3 MB
```

`src/helpers/meson.build` declares `vcd2fst`/`fst2vcd` as separate
executable targets (depending on `libgtkwave` + `libfst`), so only those
targets were compiled — no viewer. Binaries: `vcd2fst` 75 KB, `fst2vcd`
34 KB (Mach-O arm64, linked against the build-tree `libfst.1.dylib`).

## Generation

`generate.sh` in this directory (`vcd2fst -Z <src>.vcd <out>.fst` for all
three fixtures), reusing the same converters built for the recipe above
(GTKWave commit `e40ba7937336824f12f7db870ea36f6f090dd90d`, libfst wrap
`74301348450701727776c1a0522a3f512738e9ae`; the binaries have no `--version`
output, see the Tool section). `supported.fst`/`string.fst` were generated
2026-12-13 (header date `Sun Dec 13 12:29:49 2026`); `sparray.fst` was
generated later the same day with the same binary and flags (header date
`Sun Dec 13 12:42:38 2026`). Reruns are byte-identical except that header
date string (rerun diff at bytes 216–220 only); sizes are stable.

| file | bytes | sha256 (committed bytes) |
|---|---|---|
| supported.vcd | 262 | — (source) |
| supported.fst | 569 | `7aa06f89f83af7ac84b253f4baeb0bb3ed19884c1d9d7c809485bea248cffe70` |
| string.vcd | 159 | — (source) |
| string.fst | 517 | `9ef9f8be5b597f516f5b9158d30e12af2d436a1b45b67e471cdd4d655091719d` |
| sparray.vcd | 168 | — (source) |
| sparray.fst | 513 | `e337b8c072ac6cc3ed6baae49fb9a1615f52673d9ca196d1eb3d6e6fdaa5ee66` |

- `-Z` (zlib wave pack) rather than the default lz4 pack: lz4 mode emits
  LZ4 hierarchy blocks (types 6/7), which this reader refuses by name.
- `supported.vcd`: scope `top`, timescale 1ns; `clk` wire[1] walking
  0,1,0,x,z; `bus` wire[4] walking 0000,1010,1111,0001,10x1; `voltage`
  real[64] walking 0.0, 1.5, -2.25, 3.0, 0.5; timestamps 0,5,10,15,20.
  Expected reader values: axis `[0,5,10,15,20]`, `top.clk`
  `[0,1,0,NaN,NaN]`, `top.bus` `[0,10,15,1,NaN]`, `top.voltage`
  `[0.0,1.5,-2.25,3.0,0.5]`.
- `string.vcd`: scope `top`; `label` string (`salpha`, `sbeta`) and `flag`
  wire[1]; timestamps 0,10.
- `sparray.vcd`: scope `top`; `sparse` declared `$var sparray 8 A sparse`
  (GTKWave's VCD dialect spelling for a sparse-array variable) with plain
  vector-style changes `b00000001`/`b00000010`, plus `flag` wire[1];
  timestamps 0,10.

## Type-code census (independent python parse of the .fst bytes)

Blocks are `u8` type + big-endian `u64` section length (counting the length
field). Hierarchy payloads were decompressed with gzip (`wbits=31`) —
see findings — and decoded as scope/var entries. All files: header
start/finish match the VCD timestamps, timescale exponent −9 (1ns),
real-endianness test value stored big-endian.

- `supported.fst`: blocks HDR(0), VCDATA_DYN_ALIAS2(8), GEOM(3), HIER(4).
  Vars: `top.clk` type 16 (VCD_WIRE) len 1; `top.bus` type 16 len 4;
  `top.voltage` type 3 (VCD_REAL) hierarchy len 8. Geometry: `[1, 4, 0]`
  (0 = double marker for the real).
- `string.fst`: vars `top.label` type **21 (0x15, GEN_STRING)** len 0;
  `top.flag` type 16 len 1. Geometry count 2, stored bytes decode to
  `[0xFFFFFFFF→0, 1]` (zero-length marker for the string).
- `sparray.fst`: blocks HDR(0), VCDATA_DYN_ALIAS2(8), GEOM(3), HIER(4).
  Vars: `top.sparse` type **19 (0x13, VCD_SPARRAY)** len 8; `top.flag`
  type 16 len 1. Geometry: `[8, 1]`. Hierarchy payload header is the same
  gzip framing as the other fixtures (`1f 8b 08 00 00000000 00 13`).

GTKWave's own `fst2vcd` on the committed `supported.fst` reproduces the
source values exactly (`b10x1`, `r-2.25`, `x`/`z` included), on
`string.fst` emits `$var string 0 ! label` with `salpha`/`sbeta`, and on
`sparray.fst` emits `$var sparray 8 ! sparse` with the `b00000001`/
`b00000010` changes (exit 0 in all three cases) — the fixtures themselves
are valid external FST.

## Findings, resolved (reader/writer interop fixes landed after this census)

1. **Reader — gzip hierarchy: RESOLVED.** Before: in non-fourpack mode
   libfst writes the hierarchy stream with `gzwrite` (gzip; verified:
   payload starts `1f 8b`, python `zlib.decompress(..., wbits=31)`
   succeeds, plain zlib fails with "incorrect header check"), while the
   reader's `fst_zlib` accepted only zlib, so both real fixtures failed
   the whole read at the hierarchy block with the misleading errors
   `FST at byte offset 514: corrupt FST hierarchy block zlib stream at
   offset 514: corrupt deflate stream` (supported) and the same at
   offset 470 (string). After: hierarchy decode (`fst_hierarchy_stream`)
   selects the decoder by magic — gzip (`GzDecoder`) when the payload
   starts `1f 8b`, zlib (`ZlibDecoder`) otherwise — using the crate's
   existing flate2 dependency under its existing `rust_backend` feature
   (no new crates, no `Cargo.toml` change; gzip types are available under
   that feature in flate2 1.1.11). Geometry and wave-chain streams are
   zlib/raw via `compress2` and keep the original zlib path and wording
   byte-identically, as do the pre-existing synthetic zlib-hierarchy
   tests (e.g. `fst_corrupt_zlib_hierarchy_errors_by_name`, unmodified).
   Hierarchy error wording changed only where it misnamed the stream:
   failures now read `corrupt FST hierarchy block gzip-or-zlib stream
   (gzip decoding) at offset …: …` or `… (zlib decoding) …`, naming the
   form the magic delegated to. `supported.fst` now reads to the exact
   expected values above (axis `[0,5,10,15,20]`, clk
   `[0,1,0,NaN,NaN]`, bus `[0,10,15,1,NaN]`, voltage
   `[0.0,1.5,-2.25,3.0,0.5]`, asserted by
   `fst_gtkwave_supported_fixture_reads_exact_values`).
2. **String (21) refusal: now reached on the real file.** The type-21
   error (vcd.rs hierarchy parser) includes the type id, name, and
   signal. After finding 1, `string.fst` reaches it:
   `FST at byte offset 477: unsupported FST variable type 21 (GEN_STRING)
   for signal 'top.label' at offset 477: …` (asserted by
   `fst_gtkwave_string_fixture_refused_by_name_at_gen_string_21`).
   The refusal itself is unchanged (arbitrary-length strings cannot be
   held by an `f64`-only signal without loss).
3. **Sparse array (19): fixture committed, refusal reached.**
   `vcd2fst` emits type 19 for `$var sparray 8 A sparse`; the committed
   `sparray.fst` census is type 0x13 (19) len 8, geometry `[8, 1]`
   (probe in scratch space first produced the same census). The probe
   uses plain vector-style changes, and libfst documents sparray as a
   sparse array row-number port, whose semantics are not claimed
   validated here. After finding 1, the reader refuses the real file by
   name after the gzip hierarchy decodes:
   `FST at byte offset 472: unsupported FST variable type 19 (VCD_SPARRAY)
   for signal 'top.sparse' at offset 472: …` (asserted by
   `fst_gtkwave_sparray_fixture_refused_by_name_at_vcd_sparray_19`).
4. **Writer — gzip hierarchy, plus two masked trailer issues: RESOLVED.**
   Before: `write_fst` emitted a zlib hierarchy stream; libfst reads the
   hierarchy via `gzread`. With the real binary, a three-signal
   scalar/vector/real output aborted — `Triggered TALOS-2023-1791 security
   check, exiting.` (exit 134/SIGABRT, after emitting garbage `$var`
   lines) — and single-signal outputs exited 0 with no `$var` lines.
   After: the hierarchy is emitted as gzip (`fst_write_hierarchy_gzip`)
   matching libfst's observable framing in `fstapi.c` —
   `gzdopen(..., "wb4")` is compression level 4 — and the committed
   fixtures' 10-byte header `1f 8b 08 00 00000000 00 13` (FLG 0: no
   filename/comment/extra; mtime 0; XFL 0, the level-4 value; OS 19, the
   byte zlib stamps on macOS). `gzread` ignores mtime/XFL/OS on read;
   the zero mtime also keeps output deterministic. Our emitted header
   bytes are identical (`1f8b0800000000000013`, verified on a probe
   write); the deflate payload itself differs from zlib's because flate2's
   backend is miniz_oxide, which `gzread` accepts. Two further
   value-change issues were masked behind the hierarchy mismatch and are
   also fixed, each verified against `fstapi.c` and the `supported.fst`
   census:
   * *Initial values now also ride in index-0 waves.* Before, initial
     values were carried only in the bits-array snapshot; libfst's writer
     instead puts unknowns in the snapshot and the real initial values in
     waves at the first time-table index (supported.fst bits are
     `x`/`xxxx`/NaN bytes and every chain starts at index 0), and for a
     first block its `fst2vcd` iteration only prints the snapshot when the
     block begin differs from the first time-table entry. With
     snapshot-only initials
     the new gzip output was accepted (exit 0, `$var` lines present) but
     `fst2vcd` printed an empty `$dumpvars`; after emitting an index-0
     wave per handle it prints every input value at t=0.
   * *Traversal-memory field is now exact.* It was `bits_len + wave_count`;
     libfst's `unc_memreq` is the sum of the uncompressed chain lengths
     (supported.fst: 5 + 13 + 45 = 63, census-verified), and libfst aborts
     (TALOS-2023-1785) if traversal overruns the allocation it sizes from
     this field (+66). The writer now writes that exact sum (raw segments
     excluding their 1-byte zero prefix varints).
   After all three changes, the real `fst2vcd` (GTKWave commit above,
   libfst wrap above; no `--version` output exists) on the three-signal
   scalar/vector/real output exits 0 with empty stderr, emits
   `$var wire 4 ! bus`, `$var wire 1 " clk`, `$var real 64 # voltage`,
   and reproduces every input value (`b0000`/`r0`/`0"` in `$dumpvars`;
   `b1010`, `1"`, `r1.5` at #10; `b1111`, `0"`, `r-2.25` at #20), and this
   crate's reader reads the same bytes back to the exact inputs. Encoded
   by `fst_write_output_accepted_by_real_fst2vcd` (the flipped form of the
   former rejection test), which runs the real binary when found via
   `ICSTUDIO_FST2VCD` or PATH and otherwise skips by name (CI has no
   GTKWave binary). The scalar-only golden updated accordingly
   (506 → 521 bytes, FNV-1a `09c550da0db86a4f`): gzip framing, index-0
   waves, and the exact memory field are intended writer format changes;
   the reader accepts both hierarchy forms.

## Update — sparray reads as a vector; strings skip with metadata (F0/F1)

Findings 2 and 3 above are superseded (the census and refusal wording
quoted there remain the record of that earlier state): sparse-array
(type 19) variables now decode with vector wire semantics matching
GTKWave `fst2vcd`; type tag not preserved (unit is `logic`) -- NOT
sparse-array semantics, so `sparray.fst` reads `top.sparse = [1, 2]` over
axis `[0, 10]` (with `top.flag = [0, 1]`). String (type 21) variables are
skipped with persisted metadata instead of failing the read:
`string.fst` reads `top.flag = [0, 1]` over axis `[0, 10]` with
`top.label` (type 21) recorded in `ResultSet::skipped`, hierarchy
encounter order. The result codec emits version 2
(`ICSTUDIO_RESULTS\t2` plus `skipped\tNAME\tTYPE` records after the run
record) if and only if the skipped list is non-empty; all-numeric sets
still serialize byte-identically as version 1.

## Tests

In `vcd.rs` (`mod tests`, appended):
`fst_gtkwave_supported_fixture_reads_exact_values` (exact axis/clk/bus/
voltage values above),
`fst_gtkwave_string_fixture_skips_label_and_reads_flag_exact`,
`fst_gtkwave_sparray_fixture_reads_exact_values`, and
`fst_write_output_accepted_by_real_fst2vcd` (named skip without a binary;
the former `*_blocked_at_gzip_hierarchy` / `*_currently_rejected_*` and
`*_refused_by_name_*` tests were flipped to these assertions). Targeted verification only:
`cargo test -p icstudio-results` (with the helpers directory on PATH so
the external `fst2vcd` test runs rather than skips), `cargo clippy -p
icstudio-results`, `rustfmt --check` on `vcd.rs`. No workspace-wide test
run for this slice.

## Appendix: converter `-h` output (verbatim, invoked by absolute path)

```
$ vcd2fst -h
Usage: /private/var/folders/0x/c0gh1m0j0yxd01cvk4p6lxn40000gp/T/opencode/gtkwave-build/gtkwave/build/src/helpers/vcd2fst [OPTION]... [VCDFILE] [FSTFILE]

  -v FILE                    specify VCD input filename
  -f FILE                    specify FST output filename
  -4                         use lz4 algorithm for speed (default)
  -F                         use fastlz algorithm for speed
  -Z                         use zlib algorithm for size
  -c                         zlib compress entire file on close
  -p                         enable parallel mode
  -h                         display this help then exit

Note that VCDFILE and FSTFILE are optional provided the
--vcdname and --fstname options are specified.

Report bugs to <bybell@rocketmail.com>.

$ fst2vcd -h
Usage: /private/var/folders/0x/c0gh1m0j0yxd01cvk4p6lxn40000gp/T/opencode/gtkwave-build/gtkwave/build/src/helpers/fst2vcd [OPTION]... [FSTFILE]

  -f                         specify FST input filename
  -o                         specify output filename
  -e                         emit FST extensions to VCD
  -h                         display this help then exit

VCD is emitted to stdout if output filename is unspecified.

Report bugs to <bybell@rocketmail.com>.
```
