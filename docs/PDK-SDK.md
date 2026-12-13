# ICStudio PDK and benchmark SDK

This is the developer guide to ICStudio's technology metadata, structural
device packages, PDK data packs, PCell ABI, and device-model package
selection. It documents what the code does today; ICStudio is pre-alpha and
the PDK layer is a structural foundation, not a qualified foundry PDK.

Source of truth:

- `rust/icstudio-pdk/src/{lib.rs, device.rs, pack.rs, qualification.rs}`
- `rust/icstudio-models/src/{package.rs, pcell.rs, device_pcell.rs}`
- `schemas/pdk-v1.txt` (the frozen metadata contract)
- `docs/CONSTITUTION.md` sections 3 (clean room) and 9 (PDKs)

All examples below were compiled and run against this workspace (Rust
1.100.1).

---

## 1. The data model

`icstudio-pdk` is deterministic technology metadata plus structural
primitive-device packages. It does not execute PCells, rule decks, or compact
models (`rust/icstudio-pdk/src/lib.rs` module docs).

```text
Technology ── layers: BTreeMap<"name\u{1f}purpose", Layer>
           └─ models: BTreeMap<name, ModelReference>

DevicePackage { name, technology, qualified, devices: BTreeMap<name, PrimitiveDevice> }

PrimitiveDevice { name, kind, terminals, model, parameters: BTreeMap<String, String> }
PrimitiveDeviceKind = Nmos | Pmos | Resistor | Capacitor | Diode
```

| Type | Invariants enforced by the code |
|---|---|
| `Technology` | Name is non-empty, at most 128 bytes, and has no control characters (spaces and non-ASCII are allowed); `dbu_per_micron` is 1..=`0xFFFF_FFFF`; layer-purpose pairs are unique; a GDS layer/datatype pair is assigned at most once; model names are unique; model paths are relative and cannot escape (`../`, absolute, control characters, empty) |
| `Layer` | `name` and `purpose` validated as identifiers; GDS layer/datatype are `u16` |
| `ModelReference` | `name` and `kind` validated; `relative_path` is a safe relative path |
| `PrimitiveDevice` | Name and model are identifiers; terminal count is 4 for MOSFETs (`d g s b` order is the SPICE order) and 2 for resistors, capacitors, diodes; terminals are unique and validated; parameter names and values are validated |
| `DevicePackage` | Package name validated; technology validates; device map keys equal device names |

`PrimitiveDeviceKind::terminal_count`, `is_mosfet`, `canonical_name`
(`"nmos"`, `"pmos"`, `"resistor"`, `"capacitor"`, `"diode"`) and
`from_canonical_name` are the stable vocabulary used in files and messages.

### Built-in structural scaffolds

`DevicePackage::sky130_style()` and `DevicePackage::gf180_style()` are
clean-room structural scaffolds (`rust/icstudio-pdk/src/device.rs`). They
declare `nmos`, `pmos`, `res`, and `cap` over a technology with:

| Layer | GDS |
|---|---|
| `metal1/drawing` | 68/20 (the only mapping taken from recorded ICStudio demo data) |
| `metal1/pin` | 68/16 |
| `diff/drawing` | 900/0 (synthetic placeholder) |
| `poly/drawing` | 901/0 (synthetic placeholder) |

They contain no foundry data and are **not qualified** against the real
Sky130 or GF180 open PDKs (`qualified = false`).

## 2. `PdkCodec`: the metadata file format

`PdkCodec::serialize` / `PdkCodec::deserialize` implement the frozen
`pdk-v1` contract (`schemas/pdk-v1.txt`). The format is UTF-8 text with LF
line endings, one TAB-separated record per line:

```text
ICSTUDIO_PDK<TAB>1
technology<TAB>NAME<TAB>DBU_PER_MICRON
layer<TAB>NAME<TAB>PURPOSE<TAB>GDS_LAYER<TAB>GDS_DATATYPE
model<TAB>NAME<TAB>KIND<TAB>SAFE_RELATIVE_PATH
```

