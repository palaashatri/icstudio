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

`generate.sh` in this directory (`vcd2fst -Z <src>.vcd <out>.fst` for both
fixtures). Generated 2026-12-13 (the header date string in the files reads
`Sun Dec 13 12:29:49 2026`). Reruns are byte-identical except that header
date string (rerun diff at bytes 216–220 only); sizes are stable.

| file | bytes | sha256 (committed bytes) |
|---|---|---|
| supported.vcd | 262 | — (source) |
| supported.fst | 569 | `7aa06f89f83af7ac84b253f4baeb0bb3ed19884c1d9d7c809485bea248cffe70` |
| string.vcd | 159 | — (source) |
| string.fst | 517 | `9ef9f8be5b597f516f5b9158d30e12af2d436a1b45b67e471cdd4d655091719d` |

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

## Type-code census (independent python parse of the .fst bytes)

Blocks are `u8` type + big-endian `u64` section length (counting the length
field). Hierarchy payloads were decompressed with gzip (`wbits=31`) —
see findings — and decoded as scope/var entries. Both files: header
start/finish match the VCD timestamps, timescale exponent −9 (1ns),
real-endianness test value stored big-endian.

- `supported.fst`: blocks HDR(0), VCDATA_DYN_ALIAS2(8), GEOM(3), HIER(4).
  Vars: `top.clk` type 16 (VCD_WIRE) len 1; `top.bus` type 16 len 4;
  `top.voltage` type 3 (VCD_REAL) hierarchy len 8. Geometry: `[1, 4, 0]`
  (0 = double marker for the real).
- `string.fst`: vars `top.label` type **21 (0x15, GEN_STRING)** len 0;
  `top.flag` type 16 len 1. Geometry count 2, stored bytes decode to
  `[0xFFFFFFFF→0, 1]` (zero-length marker for the string).

GTKWave's own `fst2vcd` on the committed `supported.fst` reproduces the
source values exactly (`b10x1`, `r-2.25`, `x`/`z` included), and on
`string.fst` emits `$var string 0 ! label` with `salpha`/`sbeta` —
the fixtures themselves are valid external FST.

## Findings (reader/writer interop, this slice made no reader/writer changes)

1. **Reader cannot yet read real GTKWave files — gzip hierarchy.**
   In non-fourpack mode libfst writes the hierarchy stream with `gzwrite`
   (gzip; verified: payload starts `1f 8b`, python `zlib.decompress(...,
   wbits=31)` succeeds, plain zlib fails with "incorrect header check"),
   while this reader's `fst_zlib` accepts only zlib. Both committed
   fixtures therefore fail the whole read at the hierarchy block, before
   any variable is examined. Actual errors from `read_fst`:
   `FST at byte offset 514: corrupt FST hierarchy block zlib stream at
   offset 514: corrupt deflate stream` (supported) and the same at
   offset 470 (string). The wording is misleading — the stream is valid
   gzip, not corrupt zlib. (`fst_gtkwave_*_blocked_at_gzip_hierarchy`
   tests encode this; flip to the exact expected values above once the
   reader accepts gzip hierarchy streams. Geometry and wave-chain
   streams in these files are zlib/raw via `compress2`, which the reader
   does accept, so hierarchy format is the only known blocker.)
2. **String (21) refusal message quality.** The reader's type-21 error
   (vcd.rs hierarchy parser) includes the type id, name, and signal:
   `unsupported FST variable type 21 (GEN_STRING) for signal '…' at offset
   …: string and sparse-array variables are not in the supported subset:
   GEN_STRING values are arbitrary-length strings, which a Waveform signal
   (f64 values only) cannot hold without loss, …`. That wording is
   well-formed but unreachable on real GTKWave files until finding 1 is
   fixed; it is currently covered only by synthetic hierarchy tests.
3. **Sparse array (19): expectation corrected.** `vcd2fst` *can* emit
   type 19: a scratch probe (not committed) VCD declaring
   `$var sparray 8 A sparse` converted cleanly — census shows type
   0x13 (19) len 8, geometry `[8, 1]`, and `fst2vcd` round-trips it with
   plain `b…` value changes. No sparse fixture is committed in this
   slice (the deliverable set is supported+string, and the type-19
   whole-read refusal is already covered synthetically); the probe used
   plain vector-style changes, and libfst documents sparray as a sparse
   array row-number port, whose semantics are not claimed validated here.
4. **Writer output is not yet readable by real `fst2vcd`.** Our
   `write_fst` emits a zlib hierarchy stream; libfst reads hierarchy via
   `gzread`. Observed with the real binary: a three-signal
   scalar/vector/real output aborts — `Triggered TALOS-2023-1791 security
   check, exiting.` (exit 134/SIGABRT, after emitting garbage `$var`
   lines) — and single-signal outputs exit 0 but with no `$var` lines at
   all (hierarchy not picked up; inference: the zlib-vs-gzip hierarchy
   mismatch above, with any further value-change trailer issues masked
   behind it). Encoded by `fst_write_output_currently_rejected_by_real_fst2vcd`,
   which runs the real binary when found via `ICSTUDIO_FST2VCD` or PATH
   and otherwise skips by name (CI has no GTKWave binary).

## Tests

In `vcd.rs` (`mod tests`, appended): `fst_gtkwave_supported_fixture_blocked_at_gzip_hierarchy`,
`fst_gtkwave_string_fixture_blocked_at_gzip_hierarchy`,
`fst_write_output_currently_rejected_by_real_fst2vcd` (named skip without
a binary). Targeted verification only:
`cargo test -p icstudio-results`, `cargo clippy -p icstudio-results`,
`rustfmt --check` on `vcd.rs`. No workspace-wide test run for this slice.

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