- The header is exactly `ICSTUDIO_PDK` + TAB + `1`.
- The second line must be the `technology` record with exactly 3 fields.
- Every later non-empty line is a `layer` (5 fields) or `model` (4 fields).
- Inside a field, `\`, TAB, LF, and CR are escaped as `\\`, `\t`, `\n`, `\r`.
  An unknown escape or a trailing backslash is an error.
- The writer emits the technology record, then layers sorted by
  `NAME + U+001F + PURPOSE`, then models sorted by name. The reader accepts any
  order.
- The reader also tolerates CRLF and a final line without LF; the writer
  always emits LF.

The error strings are listed in `schemas/pdk-v1.txt` (for example
`unsupported PDK header '{header}'`, `layer-purpose '{layer}:{purpose}' already
exists`, `GDS mapping {layer}/{datatype} is already assigned`,
`model path '{path}' is not a safe relative path`).

## 3. Building a device package

```rust
use std::collections::BTreeMap;

use icstudio_pdk::{
    DevicePackage, Layer, ModelReference, PdkCodec, PdkPack, PdkPackRegistry, PrimitiveDevice,
    PrimitiveDeviceKind, Technology,
};

fn demo_package() -> Result<DevicePackage, icstudio_pdk::PdkError> {
    let mut technology = Technology::create("open_demo", 1000)?;
    technology.add_layer(Layer::new("metal1", "drawing", 68, 20))?;
    technology.add_layer(Layer::new("metal1", "pin", 68, 16))?;
    technology.add_layer(Layer::new("diff", "drawing", 900, 0))?;
    technology.add_layer(Layer::new("poly", "drawing", 901, 0))?;
    technology.add_model(ModelReference::new("nmos", "nmos", "models/nmos.spice"))?;

    let mut package = DevicePackage::create("open_demo", technology, false)?;

    let mut parameters = BTreeMap::new();
    parameters.insert("w".to_string(), "1u".to_string());
    parameters.insert("l".to_string(), "0.15u".to_string());
    package.add_device(PrimitiveDevice::new(
        "nmos",
        PrimitiveDeviceKind::Nmos,
        ["d", "g", "s", "b"].iter().map(|pin| pin.to_string()).collect(),
        "nmos",
        parameters,
    )?)?;
    Ok(package)
}

fn main() -> Result<(), icstudio_pdk::PdkError> {
    let package = demo_package()?;
    package.validate()?;

    // Technology metadata round trips through the line-oriented codec.
    let text = PdkCodec::serialize(package.technology())?;
    assert_eq!(&PdkCodec::deserialize(&text)?, package.technology());

    // Export the package as a pack, write it, read it back.
    let pack = PdkPack::from_device_package(&package)?;
    let root = std::path::Path::new("target/pdk-registry");
    let pack_root = root.join(&pack.name);
    if pack_root.exists() {
        std::fs::remove_dir_all(&pack_root).expect("clean previous pack");
    }
    PdkPack::save(&pack_root, &pack)?;
    assert_eq!(PdkPack::load(&pack_root)?, pack);

    // A registry discovers every pack directory under one root.
    let registry = PdkPackRegistry::discover(root)?;
    let opened = registry.open(&pack.name)?;
    assert_eq!(opened, pack);
    assert_eq!(opened.to_device_package()?, package);
    Ok(())
}
```

Running it writes this pack (actual output from the run):

```text
target/pdk-registry/open_demo/pdk.toml
target/pdk-registry/open_demo/technology.pdk
target/pdk-registry/open_demo/devices.pdk
target/pdk-registry/open_demo/models/nmos.spice
```

`technology.pdk`:

```text
ICSTUDIO_PDK	1
technology	open_demo	1000
layer	diff	drawing	900	0
layer	metal1	drawing	68	20
layer	metal1	pin	68	16
layer	poly	drawing	901	0
model	nmos	nmos	models/nmos.spice
```

`devices.pdk`:

```text
ICSTUDIO_PDK_DEVICES	1
device	nmos	nmos	nmos	4	d	g	s	b	2	l	0.15u	w	1u
```

`models/nmos.spice` (the deterministic model card):

```text
* ICStudio PDK model card (deterministic; no timestamps)
* model: nmos
* kind: nmos
```

`PdkPack::from_device_package` synthesizes a model card for every device model
the technology does not already declare, so `technology.pdk` above already
names `nmos` and no extra card would be synthesized for it.

## 4. PDK packs: save, load, registry

A `PdkPack` groups one `Technology` with primitive device definitions and model
card references. Packs are plain directories so open PDK data can be shipped as
separately versioned external data with its own notices, never vendored into
this MIT repository (`rust/icstudio-pdk/src/pack.rs` module docs).

### Layout

```text
<root>/
  pdk.toml            manifest: name, version, qualified flag, file hashes
  technology.pdk      PdkCodec text
  devices.pdk         line-oriented primitive device definitions
  models/<name>.spice model cards (one header pair per card)
```

The manifest is a strict TOML subset (this is the complete file from the
example run):

```toml
# ICStudio PDK pack manifest (deterministic; no timestamps)
format = "icstudio-pdk-pack"
format_version = 1
name = "open_demo"
version = "0.1.0"
qualified = false

[[file]]
path = "devices.pdk"
fnv1a64 = "a75c4ed8d9777ac5"

[[file]]
path = "models/nmos.spice"
fnv1a64 = "07e6f2dcffdf04f2"

[[file]]
path = "technology.pdk"
fnv1a64 = "9a1e07e4920328de"
```

(`version` is `env!("CARGO_PKG_VERSION")`, the `icstudio-pdk` crate version,
when the pack is created by `from_device_package`.)

### Behaviour

| API | Behaviour |
|---|---|
| `PdkPack::validate` | Re-checks pack name (not a path), version identifier, technology invariants, unique device names, unique model names and paths, non-overlapping model paths, reserved paths (`pdk.toml`, `technology.pdk`, `devices.pdk` and their subpaths), and that every device model is declared by the pack or the technology |
| `PdkPack::save(root, &pack)` | Validates, refuses an existing root, writes into a `<root>.staging-<pid>-<n>` directory and atomically renames it into place; manifest hashes are computed from the exact bytes written; on failure the staging directory is removed |
| `PdkPack::load(root)` | Rejects a symlinked manifest, parses the manifest strictly, validates every listed path, rejects missing files, hash mismatches, unlisted extra files, symlinks anywhere under the root, non-UTF-8 names, and unsupported entries; then parses technology/devices/model cards and re-validates the pack |
| `PdkPack::from_device_package(&package)` | Exports a `DevicePackage`; the `qualified` flag is copied |
| `PdkPack::to_device_package()` | Rebuilds the structural package; pack-level model cards outside the technology are not carried over |
| `PdkPackRegistry::discover(root)` | Loads every directory directly under `root`; ignores non-directories; an invalid pack or duplicate pack name is an error |
| `PdkPackRegistry::{names, len, is_empty, root_of, open}` | Sorted access; `open` re-verifies the pack from disk and checks its name |

Nothing embeds a timestamp, so identical packs produce identical bytes
(`identical_packs_produce_identical_bytes` in `pack.rs`).

### Device records

`devices.pdk` starts with `ICSTUDIO_PDK_DEVICES<TAB>1`, then one record per
device (fields escaped like `PdkCodec`):

```text
device NAME KIND MODEL TERMINAL_COUNT TERMINAL... PARAMETER_COUNT PARAMETER_NAME PARAMETER_VALUE...
```

Records are sorted by device name when written. Parsing rejects unknown
kinds, truncated records, trailing fields, duplicate parameters, duplicate
devices, and malformed counts.

### Model cards

A model card begins with two header lines carrying the reference identity;
following SPICE text is ignored by the reader:

```text
* model: nmos
* kind: nmos
```

Duplicate headers or missing headers are errors.

## 5. PCell ABI

The deterministic parametric-cell interface lives in
`rust/icstudio-models/src/pcell.rs`.

```rust
pub trait PcellAbi {
    fn name(&self) -> &str;
    fn evaluate(&self, parameters: &BTreeMap<String, String>)
        -> Result<Layout, PcellError>;
}
```

Implementations must be pure and deterministic: integer database-unit
geometry, identical output for identical parameters. `PcellError` names the
cell and, when relevant, the offending parameter
(`PcellError::missing`, `PcellError::invalid`).

### Keys and cache

- `PcellKey { name, parameters }` identifies one instance. `canonical_text()`
  is `pcell\t<escaped name>` followed by `escaped-key\tescaped-value` lines in
  sorted parameter order; `content_hash()` is the FNV-1a-64 of that text as 16
  lowercase hex digits.
- `PcellCache` stores layouts as `<root>/<name>/<hash>.gds` plus a
  timestamp-free `<hash>.meta` JSON record. Entries are written atomically
  (temporary file plus rename) and memoized in memory. A corrupt or mismatched
  entry is treated as a miss and regenerated; an invalid generated layout is an
  error and is never cached.
- `PcellCache::evaluate(&dyn PcellAbi, &parameters)` returns
  `(Layout, cached)`: on a hit the cell's `evaluate` is not called at all.

### Registry and built-in cells

`PcellRegistry::from_device_package(&package)` registers exactly four cells
(`capacitor`, `nmos`, `pmos`, `resistor`); duplicate registration is an error
and an unknown name reports the known names.

| Cell | Parameters |
|---|---|
| `nmos`, `pmos` | `w`, `l`, `fingers` (all required; `fingers` 1-64) |
| `resistor` | `w`, `l` required; `segments` optional (default 1, 1-64) |
| `capacitor` | `w`, `l` (both required) |

Lengths are decimal numbers with an optional unit suffix: `u` for micrometres
(the default) or `n` for nanometres (`0.15u`, `150n`, `2`). They are converted
exactly to integer database units with the package's `dbu_per_micron`; a value
that is not a whole number of database units (`0.0005u` at 1000 dbu/um) is
rejected rather than rounded. Counts are positive plain integers. Unknown
parameter names are rejected by name.

Layer numbers come from the package technology through
`PcellLayers::from_device_package`: `diff/drawing`, `poly/drawing`, and
`metal1/drawing` are required; the contact layer is `contact/drawing`, then
`licon/drawing`, `licon1/drawing`, then the documented `metal1/pin` fallback.
The clean-room scaffolds declare no contact layer, so they use the fallback.

### Example

```rust
use std::collections::BTreeMap;

use icstudio_models::{MosPcell, PcellCache};
use icstudio_pdk::DevicePackage;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let package = DevicePackage::sky130_style();
    let cell = MosPcell::nmos(&package)?;

    let mut cache = PcellCache::new("target/pcell-cache");
    let mut parameters = BTreeMap::new();
    parameters.insert("w".to_string(), "2u".to_string());
    parameters.insert("l".to_string(), "0.15u".to_string());
    parameters.insert("fingers".to_string(), "2".to_string());

    let (layout, cached) = cache.evaluate(&cell, &parameters)?;
    assert!(!cached);
    let (again, cached) = cache.evaluate(&cell, &parameters)?;
    assert!(cached);
    assert_eq!(layout, again);
    Ok(())
}
```

The MOSFET is drawn in one cell: `l` is the gate length (poly stripe width) and
`w` the channel width per finger; source/drain regions are `2l` wide; one
`min(l, w)` contact with a metal1 pad sits in every source/drain region and on
every poly finger. `pmos` has the same structural topology as `nmos` because
the clean-room packages declare no well or implant layer - polarity changes
only the cell name. `layout_digest(layout)` is the FNV-1a-64 of the canonical
GDSII encoding and is pinned by golden tests.

## 6. Model package selection

A `DeviceModelPackage` is the electrical counterpart of the structural device
package: it maps netlist model names (`nmos`, `pmos`, ...) to compact model
cards the native SPICE engine evaluates (`rust/icstudio-models/src/package.rs`).

```text
DeviceModelPackage { name, qualified, models: BTreeMap<String, DeviceModel> }
DeviceModel = Level1(MosfetModel) | Bsim4(Bsim4Subset)
```

- `DeviceModelPackage::new(name, qualified, vec![(name, card)])` rejects an
  empty package name, an empty model set, empty model names, and duplicates.
- `open_demo_level1()` declares `nmos` and `pmos` Level-1 cards.
- `open_demo_bsim4()` declares only `nmos` (the BSIM4 subset is n-channel
  only); a `pmos` instance is rejected by name rather than silently evaluated
  with the wrong polarity. Both demo packages are `qualified = false`.

The two namespaces are selected separately:

| Surface | Argument | Values | Default |
|---|---|---|---|
| MCP `simulate` | `package` (structural device package) | `sky130_style`, `gf180_style` | `sky130_style` |
| MCP `simulate` | `modelPackage` (compact model package) | `open_demo_level1`, `open_demo_bsim4` | `open_demo_level1` |

The Rust lookup functions are `icstudio_spice::device_package(name)` and
`icstudio_spice::device_model_package(name)`; an unknown name is `-32602` at
the MCP surface.

### Installing model packages

`PackageManager` (`pcell.rs`) installs a `DeviceModelPackage` as a
deterministic directory tree under a root:

```text
<root>/<package>/
  models/001-<name>.model ...   one text file per card, sorted by model name
  package.info                 name, qualified flag, model count
  manifest.json                every file with FNV-1a-64 hash and byte length
```

Installation stages the whole tree in `.staging-<pid>` and renames it into
place (the previous tree is moved aside and restored on failure). Nothing in
the content depends on time, the root path, or directory iteration order, so
two roots hold byte-identical installs. `verify(&manifest)` checks the stored
manifest, the exact file set, and every file's length and hash; `list()`
returns every installed manifest sorted by package name.

## 7. Clean-room and provenance rules

These are repository policy, not just documentation
(`docs/CONSTITUTION.md` section 3; `AGENTS.md` rule 1):

- Allowed inputs: public standards and specs, peer-reviewed papers and books,
  open-source implementations under compatible licences, open PDKs and openly
  licensed models, public benchmark suites, independently created fixtures,
  analytic and manufactured solutions, and black-box comparison against tools
  that legally permit it.
- Prohibited: proprietary source, decompiled binaries, leaked decks/PDKs/
  models/docs, NDA material, and proprietary test suites.
- Compatibility work follows the specification-agent / implementation-agent /
  independent-validation procedure and records a `clean_room` section in the
  work-package manifest.
- Project-owned code is MIT. Third-party PDK data keeps its own licence and
  notices, which is why packs are external data (`pack.rs` module docs).
- The PDK metadata format is explicitly scoped to technology identity, units,
  layer mapping, and relative model references; it is *not* a channel for
  proprietary PDK content (`schemas/pdk-v1.txt`).
- The built-in packages and the qualification corpus use placeholder layer
  mappings and generic ICStudio decks; they are not real Sky130/GF180 data.
  A PDK is "qualified" only when its published qualification suite passes
  schematic, simulation, layout, DRC, LVS, extraction, and post-layout tests
  (constitution section 9.3) - nothing in this repository is there yet.

## 8. Current limits

- `DevicePackage` and `PdkPack` carry structural metadata only: no executable
  PCells, rule decks, compact-model evaluation, display rules, connectivity,
  symbols, or corners (the PCell ABI and model packages are separate crates).
- Built-in packages and packs are unqualified (`qualified = false`); no real
  open-PDK data ships here.
- The PDK pack manifest is a strict TOML subset, not a full TOML parser.
- `to_device_package` cannot carry pack-level model cards that are not part of
  the technology.
- MCP exposes PDK pack loading: `pdk.importSymbols` imports a pack's device
  symbols (dispatch `rust/icstudio-mcp/src/lib.rs:870`), the nine
  `technology.*` tools (`technology.list`/`show`/`import`/`export`/
  `update`/`attached`/`attach`/`detach`/`canonicalize`, dispatch
  `lib.rs:861-869`) manage stored technologies, and `simulate` (likewise
  the experiment tools) accepts `devicePackage` with a project-relative
  `pdkRegistry` naming an external pack (`rust/icstudio-mcp/src/tools.rs`,
  `devicePackage`/`pdkRegistry` handling). Without `devicePackage`, the MCP
  `package`/`modelPackage` arguments still select the built-in structural
  and model packages only.
