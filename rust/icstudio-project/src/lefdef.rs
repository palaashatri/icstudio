//! Bounded LEF/DEF import subset (issue #39 interoperability slice).
//!
//! Clean-room implementation from the public LEF/DEF language-reference
//! concepts: text statements, `#` comments, quoted header strings, and the
//! statements listed below. This module reads text into the native layout
//! model and writes that model back in the same bounded subset
//! ([`write_lef`]/[`write_def`]).
//!
//! # LEF subset accepted
//!
//! - Header: `VERSION x`, `BUSBITCHARS "[]"`, `DIVIDERCHAR "/"` (a missing
//!   `;` after these single-value statements is tolerated).
//! - `UNITS DATABASE MICRONS n ; ... END UNITS`. Other unit categories inside
//!   `UNITS` (for example `CAPACITANCE`, `TIME`) are skipped to their `;`.
//! - Top-level `SITE name ... END name` and
//!   `PROPERTYDEFINITIONS ... END PROPERTYDEFINITIONS` blocks are consumed
//!   to their matching `END` and record-skipped (censused as `"SITE"` and
//!   `"PROPERTYDEFINITIONS"` respectively, with no model retention in this
//!   slice), and `VIARULE name GENERATE ... END name` blocks are parsed
//!   into the retained [`LefViaRule`] model (see below). `END SITE` /
//!   `END VIARULE` are accepted as terminator aliases for `END name`,
//!   mirroring `VIA`/`MACRO`. A mismatched `END` inside one of these
//!   blocks is a named refusal.
//! - `VIARULE name GENERATE` blocks: `LAYER <layer> ;` statements each
//!   followed by `ENCLOSURE <across> <along> ;` (an enclosing layer) or
//!   `RECT <x1> <y1> <x2> <y2> ;` (the single cut layer of the rule), plus
//!   one optional `SPACING <x> BY <y> ;` for the cut layer. This is the
//!   exact shape of every `VIARULE` in the measured Sky130 tech LEFs
//!   (25 per file, all `GENERATE`, enclosing `LAYER`/`ENCLOSURE` pairs
//!   first, then the cut `LAYER`/`RECT`, then `SPACING ... BY ...`; see
//!   the harness README in `.project/validation/lef-sky130-attach/`).
//!   A `VIARULE` without `GENERATE` (the explicit-rect form) occurs zero
//!   times in those files and is a named refusal — never a silent drop —
//!   as are `RECT`s on more than one layer, a `SPACING` without `BY`,
//!   and any other statement inside the block (for example `WIDTH`).
//! - `LAYER name TYPE ROUTING|CUT|MASTERSLICE|OVERLAP ; WIDTH|MINWIDTH|
//!   SPACING|PITCH|DIRECTION|RESISTANCE RPERSQ|CAPACITANCE CPERSQDIST|
//!   MINENCLOSEDAREA|ENCLOSURE BELOW x y|ENCLOSURE ABOVE x y x ; END name`,
//!   plus `SPACINGTABLE PARALLELRUNLENGTH len (WIDTH w s)+
//!   (PARALLELRUNLENGTH len (WIDTH w s)+)* ;` retained as a
//!   [`LefSpacingTable`]. Extra tokens on a known statement (for example a
//!   second `PITCH` value or spacing modifiers such as `ENDOFLINE ...`) are
//!   skipped to the `;`.
//!   `WIDTH`/`MINWIDTH`/`SPACING`/`PITCH` are stored in micrometres exactly
//!   as written. `OVERLAP` layers are retained in the model (like
//!   `MASTERSLICE`) but excluded before layer indexing everywhere a
//!   `(i + 1, i)` numbering is formed, so existing numbering is unchanged
//!   (see the conversion section below). Repeated `MINENCLOSEDAREA`
//!   statements with an identical value are tolerated (the Sky130 hvl tech
//!   LEF repeats it verbatim); a repeated statement with a different value
//!   is a named refusal.
//! - `VIA name [DEFAULT] ... LAYER a ; RECT x1 y1 x2 y2 ; ... END name`
//!   plus an optional `RESISTANCE x ;`. The optional `DEFAULT` token after
//!   the via name is retained ([`LefVia::is_default`]) and re-emitted.
//!   Rect coordinates are micrometres. `END VIA`
//!   is also accepted as a terminator (a lenient alias for `END name`).
//! - `MACRO name CLASS ... SIZE w BY h ; ORIGIN x y ; SITE name ; PIN ...
//!   END pin OBS ... END END name`: a bare `END` closes `OBS` (and a pin
//!   `PORT`), then `END name` closes the macro. `END MACRO` is also accepted
//!   as a terminator alias. `SYMMETRY ... ;` inside a macro is skipped: it
//!   constrains placement flipping, not the extracted OBS geometry.
//! - `PIN name DIRECTION ... ; USE ... ; SHAPE ... ;
//!   ANTENNA<kind> area [ layer ] ; PORT LAYER name ; RECT|POLYGON ...
//!   END END name` inside a macro is retained in [`LefPin`]: `DIRECTION`/
//!   `USE`/`SHAPE` values as written, every `ANTENNA*` statement as a raw
//!   `(kind, area, optional layer)` entry (no antenna rule is evaluated by
//!   this subset), and each `PORT`'s shapes in file order. A pin with no
//!   `PORT` is retained with empty ports. `RECT`/`POLYGON` shape coordinates
//!   are micrometres as written; `POLYGON` must carry at least three points.
//!   Duplicate pin names within one macro are refused.
//! - `POLYGON x1 y1 x2 y2 ... ;` inside macro `OBS` (at least three points)
//!   is retained alongside the `OBS` rectangles in
//!   [`LefMacro::obs_polygons`]; rectangle and polygon order interleave only
//!   within each kind (the writer emits an `OBS` block's rects first, then
//!   its polygons, and both re-parse to the same model).
//! - `FOREIGN name [ pt [ orient ] ] ;` inside a macro is accepted only in
//!   its default form (no point/orientation, or point `(0, 0)` with
//!   orientation `N` — the LEF defaults) and is then skipped and recorded
//!   in [`LefLibrary::skipped`]. In that form it carries only the foreign
//!   (abstract-view) cell name, which this subset never resolves: macro
//!   OBS geometry is stored exactly as written in macro coordinates, so
//!   dropping a default FOREIGN cannot change the geometry or connectivity
//!   of the parsed subset. A non-default point or orientation is a named
//!   refusal (see below), never a silent drop.
//! - Layer references in `VIA` rects and macro `OBS` rects are validated
//!   after the whole file is read, so forward references are accepted;
//!   unknown layers are line-numbered errors naming the layer and section.
//!   The validation is deferred only by
//!   [`LefLibrary::parse_without_layer_validation`] (and its free-function
//!   twin [`parse_lef_without_layer_validation`]), which exists solely so a
//!   macro-only LEF — declaring no layers of its own — can be parsed and then
//!   tech-seeded by [`LefLibrary::merge_tech`]; a library parsed that way
//!   must be validated by [`write_lef`] (as `TechnologyStore::save_new` /
//!   `save_at` do) before it is trusted, and the writer refuses any layer
//!   the merge did not supply by name.
//! - Tech-seeded merge: [`LefLibrary::merge_tech`] merges an already-parsed
//!   technology library (layers/vias) into an already-parsed macro library
//!   (the receiver), yielding tech layers/vias first (in technology file
//!   order) followed by any the macro file declared itself, plus the macro
//!   file's macros. It is a merge of parsed libraries, never a text
//!   concatenation (concatenating two LEF texts breaks at the first file's
//!   `END LIBRARY`). A layer or via name declared in both files, differing
//!   declared `DATABASE MICRONS` values, differing non-default
//!   `BUSBITCHARS`/`DIVIDERCHAR` values, and a technology library that itself
//!   declares macros are named refusals; see the method for the exact rules.
//!
//! # DEF subset accepted
//!
//! - Header: `VERSION`, `DIVIDERCHAR`, `BUSBITCHARS` (parsed and discarded;
//!   [`DefDesign`] has no fields for them), `DESIGN name ;`,
//!   `UNITS DISTANCE MICRONS n ;`.
//! - `DIEAREA ( x y ) ( x y ) ;`. More than two points are accepted and the
//!   bounding box is stored (die areas are rectangular in this subset).
//! - `COMPONENTS n ; - name macro + PLACED|FIXED|COVER ( x y ) orient ;
//!   ... END COMPONENTS`. `UNPLACED` components get origin `(0, 0)` and
//!   orientation `N`. Other `+` attributes (`SOURCE`, `WEIGHT`, ...) are
//!   skipped to the next `+` or `;` and are not retained.
//! - `NETS n ; - name ( comp pin ) ... + ROUTED layer ( x y ) ... ;
//!   ... END NETS`. Other `+` attributes are skipped the same way.
//!   Routing tokens are classified by the segment state machine documented on
//!   [`parse_def`]: segment-initial identifiers are layers, identifiers after
//!   a point are vias, and an identifier after a via point is the next layer.
//!   `NEW` segment separators are tolerated; `TAPER`, `STYLE`, `RECT`,
//!   `VIRTUAL`, `PROPERTY` and `*` routing points are rejected by name.
//! - Declared `COMPONENTS`/`NETS` counts are checked against the number of
//!   entries actually read.
//! - `END DESIGN` terminates the design; a missing `END DESIGN` is an error.
//!   Names are single whitespace-delimited tokens (hierarchical `/` and bus
//!   `[...]` characters included); backslash-escaped names are not supported.
//!
//! # Rejected, with named line-numbered errors
//!
//! Policy: unknown statements *inside* the required sections (`LAYER`,
//! `VIA`, macro `OBS`, `COMPONENTS`, `NETS` routing) and unsupported
//! top-level sections are errors naming the construct, never silent drops
//! of geometry. Tolerance is *enumerated only*: the harmless statements
//! named above (header singletons `MANUFACTURINGGRID`, `USEMINSPACING`,
//! `CLEARANCEMEASURE`, `NAMESCASESENSITIVE`, `NOWIREEXTENSIONATPIN`,
//! `DIELECTRIC`, `MINFEATURE` in LEF; `NAMESCASESENSITIVE` in DEF;
//! non-`DATABASE` `UNITS` categories; macro `SYMMETRY`; default-form macro
//! `FOREIGN`; the top-level `SITE`/`PROPERTYDEFINITIONS` blocks
//! consumed to their matching `END`; the enumerated `LAYER` statements
//! `OFFSET`, `THICKNESS`, `EDGECAPACITANCE`, `AREA`, `DCCURRENTDENSITY`,
//! `ACCURRENTDENSITY`, `MAXIMUMDENSITY`, `DENSITYCHECKWINDOW`,
//! `DENSITYCHECKSTEP`, `PROPERTY` and layer-level `ANTENNA*` (each kind
//! censused separately, for example `ANTENNAMODEL` versus
//! `ANTENNADIFFAREARATIO`); and skipped `+` metadata attributes in DEF
//! entries) are ignored and censused. Unknown statements in a `LAYER`
//! body *stay* named errors — the enumerated-skip set above is the whole
//! reversal, there is no catch-all skip inside `LAYER` (nor in `VIA`,
//! macro `OBS`, `COMPONENTS` or `NETS` routing). Retained `LAYER`
//! statements are, besides the original `WIDTH`/`SPACING`/`PITCH`/
//! `DIRECTION`/`RESISTANCE RPERSQ`/`CAPACITANCE CPERSQDIST` (the
//! `CPERSQDIST` form is the layer form the parser already retained, so it
//! stays retained rather than being reclassified as a skip),
//! `MINWIDTH`, `SPACINGTABLE`, `MINENCLOSEDAREA` and `ENCLOSURE
//! BELOW`/`ABOVE`. Every skipped LEF statement kind is recorded
//! (uppercased, one entry per occurrence, in file order) in
//! [`LefLibrary::skipped`]; see that field for why the census is excluded
//! from equality and is not re-emitted by [`write_lef`].
//!
//! Rejected LEF constructs therefore include (among others):
//! `NONDEFAULTRULE` top-level sections, extension blocks, `VIA` inside a
//! macro `OBS` or pin `PORT`, non-`ANTENNA*` pin statements this subset
//! does not model (for example `MUSTJOIN`, `TAPERRULE`, `PROPERTY`),
//! malformed or fewer-than-three-point `POLYGON`s, and any other unknown
//! statement in a pin `PORT`,
//! non-default macro `FOREIGN` (a non-zero point or non-`N` orientation is
//! the macro-to-foreign-cell placement correspondence — geometry-affecting
//! for any consumer that resolves the foreign cell — and this subset does
//! not model it), `PROPERTY` statements in `VIA`/`MACRO` (in `LAYER` a
//! `PROPERTY` is enumerated-skip, above), layer types other than
//! `ROUTING`/`CUT`/`MASTERSLICE`/`OVERLAP`, a bare (non-`BELOW`/`ABOVE`)
//! `ENCLOSURE` in a `LAYER`, malformed `SPACINGTABLE`s, a non-`GENERATE`
//! `VIARULE`, and any other unknown statement in a
//! `LAYER`/`VIA`/`VIARULE`/`MACRO` body.
//!
//! Rejected DEF constructs therefore include (among others): `TRACKS`,
//! `GCELLGRID`, `ROWS`, `PINS`, `SPECIALNETS`, `VIAS`, `GROUPS`, `REGIONS`,
//! `BLOCKAGES`, `FILLS`, `PROPERTYDEFINITIONS`, `NONDEFAULTRULES`, `STYLES`,
//! extension blocks, and any other unsupported top-level statement.
//!
//! # Coordinate units and defaults
//!
//! LEF distances (`WIDTH`, macro `SIZE`/`ORIGIN`/`OBS` rects, via rects) are
//! micrometres as written. DEF coordinates are integer database units (DBU).
//! Conversion scales LEF micrometres by the DEF DBU-per-micron (falling back
//! to the LEF value, then to [`DEFAULT_DBU_PER_MICRON`]) and rounds to the
//! nearest DBU. When `UNITS` is absent both parsers default to 1000
//! DBU/micron; `BUSBITCHARS` defaults to `"[]"` and `DIVIDERCHAR` to `"/"`.
//!
//! # Orientation mapping
//!
//! DEF orientation codes map to the eight [`Transform`] variants following
//! the public LEF/DEF-to-OpenAccess table (`MX90`/`MY90` below are the
//! `MXR90`/`MYR90` variants of this crate):
//!
//! | DEF | Transform |
//! |-----|-----------|
//! | N   | R0        |
//! | W   | R90       |
//! | S   | R180      |
//! | E   | R270      |
//! | FN  | MY        |
//! | FS  | MX        |
//! | FW  | MXR90     |
//! | FE  | MYR90     |
//!
//! # Writers
//!
//! [`write_lef`] emits exactly the subset [`parse_lef`] accepts: `VERSION`
//! (only when `Some`), quoted `BUSBITCHARS`/`DIVIDERCHAR`, `UNITS DATABASE
//! MICRONS`, each `LAYER` (`TYPE` plus `WIDTH`/`MINWIDTH`/`SPACING`/
//! `SPACINGTABLE`/`PITCH`/`DIRECTION`/`MINENCLOSEDAREA`/`ENCLOSURE BELOW`/
//! `ENCLOSURE ABOVE`/`RESISTANCE RPERSQ`/`CAPACITANCE CPERSQDIST` only when
//! present, in that order — the pre-existing statements keep their relative
//! order, so a layer without the new fields emits byte-identically to
//! before; a `SPACINGTABLE` is emitted on one line as its
//! `PARALLELRUNLENGTH`/`WIDTH` rows and re-parses to the same table), each
//! `VIA` (`DEFAULT` after the name only when [`LefVia::is_default`], then
//! `LAYER`/`RECT` groups in stored order, preceded by a restated
//! `LAYER` whenever the rect layer changes, plus `RESISTANCE` when present),
//! each `VIARULE` (`GENERATE` always — a hand-built rule without it is
//! refused because the parser would not re-read it; then each enclosure
//! as a `LAYER`/`ENCLOSURE` pair in stored order, then the cut
//! `LAYER`/`RECT` group when both are present, then `SPACING ... BY ...`
//! when present — this canonical order is documented here, so writer
//! output may reorder enclosure and cut groups relative to a source
//! file that interleaved them, while re-parsing to the same model),
//! each `MACRO` (`CLASS`/`SIZE`/`SITE` only when present, `ORIGIN` always —
//! an undeclared origin defaults to `(0, 0)` when parsed, so it cannot be
//! distinguished from a declared `(0, 0)` — then each `PIN` when present
//! (`DIRECTION`/`USE`/`SHAPE`/`ANTENNA*` only when present, each `PORT` with
//! `LAYER` restated whenever the shape layer changes), and an `OBS` block
//! only when the macro has rects or polygons), and `END LIBRARY`. A pins-less,
//! polygons-less macro therefore serializes byte-identically to before the
//! pin/polygon widening.
//!
//! [`write_def`] emits exactly the subset [`parse_def`] accepts: `DESIGN`,
//! `UNITS DISTANCE MICRONS`, `DIEAREA ( min ) ( max )`, `COMPONENTS` (every
//! component as `+ PLACED ( x y ) orient`, inverting the orientation table
//! above; the model retains no `PLACED`/`FIXED`/`COVER` status, and an
//! `UNPLACED` component parses to origin `(0, 0)`/`N`, which `PLACED`
//! reproduces), `NETS` (connections exactly as stored, plus `+ ROUTED`
//! routing only when the net has routing points), and `END DESIGN`.
//! Routing is emitted in the grammar [`parse_def`] accepts, mirroring its
//! segment state machine: a layer token starts a segment (`NEW` is emitted
//! first when the previous parser state would otherwise read the layer as a
//! via name, and the current layer is restated when a via-bearing point
//! follows a via-bearing point on the same layer), a via token precedes the
//! point it attaches to, and each point is `( x y )`. Routing layer/via
//! tokens equal (case-insensitively) to `NEW`, `TAPER`, `STYLE`, `RECT`,
//! `VIRTUAL` or `PROPERTY`, or equal to `*`, `+` or `;`, are rejected because
//! the parser would not read them back as layer/via tokens.
//!
//! Skipped statements are a documented transform loss on canonicalize:
//! [`write_lef`] never emits a skipped statement (in particular a skipped
//! default-form macro `FOREIGN` is dropped), so a re-parsed canonical
//! library has an empty [`LefLibrary::skipped`] census and still compares
//! equal to the original model (the census is excluded from equality).
//!
//! Both writers render collections in stored order (no sorting), so output
//! is deterministic for a given model. Floating-point values use Rust's
//! `Debug` formatting for `f64`, the shortest representation that
//! round-trips to the identical value. Names and other single-token values
//! containing whitespace or control characters — or characters that would
//! split the token in the lexer (`(`, `)`, `;`, `,`, `#`, `"`), empty
//! tokens, and bare or non-digit-signed `+`/`-` tokens — are rejected with a
//! named [`LefDefError`], as are values the parser itself rejects on
//! re-read: non-positive DBU-per-micron, negative `WIDTH`/`MINWIDTH`/
//! `SPACING`/`PITCH`/`MINENCLOSEDAREA`/`ENCLOSURE` values, `SPACINGTABLE`
//! run lengths/widths/spacings, or layer or via
//! `RESISTANCE`/`CAPACITANCE` in LEF, an empty `SPACINGTABLE` (no rows, or
//! a row with no `WIDTH` pair), a `VIARULE` without `GENERATE` or with a
//! cut layer but no rects (or rects but no cut layer), `VIARULE`
//! `ENCLOSURE`/`SPACING` values, non-finite numbers,
//! duplicate layer/via/viarule/macro/component/net names, `VIA`/`VIARULE`/`OBS` layers not
//! declared in the library, an inverted DEF die area, and `END` as a LEF
//! section name. A model those checks accept re-parses to an equal model.
//!
//! # Conversion
//!
//! [`LefLibrary::to_technology`] builds a local [`Technology`] view. The
//! `icstudio-pdk` crate owns the canonical PDK `Technology` type, but it
//! depends on this crate, so this crate cannot import it without a cycle;
//! the local type mirrors its layer-purpose/GDS shape, including the
//! optional routing-attribute fields (`preferred_direction`,
//! `width_um`, `spacing_um`, `pitch_um`) now present on both
//! [`TechnologyLayer`] and `icstudio_pdk::Layer`. Routing layers get
//! purpose `"drawing"` and cut layers `"cut"`; `MASTERSLICE` and
//! `OVERLAP` layers are excluded (before indexing, so numbering of the
//! remaining layers is unchanged by either). Included layers are numbered
//! in LEF file order: the first
//! included layer gets `gds_layer = 1`, the next `2`, and so on, with
//! `gds_datatype` equal to the zero-based position in that order. Each
//! included layer's routing attributes are copied from the parsed LEF
//! layer exactly as retained by the parser — `DIRECTION` as written
//! (including `ANY` or other tokens; only the router-direction helpers
//! below map `HORIZONTAL`/`VERTICAL` and drop the rest), `WIDTH` and
//! `SPACING` micrometres, and the first `PITCH` value in micrometres —
//! with `None` wherever the source declared no such statement. The
//! canonical `icstudio-pdk` side gains the same fields (populated
//! from this view by its `from_lef_technology` bridge), and those
//! canonical fields are now consumed for router stack attributes
//! by the CLI `layout route` refinement -- placed in the CLI crate
//! because `icstudio-pdk` depends on this crate, so this crate
//! cannot import the canonical type, while the CLI depends on
//! both. Precedence there is: attached-LEF refinement first (this
//! [`LefLibrary`] read directly through
//! `preferred_directions_for_stack`/`widths_for_stack`/
//! `clearances_for_stack` via `TechnologyStore`-opened LEF,
//! byte-identical to before, CUT-derived via sizes included),
//! then attached-canonical refinement (directions/widths/
//! clearances from the canonical technology, via sizes left
//! synthesized because the canonical type carries no CUT
//! geometry, `pitch_um` unconsumed on either path -- the router
//! consumes no pitch), then the legacy synthesized stack. MCP and
//! GUI route parity on the canonical fields remains a follow-up
//! non-consumer; the GUI LSW already consumes layer purposes from
//! this local mirror view, unchanged.
//!
//! An attached technology can also refine an existing router stack without
//! replacing it: [`LefLibrary::preferred_directions_for_stack`],
//! [`LefLibrary::via_sizes_for_stack`],
//! [`LefLibrary::widths_for_stack`] and
//! [`LefLibrary::clearances_for_stack`] map each stack `(gds_layer,
//! gds_datatype)` pair to a LEF layer by the same included-order numbering
//! (MASTERSLICE and OVERLAP layers excluded before indexing), requiring an
//! exact pair
//! match. Results are aligned with the stack (directions, widths and
//! clearances) and with its adjacent `windows(2)` pairs (via sizes), with
//! `None` wherever no LEF evidence applies so the surface keeps its
//! synthesized value. Direction evidence is only routed `DIRECTION
//! HORIZONTAL`/`VERTICAL` (case-insensitive; absent, `ANY` and other tokens
//! yield `None`) and is a soft preference only — the router penalizes moving
//! against it, it does not forbid such moves. Via evidence is the first
//! qualifying `VIA` in file order: one with a rect on each endpoint layer
//! and a rect on a `CUT` layer, sized by the largest scaled `CUT`-rect
//! extent. Width and clearance evidence is the routed layer's LEF `WIDTH`
//! resp. `SPACING` minimum, scaled to DBU by a caller-supplied
//! `dbu_per_micron` (see those methods for the minima assertion this
//! entails); grid and via cost are still NOT derived from LEF for the
//! router, and surfaces keep those as they synthesize them today. The
//! explicit, opt-in [`LefLibrary::drc_deck_text`] base-rule generator
//! documented below remains separate and does not feed the router helpers.
//! The exact-pair mapping reduces
//! mislabelling but cannot eliminate it: a coincidental
//! foreign-layout pair such as `(1, 0)` can match a LEF layer it does not
//! denote, so these overrides are truthful only under DEF-import provenance
//! (the layout's numbering came from this LEF) or an asserted LEF-order
//! numbering — see the method documentation.
//!
//! [`DefDesign::to_layout`] creates one [`LayoutCell`] per LEF macro holding
//! its OBS rectangles and OBS polygons (as [`Geometry::Polygon`]; pin port
//! shapes are retained in the LEF model and re-emitted by [`write_lef`] but
//! are not emitted here — the layout model has no pin tag, so emitting them
//! as ordinary shapes would conflate connectivity geometry with obstacles),
//! a top cell named after the DEF design holding the
//! component instances and the routed-net [`Geometry::Path`] shapes, and
//! validates the result with [`Layout::validate`]. Route widths come from
//! the LEF layer `WIDTH` scaled to DBU, or [`DEFAULT_ROUTE_WIDTH_DBU`] when
//! the layer declares no width. Via names in routing are validated against
//! the LEF vias but via geometry is not emitted as shapes in this bounded
//! conversion. The die area is retained on [`DefDesign`] and is not emitted
//! as a shape (the layout model has no die-boundary layer in this subset).
//! Unknown macros, layers and vias are errors naming them.
//!
//! The reverse mapping is [`DefDesign::from_layout`]: the layout is
//! validated, the design name is the layout name, and `dbu_per_micron` must
//! be the exact integer number of DBU per micrometre (see that method for
//! the `f64` rounding rule). Components are the instances of the top cell
//! only, so nested instances below the top cell are not emitted; nets are
//! empty because layouts carry no connectivity. The die area is the
//! flattened bounds of the shapes reachable from the top cell, with
//! instance transforms applied recursively, or `(0, 0)-(0, 0)` when no
//! reachable shape contributes a bound.
//!
//! # Generated DRC deck (partial, opt-in)
//!
//! [`LefLibrary::drc_deck_text`] is a pure generator for a *partial* base
//! deck, recorded here as an integrator decision: LEF `WIDTH`/`MINWIDTH`
//! and `SPACING` are treated as minima (public LEF semantics) for
//! GENERATED BASE rules only — `ROUTING` and `CUT` layers, `min_width`
//! from `MINWIDTH` when present else `WIDTH` (one `min_width` per layer;
//! see the generator documentation), same-layer `min_spacing` from
//! `SPACING`, named `<layer>.WIDTH` / `<layer>.SPACE`, and `min_area`
//! from `MINENCLOSEDAREA`, named `<layer>.MINAREA`. CUT layers emit
//! the same width/spacing conventions, plus enclosure rules (below).
//! A `ROUTING` layer with a `SPACINGTABLE` but no plain `SPACING`
//! instead emits one `spacing_table` rule per table cell, named
//! `<layer>.SPACE_TABLE.<row>.<col>` (see below). Layer numbers
//! reuse the [`LefLibrary::to_technology`] included order (MASTERSLICE
//! and OVERLAP layers excluded before indexing; CUT layers counted in
//! the index and emitting like routing layers): a routing or cut layer
//! at included index `i` is emitted as `(i + 1, i)` and only when at
//! least one of its rules survives or it participates in a surviving
//! enclosure rule.
//!
//! Enclosure generation (the engine's `enclosure` kind is isotropic —
//! one margin applied on all sides, rule fields in deck order
//! `(enclosing, enclosed)`) collapses every `VIARULE ... GENERATE`
//! variant naming the same `(enclosing layer, cut layer)` pair to that
//! pair's single margin: the minimum, in micrometres, over all variants
//! and both axes of each variant's anisotropic `ENCLOSURE <ex> <ey>`
//! for that enclosing layer, scaled once to DBU. Soundness and its
//! exact limit: any geometry satisfying one variant's anisotropic
//! enclosure (x-margin >= its `ex`, y-margin >= its `ey`) also satisfies
//! this isotropic minimum on every side, so the collapsed rule never
//! flags geometry compliant with at least one variant; it is
//! incomplete, because a variant requiring more on one axis than the
//! cross-variant minimum (for example `ex = 0.085` where another
//! variant's `ey = 0.055` sets the pair minimum 55 DBU at 1000 DBU/um)
//! can be violated on that axis between the minimum and the variant
//! value without the generated rule flagging it. A collapsed margin of
//! zero (or scaling to zero) emits no rule. Only pairs whose enclosing
//! layer is `ROUTING` and whose enclosed layer is `CUT` generate.
//! CUT-layer `ENCLOSURE BELOW`/`ABOVE` values join the same collapse
//! (minimum of their two axes, then the pair minimum with any
//! `VIARULE` candidates) under one deterministic adjacency inference:
//! `BELOW` names the previous *included* layer in file order and
//! `ABOVE` the next included layer, each generated only when that
//! neighbour exists and is `ROUTING`. This assumes included file order
//! is stack order — true of the measured Sky130 tech LEF, where every
//! such pair is independently corroborated by a `VIARULE` variant
//! naming the same enclosing/cut pair with the same axis minimum —
//! and carries the same numbering-provenance caveat as the deck pairs
//! themselves (see below); where the neighbour is absent or not
//! routing, that side generates nothing (retention only). Rules are
//! named `<cut>.ENC_<enclosing>` and emitted after all per-layer
//! width/spacing rules, ordered by (enclosed, enclosing) included
//! index; with no surviving enclosure rule (and no `VIARULE`-sourced
//! cut spacing) the emitted deck is byte-identical to before this
//! generation existed.
//!
//! This deck is partial by construction and is never complete signoff:
//! there is no cross-layer spacing beyond enclosure, and no
//! conditional/contextual spacing (for example end-of-line or
//! parallel-run conditions). A `ROUTING` layer with a `SPACINGTABLE` but
//! no plain `SPACING` emits the full table as one `spacing_table` rule
//! per cell — `<layer>.SPACE_TABLE.<row>.<col>` in file order of rows
//! and of each row's `(width, spacing)` pairs, fields
//! `(layer, layer, run_length, width, spacing)` with each field scaled
//! linearly to DBU like a plain `SPACING`. Every cell is emitted, even
//! one whose spacing scales to `0`: cells are lookup entries, not
//! standalone rules, and omitting one would change the cell selected
//! for narrower pairs. The engine looks the cells of a
//! layer pair up together (largest row/column thresholds not above the
//! actual parallel run and the wider wire's width; see the engine
//! documentation in `icstudio-drc`), so the width-dependent widening
//! beyond a threshold width is now flagged instead of only the base
//! cell being enforced. A layer with a plain `SPACING` keeps the scalar
//! and the generator ignores its table (scalar precedence). For a
//! `CUT` layer the same-layer spacing precedence is scalar `SPACING` >
//! a present `SPACINGTABLE` > the `VIARULE` envelope: only when a cut
//! layer has neither a scalar nor a table (presence of a table blocks
//! the `VIARULE` tier even though a `CUT` table itself emits no
//! `spacing_table` rules — the table tier remains routing-only as
//! before) does the
//! generator emit one `min_spacing` for the cut layer equal to the
//! minimum, over every `GENERATE` viarule naming that cut layer and
//! both axes of its `SPACING <x> BY <y>`, scaled once — the same
//! never-over-flag weakening as enclosure above (a cut spacing that
//! satisfies its variant's anisotropic `x BY y` satisfies this minimum
//! in every direction, while a shortfall on the larger axis alone can
//! be missed). When the scalar (or a routing table) already emits a
//! spacing rule, `VIARULE` spacing adds nothing, and exactly one
//! `<layer>.SPACE` rule per layer is ever emitted. An empty table (no rows, or
//! rows with no `WIDTH` pair — the parser and writer refuse both, so
//! only hand-built models can carry one) is treated by the generator as
//! no spacing rule. Modifiers that this parser already
//! discards are lost before generation — extra tokens on a known
//! `WIDTH`/`SPACING` statement are skipped to the `;` (see above) — so a
//! generated rule is only the base minimum the model retained, never the
//! full LEF constraint.
//!
//! Numbering provenance: the deck's `(i + 1, i)` pairs denote the LEF layer
//! only under the same condition as the exact-pair router helpers above —
//! the exact-pair mapping reduces mislabelling but cannot eliminate it: a
//! coincidental foreign-layout pair such as `(1, 0)` can match a LEF layer
//! it does not denote, so generated numbering (like those overrides) is
//! truthful only under DEF-import provenance (the layout's numbering came
//! from this LEF) or an asserted LEF-order numbering. Do not apply a
//! generated deck to a layout whose layer numbering has another origin
//! without asserting that correspondence first.
//!
//! Scaling: the caller supplies `dbu_per_micron` explicitly (for a
//! [`Layout`], [`layout_dbu_per_micron`] derives the exact integer or
//! errors), and `WIDTH`/`MINWIDTH`/`SPACING` micrometres (each
//! spacing-table field — run length, width and spacing — and a
//! collapsed enclosure/`VIARULE`-spacing envelope each scale as one
//! field) scale linearly with the same rounding
//! as the rest of this module (nearest DBU). `MINENCLOSEDAREA` is in
//! square micrometres and scales squared —
//! `value * dbu_per_micron^2`, rounded to the nearest DBU² — so doubling
//! the target DBU-per-micron quadruples the emitted `min_area` value.
//! A positive value below half a
//! DBU therefore rounds to `0` and its rule is omitted as vacuous (the
//! layer is omitted too when no rule survives); other values may shift by
//! under half a DBU, so a generated minimum can differ from the LEF
//! micrometre value by that rounding. A scaled value outside `i64` range
//! (or a negative/non-finite field) is a named [`LefDefError`], not a
//! silent omission; a deck with zero surviving rules is likewise an error,
//! never a header-only deck.
//!
//! Deriving these DRC base rules does not itself feed the router: this
//! generator is a pure, explicit opt-in surface — no router helper or
//! technology view calls it — and CLI/MCP surfaces must invoke it
//! deliberately (a later slice) rather than receiving it automatically.
//! (The separate router width/clearance helpers above read `WIDTH`/
//! `SPACING` directly; grid and via-cost values remain NOT derived.)

use std::collections::{BTreeMap, BTreeSet};

use crate::layout::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};
use crate::router::PreferredDirection;

/// DBU/micron assumed when a file declares no `UNITS` value.
pub const DEFAULT_DBU_PER_MICRON: i64 = 1000;

/// Route width in DBU used when a routed layer declares no LEF `WIDTH`.
pub const DEFAULT_ROUTE_WIDTH_DBU: i64 = 1;

/// LEF/DEF parse and conversion error. Parse errors carry a 1-based line
/// number (`line {n}: ...`); conversion errors name the offending macro,
/// layer, via, component or net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LefDefError(pub String);

impl LefDefError {
    fn new(message: impl Into<String>) -> Self {
        LefDefError(message.into())
    }
}

impl std::fmt::Display for LefDefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LefDefError {}

/// Alias for [`LefDefError`].
pub type LefError = LefDefError;
/// Alias for [`LefDefError`].
pub type DefError = LefDefError;

fn err_line(line: usize, message: impl Into<String>) -> LefDefError {
    LefDefError(format!("line {line}: {}", message.into()))
}

/// Type of a LEF layer (`TYPE` statement in the bounded subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LefLayerType {
    /// `TYPE ROUTING`.
    Routing,
    /// `TYPE CUT`.
    Cut,
    /// `TYPE MASTERSLICE`.
    Masterslice,
    /// `TYPE OVERLAP`.
    Overlap,
}

impl LefLayerType {
    /// The LEF keyword for this layer type.
    pub fn as_str(self) -> &'static str {
        match self {
            LefLayerType::Routing => "ROUTING",
            LefLayerType::Cut => "CUT",
            LefLayerType::Masterslice => "MASTERSLICE",
            LefLayerType::Overlap => "OVERLAP",
        }
    }
}

/// One retained `SPACINGTABLE` statement of a LEF layer: rows in file
/// order, each `PARALLELRUNLENGTH <run_length>` followed by its
/// `(width, spacing)` pairs from the row's `WIDTH w s` entries (all
/// micrometres as written). The Sky130 tech LEFs use single-row tables
/// (`PARALLELRUNLENGTH 0` with one or two `WIDTH` pairs); multi-row tables
/// parse the same way. A row with no `WIDTH` pair, a `WIDTH` before any
/// `PARALLELRUNLENGTH`, or any other statement inside the table is a named
/// refusal at parse time, and the writer refuses an empty table or row.
#[derive(Debug, Clone, PartialEq)]
pub struct LefSpacingTable {
    pub rows: Vec<(f64, Vec<(f64, f64)>)>,
}

/// One LEF `LAYER` section. Distances are micrometres as written in the file.
#[derive(Debug, Clone, PartialEq)]
pub struct LefLayer {
    pub name: String,
    pub layer_type: LefLayerType,
    /// `WIDTH` in micrometres.
    pub width: Option<f64>,
    /// `SPACING` in micrometres.
    pub spacing: Option<f64>,
    /// First `PITCH` value in micrometres.
    pub pitch: Option<f64>,
    /// `DIRECTION` value as written (for example `HORIZONTAL`).
    pub direction: Option<String>,
    /// `RESISTANCE RPERSQ` value.
    pub resistance_rpersq: Option<f64>,
    /// `CAPACITANCE CPERSQDIST` value.
    pub capacitance_cpersqdist: Option<f64>,
    /// `MINWIDTH` value in micrometres.
    pub min_width: Option<f64>,
    /// Retained `SPACINGTABLE`, when declared.
    pub spacing_table: Option<LefSpacingTable>,
    /// `MINENCLOSEDAREA` value in square micrometres as written.
    pub min_enclosed_area: Option<f64>,
    /// `ENCLOSURE BELOW x y` values in micrometres, when declared.
    /// Consumed by the generated-deck enclosure collapse only through
    /// the included-order adjacency inference documented at the module
    /// level and on [`LefLibrary::drc_deck_text`].
    pub enclosure_below: Option<(f64, f64)>,
    /// `ENCLOSURE ABOVE x y` values in micrometres, when declared.
    /// Consumed by the generated-deck enclosure collapse only through
    /// the included-order adjacency inference documented at the module
    /// level and on [`LefLibrary::drc_deck_text`].
    pub enclosure_above: Option<(f64, f64)>,
}

/// One `RECT` inside a LEF `VIA`, in micrometres `(x1, y1, x2, y2)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LefViaRect {
    pub layer: String,
    pub rect: (f64, f64, f64, f64),
}

/// One LEF `VIA` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct LefVia {
    pub name: String,
    /// Whether the declaration carried the `DEFAULT` token after the via
    /// name (`VIA name DEFAULT`). `false` for vias declared without it, so
    /// such vias serialize byte-identically to before this field existed.
    pub is_default: bool,
    pub rects: Vec<LefViaRect>,
    /// `RESISTANCE` value when declared.
    pub resistance: Option<f64>,
}

/// One LEF `VIARULE` definition in the supported `GENERATE` form
/// (`VIARULE name GENERATE ... END name`; see the module documentation
/// for the exact grammar and the named refusal of the non-`GENERATE`
/// form). Distances are micrometres as written.
#[derive(Debug, Clone, PartialEq)]
pub struct LefViaRule {
    pub name: String,
    /// Whether the declaration carried the `GENERATE` token after the
    /// viarule name. The parser only retains the `GENERATE` form
    /// (`true`); a hand-built `false` is refused by [`write_lef`]
    /// because it would not re-parse, and is ignored by the generated
    /// deck.
    pub generate: bool,
    /// The single cut layer carrying this rule's `RECT`(s): the layer
    /// of the first `RECT` in the block. `None` when the block declared
    /// no `RECT`. Rects are a parser invariant confined to this one
    /// layer (a second rect layer is a named refusal).
    pub cut_layer: Option<String>,
    /// `RECT`s on [`Self::cut_layer`], in file order, as
    /// `(x1, y1, x2, y2)` micrometres as written.
    pub rects: Vec<(f64, f64, f64, f64)>,
    /// `SPACING <x> BY <y>` in micrometres when declared.
    pub spacing_by: Option<(f64, f64)>,
    /// `(layer, across, along)` per `LAYER`/`ENCLOSURE` pair, in file
    /// order: the enclosing layer named by the preceding `LAYER`
    /// statement and its two enclosure margins in micrometres.
    pub enclosures: Vec<(String, f64, f64)>,
}

/// One `RECT` inside a macro `OBS` section, in micrometres `(x1, y1, x2, y2)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LefObsRect {
    pub layer: String,
    pub rect: (f64, f64, f64, f64),
}

/// One `POLYGON` inside a macro `OBS` section, in micrometres. Points are
/// stored exactly as written (the closing point is implied); the parser
/// requires at least three.
#[derive(Debug, Clone, PartialEq)]
pub struct LefObsPolygon {
    pub layer: String,
    pub points: Vec<(f64, f64)>,
}

/// One geometry shape inside a pin `PORT`, in micrometres: a `RECT` as
/// `(x1, y1, x2, y2)` or a `POLYGON` as its point list exactly as written
/// (at least three points; the closing point is implied).
#[derive(Debug, Clone, PartialEq)]
pub enum LefShape {
    Rect((f64, f64, f64, f64)),
    Polygon(Vec<(f64, f64)>),
}

/// One shape inside a pin `PORT`: a [`LefShape`] on a named layer.
#[derive(Debug, Clone, PartialEq)]
pub struct LefPortShape {
    pub layer: String,
    pub shape: LefShape,
}

/// One `PORT` of a LEF pin: its shapes in file order. `PORT` grouping is
/// retained because each `PORT` is a distinct connection region of the pin.
#[derive(Debug, Clone, PartialEq)]
pub struct LefPort {
    pub shapes: Vec<LefPortShape>,
}

/// One `ANTENNA*` statement inside a LEF pin, stored raw: the uppercased
/// statement kind (for example `ANTENNAGATEAREA`), the area value in square
/// micrometres as written, and the layer name when the statement carries one
/// (for example `ANTENNAPARTIALMETALAREA`). No antenna rule is evaluated by
/// this subset; the values are retained so they round-trip through
/// [`write_lef`] instead of being silently dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct LefAntennaArea {
    pub kind: String,
    pub area: f64,
    pub layer: Option<String>,
}

/// One LEF `PIN` definition inside a macro. `DIRECTION`/`USE`/`SHAPE` are the
/// statement values as written (`None` when absent — many macro libraries
/// declare pins with a bare `PORT` only). Coordinates are micrometres.
#[derive(Debug, Clone, PartialEq)]
pub struct LefPin {
    pub name: String,
    /// `DIRECTION` value (for example `INPUT`) when declared.
    pub direction: Option<String>,
    /// `USE` value (for example `SIGNAL`, `POWER`, `GROUND`) when declared.
    pub use_: Option<String>,
    /// `SHAPE` value (for example `ABUTMENT`) when declared.
    pub shape: Option<String>,
    /// `ANTENNA*` statements in file order (see [`LefAntennaArea`]).
    pub antenna: Vec<LefAntennaArea>,
    /// `PORT` blocks in file order; empty for a pin declared without one.
    pub ports: Vec<LefPort>,
}

/// One LEF `MACRO` definition. `SIZE`/`ORIGIN` are micrometres.
#[derive(Debug, Clone, PartialEq)]
pub struct LefMacro {
    pub name: String,
    /// First `CLASS` value (for example `CORE` or `BLOCK`).
    pub class: Option<String>,
    /// `SIZE w BY h` in micrometres.
    pub size: Option<(f64, f64)>,
    /// `ORIGIN x y` in micrometres; `(0, 0)` when undeclared.
    pub origin: (f64, f64),
    /// `SITE` name when declared.
    pub site: Option<String>,
    /// `OBS` rectangles, in file order.
    pub obs: Vec<LefObsRect>,
    /// `OBS` polygons, in file order. Kept separate from `obs` so the
    /// pre-existing rectangle field/API is unchanged; the writer emits one
    /// `OBS` block (rectangles first, then polygons).
    pub obs_polygons: Vec<LefObsPolygon>,
    /// `PIN` definitions, in file order.
    pub pins: Vec<LefPin>,
}

/// A parsed LEF library (bounded subset; see module documentation).
#[derive(Debug, Clone)]
pub struct LefLibrary {
    /// `VERSION` value, when declared.
    pub version: Option<String>,
    /// `BUSBITCHARS` value; defaults to `"[]"` when undeclared.
    pub busbitchars: String,
    /// `DIVIDERCHAR` value; defaults to `"/"` when undeclared.
    pub dividerchar: String,
    /// `UNITS DATABASE MICRONS` value; [`DEFAULT_DBU_PER_MICRON`] when absent.
    pub dbu_per_micron: i64,
    pub layers: Vec<LefLayer>,
    pub vias: Vec<LefVia>,
    /// `VIARULE ... GENERATE` definitions in file order. Empty for a
    /// library that declared none, so such libraries serialize and
    /// generate decks byte-identically to before this field existed.
    pub viarules: Vec<LefViaRule>,
    pub macros: Vec<LefMacro>,
    /// Census of statement kinds the parser consumed without retaining in
    /// the model: one uppercased entry per skipped occurrence, in file
    /// order (for example `"FOREIGN"` for a default-form macro `FOREIGN`,
    /// `"SYMMETRY"`, a top-level ignored singleton such as
    /// `"NOWIREEXTENSIONATPIN"`, a top-level `"SITE"`/
    /// `"PROPERTYDEFINITIONS"` block, or an enumerated skipped `LAYER`
    /// statement such as `"OFFSET"`). This is parse provenance, not model
    /// content: it is excluded from [`PartialEq`] (a canonical re-emission
    /// re-parses with an empty census yet remains the equal model, since
    /// [`write_lef`] never emits skipped statements), and hand-built
    /// libraries may leave it empty without affecting equality.
    pub skipped: Vec<String>,
}

/// Two libraries are equal when every retained field is equal; the
/// [`LefLibrary::skipped`] census is parse provenance and is excluded (see
/// the field documentation).
impl PartialEq for LefLibrary {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.busbitchars == other.busbitchars
            && self.dividerchar == other.dividerchar
            && self.dbu_per_micron == other.dbu_per_micron
            && self.layers == other.layers
            && self.vias == other.vias
            && self.viarules == other.viarules
            && self.macros == other.macros
    }
}

/// One layer of the local [`Technology`] view produced from a [`LefLibrary`].
///
/// The optional routing attributes mirror the canonical
/// `icstudio_pdk::Layer` fields of the same names and types: each is
/// copied from the parsed LEF layer by [`LefLibrary::to_technology`], with
/// `None` meaning the corresponding LEF statement was absent. Distances
/// are micrometres as written in the LEF source (the LEF parser's units),
/// not scaled to DBU; `pitch_um` is the first `PITCH` value only (extra
/// `PITCH` tokens are skipped by the parser, as documented at the module
/// level). `preferred_direction` is the `DIRECTION` token as written
/// (for example `HORIZONTAL`, `ANY`, or any other token the source used),
/// preserved verbatim rather than mapped to a router direction.
#[derive(Debug, Clone, PartialEq)]
pub struct TechnologyLayer {
    pub name: String,
    /// `"drawing"` for routing layers, `"cut"` for cut layers.
    pub purpose: String,
    pub gds_layer: u16,
    pub gds_datatype: u16,
    pub layer_type: LefLayerType,
    /// LEF `DIRECTION` value as written; `None` when absent.
    pub preferred_direction: Option<String>,
    /// LEF `WIDTH` minimum in micrometres; `None` when absent.
    pub width_um: Option<f64>,
    /// LEF `SPACING` minimum in micrometres; `None` when absent.
    pub spacing_um: Option<f64>,
    /// First LEF `PITCH` value in micrometres; `None` when absent.
    pub pitch_um: Option<f64>,
}

// Manual `Eq` for the same reason as on the canonical `Layer`: the
// micrometre fields are `f64`, and the LEF parser only admits finite
// values, so equality over parsed layers is reflexive. Dropping `Eq`
// would break `Eq` derives on containers embedding this view.
impl Eq for TechnologyLayer {}

/// Local technology view of a [`LefLibrary`]; see the module documentation
/// for why this is not `icstudio_pdk::Technology`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Technology {
    pub name: String,
    pub dbu_per_micron: i64,
    pub layers: Vec<TechnologyLayer>,
}

impl Technology {
    /// Look up a layer by name.
    pub fn layer(&self, name: &str) -> Option<&TechnologyLayer> {
        self.layers.iter().find(|layer| layer.name == name)
    }
}

/// One DEF component placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefComponent {
    pub name: String,
    pub macro_name: String,
    /// Placement origin in DEF database units.
    pub origin: (i64, i64),
    /// Placement orientation (see the module-level mapping table).
    pub orientation: Transform,
}

/// One `( component pin )` connection of a DEF net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefConnection {
    pub component: String,
    pub pin: String,
}

/// One routing point of a DEF net: a point on `layer`, reached through
/// `via` when that point carries a via name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefRoutePoint {
    pub layer: String,
    pub point: (i64, i64),
    pub via: Option<String>,
}

/// One DEF net: its connections and (possibly empty) routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefNet {
    pub name: String,
    pub connections: Vec<DefConnection>,
    pub routing: Vec<DefRoutePoint>,
}

/// A parsed DEF design (bounded subset; see module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefDesign {
    pub design: String,
    /// `UNITS DISTANCE MICRONS` value; [`DEFAULT_DBU_PER_MICRON`] when absent.
    pub dbu_per_micron: i64,
    /// Die area bounding box in DEF database units; `(0,0)-(0,0)` when absent.
    pub die_area: Rect,
    pub components: Vec<DefComponent>,
    pub nets: Vec<DefNet>,
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    text: String,
    line: usize,
    quoted: bool,
}

fn lex(input: &str) -> Result<Vec<Token>, LefDefError> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    let mut line = 1usize;
    while index < chars.len() {
        let c = chars[index];
        match c {
            '\n' => {
                line += 1;
                index += 1;
            }
            c if c.is_whitespace() => {
                index += 1;
            }
            '#' => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '"' => {
                let start_line = line;
                index += 1;
                let mut text = String::new();
                loop {
                    if index >= chars.len() {
                        return Err(err_line(start_line, "unterminated quoted string"));
                    }
                    let ch = chars[index];
                    if ch == '"' {
                        index += 1;
                        break;
                    }
                    if ch == '\n' {
                        return Err(err_line(start_line, "unterminated quoted string"));
                    }
                    text.push(ch);
                    index += 1;
                }
                tokens.push(Token {
                    text,
                    line: start_line,
                    quoted: true,
                });
            }
            '(' | ')' | ';' | ',' => {
                tokens.push(Token {
                    text: c.to_string(),
                    line,
                    quoted: false,
                });
                index += 1;
            }
            '+' if !(index + 1 < chars.len() && chars[index + 1].is_ascii_digit()) => {
                tokens.push(Token {
                    text: "+".to_string(),
                    line,
                    quoted: false,
                });
                index += 1;
            }
            '-' if !(index + 1 < chars.len() && chars[index + 1].is_ascii_digit()) => {
                tokens.push(Token {
                    text: "-".to_string(),
                    line,
                    quoted: false,
                });
                index += 1;
            }
            _ => {
                let start_line = line;
                let mut text = String::new();
                while index < chars.len() {
                    let ch = chars[index];
                    if ch.is_whitespace()
                        || ch == '#'
                        || ch == '"'
                        || matches!(ch, '(' | ')' | ';' | ',')
                    {
                        break;
                    }
                    text.push(ch);
                    index += 1;
                }
                tokens.push(Token {
                    text,
                    line: start_line,
                    quoted: false,
                });
            }
        }
    }
    Ok(tokens)
}

fn is_kw(token: &Token, keyword: &str) -> bool {
    !token.quoted && token.text.eq_ignore_ascii_case(keyword)
}

// ---------------------------------------------------------------------------
// Token cursor and value helpers
// ---------------------------------------------------------------------------

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Parser { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next_token(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(token)
    }

    fn last_line(&self) -> usize {
        self.tokens.last().map_or(1, |token| token.line)
    }

    fn peek_is(&self, text: &str) -> bool {
        self.peek()
            .is_some_and(|token| !token.quoted && token.text == text)
    }

    fn peek_is_kw(&self, keyword: &str) -> bool {
        self.peek().is_some_and(|token| is_kw(token, keyword))
    }

    fn bump_if(&mut self, text: &str) -> bool {
        if self.peek_is(text) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn consume_optional_semicolon(&mut self) {
        self.bump_if(";");
    }

    fn value_token(&mut self, context: &str) -> Result<Token, LefDefError> {
        self.next_token()
            .ok_or_else(|| err_line(self.last_line(), format!("missing value in {context}")))
    }

    fn expect_kw(&mut self, keyword: &str, context: &str) -> Result<Token, LefDefError> {
        let token = self.value_token(context)?;
        if is_kw(&token, keyword) {
            Ok(token)
        } else {
            Err(err_line(
                token.line,
                format!("expected {keyword} in {context}, found '{}'", token.text),
            ))
        }
    }

    fn value_i64(&mut self, context: &str) -> Result<(i64, Token), LefDefError> {
        let token = self.value_token(context)?;
        let value = token.text.parse::<i64>().map_err(|_| {
            err_line(
                token.line,
                format!("invalid integer '{}' in {context}", token.text),
            )
        })?;
        Ok((value, token))
    }

    fn value_f64(&mut self, context: &str) -> Result<(f64, Token), LefDefError> {
        let token = self.value_token(context)?;
        let value = token.text.parse::<f64>().map_err(|_| {
            err_line(
                token.line,
                format!("invalid number '{}' in {context}", token.text),
            )
        })?;
        if !value.is_finite() {
            return Err(err_line(
                token.line,
                format!("invalid number '{}' in {context}: not finite", token.text),
            ));
        }
        Ok((value, token))
    }

    fn value_nonnegative_f64(
        &mut self,
        context: &str,
        field: &str,
    ) -> Result<(f64, Token), LefDefError> {
        let (value, token) = self.value_f64(context)?;
        if value < 0.0 {
            return Err(err_line(
                token.line,
                format!(
                    "{field} in {context} must be non-negative, found '{}'",
                    token.text
                ),
            ));
        }
        Ok((value, token))
    }

    /// Skip the rest of a statement: consume tokens up to and including the
    /// terminating `;`, stopping (without consuming) at `END` or at any of
    /// `stop_keywords`. At end of input, returns and lets the enclosing
    /// section report its own unterminated error.
    fn skip_to_statement_end(&mut self, stop_keywords: &[&str]) {
        while let Some(token) = self.peek() {
            if token.text == ";" && !token.quoted {
                self.pos += 1;
                return;
            }
            if !token.quoted
                && (token.text.eq_ignore_ascii_case("END")
                    || stop_keywords
                        .iter()
                        .any(|keyword| token.text.eq_ignore_ascii_case(keyword)))
            {
                return;
            }
            self.pos += 1;
        }
    }

    /// Skip tokens until the next `+` or `;` (neither is consumed).
    fn skip_until_plus_or_semicolon(&mut self) {
        while self
            .peek()
            .is_some_and(|token| !token.quoted && token.text != "+" && token.text != ";")
        {
            self.pos += 1;
        }
    }

    /// Skip tokens up to and including the next `;` (used for the harmless
    /// top-level singleton statements that are ignored).
    fn skip_until_semicolon(&mut self) {
        while let Some(token) = self.next_token() {
            if token.text == ";" {
                return;
            }
        }
    }
}

fn parse_point(parser: &mut Parser, context: &str) -> Result<((i64, i64), usize), LefDefError> {
    let open = parser.value_token(context)?;
    if open.text != "(" || open.quoted {
        return Err(err_line(
            open.line,
            format!("expected '(' in {context}, found '{}'", open.text),
        ));
    }
    let (x, _) = parser.value_i64(context)?;
    let (y, _) = parser.value_i64(context)?;
    let close = parser.value_token(context)?;
    if close.text != ")" || close.quoted {
        return Err(err_line(
            close.line,
            format!("expected ')' in {context}, found '{}'", close.text),
        ));
    }
    Ok(((x, y), open.line))
}

fn parse_rect4(parser: &mut Parser, context: &str) -> Result<(f64, f64, f64, f64), LefDefError> {
    let (x1, _) = parser.value_f64(context)?;
    let (y1, _) = parser.value_f64(context)?;
    let (x2, _) = parser.value_f64(context)?;
    let (y2, _) = parser.value_f64(context)?;
    Ok((x1, y1, x2, y2))
}

/// Consume a `POLYGON` point list (the keyword is already consumed) up to
/// its terminating `;` (left for the caller's `skip_to_statement_end`).
/// Requires whole `(x, y)` pairs and at least three points; anything else
/// is a named refusal, never a silently truncated shape.
fn parse_polygon_points(
    parser: &mut Parser,
    context: &str,
) -> Result<Vec<(f64, f64)>, LefDefError> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    loop {
        let Some(token) = parser.peek().cloned() else {
            return Err(err_line(
                parser.last_line(),
                format!("unterminated POLYGON in {context}: missing ';'"),
            ));
        };
        if token.text == ";" && !token.quoted {
            break;
        }
        if is_kw(&token, "END") {
            return Err(err_line(
                token.line,
                format!("unterminated POLYGON in {context}: missing ';' before END"),
            ));
        }
        let (x, _) = parser.value_f64(&format!("POLYGON in {context}"))?;
        let Some(next) = parser.peek().cloned() else {
            return Err(err_line(
                parser.last_line(),
                format!("unterminated POLYGON in {context}: odd coordinate count"),
            ));
        };
        if next.text == ";" && !next.quoted {
            return Err(err_line(
                next.line,
                format!(
                    "POLYGON in {context} has an odd coordinate count: expected pairs of x y values"
                ),
            ));
        }
        let (y, _) = parser.value_f64(&format!("POLYGON in {context}"))?;
        points.push((x, y));
    }
    if points.len() < 3 {
        return Err(err_line(
            parser
                .peek()
                .map_or_else(|| parser.last_line(), |token| token.line),
            format!(
                "POLYGON in {context} must contain at least 3 points, found {}",
                points.len()
            ),
        ));
    }
    Ok(points)
}

fn orientation_from_token(token: &Token, context: &str) -> Result<Transform, LefDefError> {
    if token.quoted {
        return Err(err_line(
            token.line,
            format!("bad orientation '{}' in {context}", token.text),
        ));
    }
    match token.text.to_ascii_uppercase().as_str() {
        "N" => Ok(Transform::R0),
        "W" => Ok(Transform::R90),
        "S" => Ok(Transform::R180),
        "E" => Ok(Transform::R270),
        "FN" => Ok(Transform::MY),
        "FS" => Ok(Transform::MX),
        "FW" => Ok(Transform::MXR90),
        "FE" => Ok(Transform::MYR90),
        _ => Err(err_line(
            token.line,
            format!("bad orientation '{}' in {context}", token.text),
        )),
    }
}

// ---------------------------------------------------------------------------
// LEF parser
// ---------------------------------------------------------------------------

struct LayerRef {
    layer: String,
    line: usize,
    context: String,
}

const LAYER_STOPS: &[&str] = &[
    "TYPE",
    "WIDTH",
    "MINWIDTH",
    "SPACING",
    "SPACINGTABLE",
    "PITCH",
    "DIRECTION",
    "RESISTANCE",
    "CAPACITANCE",
    "MINENCLOSEDAREA",
    "ENCLOSURE",
    "END",
];

/// `LAYER` statement kinds consumed without retention in this slice,
/// censused as skipped (see the module docs). Layer-level `ANTENNA*`
/// kinds are handled by prefix instead and censused under their full kind.
const LAYER_SKIPPED_STATEMENTS: &[&str] = &[
    "OFFSET",
    "THICKNESS",
    "EDGECAPACITANCE",
    "AREA",
    "DCCURRENTDENSITY",
    "ACCURRENTDENSITY",
    "MAXIMUMDENSITY",
    "DENSITYCHECKWINDOW",
    "DENSITYCHECKSTEP",
    "PROPERTY",
];
const VIA_STOPS: &[&str] = &["LAYER", "RECT", "RESISTANCE", "END"];
const VIARULE_STOPS: &[&str] = &["LAYER", "ENCLOSURE", "RECT", "SPACING", "END"];
const MACRO_STOPS: &[&str] = &[
    "CLASS", "FOREIGN", "SIZE", "ORIGIN", "SITE", "PIN", "OBS", "SYMMETRY", "END",
];
const OBS_STOPS: &[&str] = &["LAYER", "RECT", "POLYGON", "END"];
const PIN_STOPS: &[&str] = &[
    "DIRECTION",
    "USE",
    "SHAPE",
    "PORT",
    "END",
    "ANTENNAGATEAREA",
    "ANTENNADIFFAREA",
    "ANTENNAPARTIALMETALAREA",
    "ANTENNACUTAREA",
    "ANTENNADIFFCUTAREA",
];
const PORT_STOPS: &[&str] = &["LAYER", "RECT", "POLYGON", "END"];

/// Header statements that carry no geometry this subset needs; skipped to
/// their `;` at LEF top level (documented in the module docs).
const LEF_IGNORED_SINGLETONS: &[&str] = &[
    "MANUFACTURINGGRID",
    "USEMINSPACING",
    "CLEARANCEMEASURE",
    "NAMESCASESENSITIVE",
    "NOWIREEXTENSIONATPIN",
    "DIELECTRIC",
    "MINFEATURE",
];

fn ensure_not_duplicate<T>(slot: &Option<T>, token: &Token, what: &str) -> Result<(), LefDefError> {
    if slot.is_some() {
        return Err(err_line(token.line, format!("duplicate {what} statement")));
    }
    Ok(())
}

/// Parse a `SPACINGTABLE` body (the `SPACINGTABLE` keyword is already
/// consumed) up to and including its terminating `;`: one or more
/// `PARALLELRUNLENGTH <len>` rows, each followed by one or more
/// `WIDTH <w> <s>` pairs. Intermediate `WIDTH` lines carry no `;` of
/// their own in the Sky130 form, so this consumes to the statement's own
/// `;` directly rather than via `skip_to_statement_end(LAYER_STOPS)`
/// (whose `WIDTH` stop would trip the duplicate-`WIDTH` check). Anything
/// else — a `WIDTH` before any `PARALLELRUNLENGTH`, a row with no `WIDTH`
/// pair, an unknown keyword, `END` or EOF before the `;` — is a named
/// refusal.
fn parse_lef_spacing_table(
    parser: &mut Parser,
    start_line: usize,
    context: &str,
) -> Result<LefSpacingTable, LefDefError> {
    let mut rows: Vec<(f64, Vec<(f64, f64)>)> = Vec::new();
    let mut current: Option<(f64, Vec<(f64, f64)>)> = None;
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated SPACINGTABLE in {context} started at line {start_line}: missing ';'"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            break;
        }
        if is_kw(&token, "END") {
            return Err(err_line(
                token.line,
                format!(
                    "unterminated SPACINGTABLE in {context} started at line {start_line}: missing ';' before END"
                ),
            ));
        }
        match token.text.to_ascii_uppercase().as_str() {
            "PARALLELRUNLENGTH" if !token.quoted => {
                if let Some((run_length, pairs)) = current.take() {
                    if pairs.is_empty() {
                        return Err(err_line(
                            token.line,
                            format!(
                                "SPACINGTABLE in {context} has a PARALLELRUNLENGTH {run_length} row with no WIDTH pairs"
                            ),
                        ));
                    }
                    rows.push((run_length, pairs));
                }
                let (run_length, _) = parser.value_nonnegative_f64(
                    &format!("PARALLELRUNLENGTH in SPACINGTABLE in {context}"),
                    "PARALLELRUNLENGTH",
                )?;
                current = Some((run_length, Vec::new()));
            }
            "WIDTH" if !token.quoted => {
                let Some((_, pairs)) = current.as_mut() else {
                    return Err(err_line(
                        token.line,
                        format!(
                            "WIDTH in SPACINGTABLE in {context} appears before any PARALLELRUNLENGTH"
                        ),
                    ));
                };
                let (width, _) = parser.value_nonnegative_f64(
                    &format!("WIDTH in SPACINGTABLE in {context}"),
                    "WIDTH",
                )?;
                let (spacing, _) = parser.value_nonnegative_f64(
                    &format!("SPACING in SPACINGTABLE in {context}"),
                    "SPACING",
                )?;
                pairs.push((width, spacing));
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!(
                        "unsupported SPACINGTABLE statement '{}' in {context}: only PARALLELRUNLENGTH rows of WIDTH pairs are supported",
                        token.text
                    ),
                ));
            }
        }
    }
    if let Some((run_length, pairs)) = current.take() {
        if pairs.is_empty() {
            return Err(err_line(
                start_line,
                format!(
                    "SPACINGTABLE in {context} has a PARALLELRUNLENGTH {run_length} row with no WIDTH pairs"
                ),
            ));
        }
        rows.push((run_length, pairs));
    }
    if rows.is_empty() {
        return Err(err_line(
            start_line,
            format!("SPACINGTABLE in {context} must contain at least one PARALLELRUNLENGTH row"),
        ));
    }
    Ok(LefSpacingTable { rows })
}

fn parse_lef_layer(
    parser: &mut Parser,
    start_line: usize,
    existing: &[LefLayer],
    skipped: &mut Vec<String>,
) -> Result<LefLayer, LefDefError> {
    let name_token = parser.value_token(&format!("LAYER statement at line {start_line}"))?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected layer name after LAYER at line {start_line}"),
        ));
    }
    let name = name_token.text.clone();
    if existing.iter().any(|layer| layer.name == name) {
        return Err(err_line(
            start_line,
            format!("duplicate LEF layer '{name}'"),
        ));
    }
    let mut layer_type: Option<LefLayerType> = None;
    let mut width: Option<f64> = None;
    let mut spacing: Option<f64> = None;
    let mut pitch: Option<f64> = None;
    let mut direction: Option<String> = None;
    let mut resistance: Option<f64> = None;
    let mut capacitance: Option<f64> = None;
    let mut min_width: Option<f64> = None;
    let mut spacing_table: Option<LefSpacingTable> = None;
    let mut min_enclosed_area: Option<f64> = None;
    let mut enclosure_below: Option<(f64, f64)> = None;
    let mut enclosure_above: Option<(f64, f64)> = None;
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated LAYER '{name}' started at line {start_line}: missing END {name}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            let end_token = parser.value_token(&format!("END of LAYER '{name}'"))?;
            if end_token.text != name {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "mismatched END '{}' for LAYER '{name}' started at line {start_line}: expected END {name}",
                        end_token.text
                    ),
                ));
            }
            parser.consume_optional_semicolon();
            let layer_type = layer_type.ok_or_else(|| {
                err_line(end_token.line, format!("LAYER '{name}' is missing TYPE"))
            })?;
            return Ok(LefLayer {
                name,
                layer_type,
                width,
                spacing,
                pitch,
                direction,
                resistance_rpersq: resistance,
                capacitance_cpersqdist: capacitance,
                min_width,
                spacing_table,
                min_enclosed_area,
                enclosure_below,
                enclosure_above,
            });
        }
        let context = format!("LAYER '{name}'");
        let upper = token.text.to_ascii_uppercase();
        match upper.as_str() {
            "TYPE" if !token.quoted => {
                ensure_not_duplicate(&layer_type, &token, "TYPE")?;
                let value = parser.value_token(&format!("TYPE in {context}"))?;
                layer_type = Some(match value.text.to_ascii_uppercase().as_str() {
                    "ROUTING" => LefLayerType::Routing,
                    "CUT" => LefLayerType::Cut,
                    "MASTERSLICE" => LefLayerType::Masterslice,
                    "OVERLAP" => LefLayerType::Overlap,
                    other => {
                        return Err(err_line(
                            value.line,
                            format!(
                                "unsupported LAYER TYPE '{other}' in {context}: only ROUTING, CUT, MASTERSLICE and OVERLAP are supported"
                            ),
                        ));
                    }
                });
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "WIDTH" if !token.quoted => {
                ensure_not_duplicate(&width, &token, "WIDTH")?;
                let (value, _) =
                    parser.value_nonnegative_f64(&format!("WIDTH in {context}"), "WIDTH")?;
                width = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "MINWIDTH" if !token.quoted => {
                ensure_not_duplicate(&min_width, &token, "MINWIDTH")?;
                let (value, _) =
                    parser.value_nonnegative_f64(&format!("MINWIDTH in {context}"), "MINWIDTH")?;
                min_width = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "SPACING" if !token.quoted => {
                ensure_not_duplicate(&spacing, &token, "SPACING")?;
                let (value, _) =
                    parser.value_nonnegative_f64(&format!("SPACING in {context}"), "SPACING")?;
                spacing = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "SPACINGTABLE" if !token.quoted => {
                ensure_not_duplicate(&spacing_table, &token, "SPACINGTABLE")?;
                // Consumes its own terminating `;` (see the helper).
                spacing_table = Some(parse_lef_spacing_table(parser, token.line, &context)?);
            }
            "PITCH" if !token.quoted => {
                ensure_not_duplicate(&pitch, &token, "PITCH")?;
                let (value, _) =
                    parser.value_nonnegative_f64(&format!("PITCH in {context}"), "PITCH")?;
                pitch = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "DIRECTION" if !token.quoted => {
                ensure_not_duplicate(&direction, &token, "DIRECTION")?;
                let value = parser.value_token(&format!("DIRECTION in {context}"))?;
                direction = Some(value.text.clone());
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "RESISTANCE" if !token.quoted => {
                ensure_not_duplicate(&resistance, &token, "RESISTANCE")?;
                if parser.peek_is_kw("RPERSQ") {
                    parser.next_token();
                }
                let (value, _) = parser
                    .value_nonnegative_f64(&format!("RESISTANCE in {context}"), "RESISTANCE")?;
                resistance = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "CAPACITANCE" if !token.quoted => {
                ensure_not_duplicate(&capacitance, &token, "CAPACITANCE")?;
                if parser.peek_is_kw("CPERSQDIST") {
                    parser.next_token();
                }
                let (value, _) = parser
                    .value_nonnegative_f64(&format!("CAPACITANCE in {context}"), "CAPACITANCE")?;
                capacitance = Some(value);
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "MINENCLOSEDAREA" if !token.quoted => {
                let (value, _) = parser.value_nonnegative_f64(
                    &format!("MINENCLOSEDAREA in {context}"),
                    "MINENCLOSEDAREA",
                )?;
                // The Sky130 hvl tech LEF repeats this statement verbatim
                // on a layer; an identical repeat is tolerated, a
                // differing repeat is a named refusal (see module docs).
                match min_enclosed_area {
                    Some(existing) if existing != value => {
                        return Err(err_line(
                            token.line,
                            format!(
                                "duplicate MINENCLOSEDAREA statement in {context} with a different value ({existing} vs {value})"
                            ),
                        ));
                    }
                    _ => min_enclosed_area = Some(value),
                }
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            "ENCLOSURE" if !token.quoted => {
                let side = parser.value_token(&format!("ENCLOSURE in {context}"))?;
                let slot = if side.text.eq_ignore_ascii_case("BELOW") {
                    &mut enclosure_below
                } else if side.text.eq_ignore_ascii_case("ABOVE") {
                    &mut enclosure_above
                } else {
                    return Err(err_line(
                        side.line,
                        format!(
                            "unsupported ENCLOSURE form '{}' in {context}: only ENCLOSURE BELOW and ENCLOSURE ABOVE are retained in a LAYER",
                            side.text
                        ),
                    ));
                };
                ensure_not_duplicate(slot, &token, "ENCLOSURE")?;
                let (across, _) = parser
                    .value_nonnegative_f64(&format!("ENCLOSURE in {context}"), "ENCLOSURE")?;
                let (along, _) = parser
                    .value_nonnegative_f64(&format!("ENCLOSURE in {context}"), "ENCLOSURE")?;
                *slot = Some((across, along));
                parser.skip_to_statement_end(LAYER_STOPS);
            }
            _ if !token.quoted && LAYER_SKIPPED_STATEMENTS.contains(&upper.as_str()) => {
                // Enumerated-skip only (see module docs): census the kind
                // and consume to its `;` (stopping at END if the `;` is
                // missing, so the layer's own END handling still runs).
                // `&[]` stops, not LAYER_STOPS: inner tokens of a skipped
                // statement must not be mistaken for layer statements.
                skipped.push(upper.clone());
                parser.skip_to_statement_end(&[]);
            }
            _ if !token.quoted && upper.starts_with("ANTENNA") && upper.len() > 7 => {
                // Layer-level antenna statements (for example
                // ANTENNAMODEL, ANTENNADIFFAREARATIO with a PWL table):
                // enumerated-skip by kind, censused under the full kind.
                skipped.push(upper.clone());
                parser.skip_to_statement_end(&[]);
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!("unsupported LEF statement '{}' in {context}", token.text),
                ));
            }
        }
    }
}

fn parse_lef_via(
    parser: &mut Parser,
    start_line: usize,
    existing: &[LefVia],
    refs: &mut Vec<LayerRef>,
) -> Result<LefVia, LefDefError> {
    let name_token = parser.value_token(&format!("VIA statement at line {start_line}"))?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected via name after VIA at line {start_line}"),
        ));
    }
    let name = name_token.text.clone();
    if existing.iter().any(|via| via.name == name) {
        return Err(err_line(start_line, format!("duplicate LEF via '{name}'")));
    }
    // Optional `DEFAULT` token after the via name (`VIA name DEFAULT`).
    let is_default = if parser.peek_is_kw("DEFAULT") {
        parser.next_token();
        true
    } else {
        false
    };
    let mut rects: Vec<LefViaRect> = Vec::new();
    let mut resistance: Option<f64> = None;
    let mut current_layer: Option<String> = None;
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated VIA '{name}' started at line {start_line}: missing END {name}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            let end_token = parser.value_token(&format!("END of VIA '{name}'"))?;
            if end_token.text != name && !end_token.text.eq_ignore_ascii_case("VIA") {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "mismatched END '{}' for VIA '{name}' started at line {start_line}: expected END {name}",
                        end_token.text
                    ),
                ));
            }
            parser.consume_optional_semicolon();
            return Ok(LefVia {
                name,
                is_default,
                rects,
                resistance,
            });
        }
        let context = format!("VIA '{name}'");
        match token.text.to_ascii_uppercase().as_str() {
            "LAYER" if !token.quoted => {
                let layer_token = parser.value_token(&format!("LAYER in {context}"))?;
                if layer_token.text == ";" {
                    return Err(err_line(
                        layer_token.line,
                        format!("expected layer name after LAYER in {context}"),
                    ));
                }
                refs.push(LayerRef {
                    layer: layer_token.text.clone(),
                    line: token.line,
                    context: context.clone(),
                });
                current_layer = Some(layer_token.text.clone());
                parser.skip_to_statement_end(VIA_STOPS);
            }
            "RECT" if !token.quoted => {
                let Some(layer) = current_layer.clone() else {
                    return Err(err_line(
                        token.line,
                        format!("RECT in {context} appears before any LAYER statement"),
                    ));
                };
                let rect = parse_rect4(parser, &format!("RECT in {context}"))?;
                rects.push(LefViaRect { layer, rect });
                parser.skip_to_statement_end(VIA_STOPS);
            }
            "RESISTANCE" if !token.quoted => {
                ensure_not_duplicate(&resistance, &token, "RESISTANCE")?;
                let (value, _) = parser
                    .value_nonnegative_f64(&format!("RESISTANCE in {context}"), "RESISTANCE")?;
                resistance = Some(value);
                parser.skip_to_statement_end(VIA_STOPS);
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!("unsupported LEF statement '{}' in {context}", token.text),
                ));
            }
        }
    }
}

fn parse_lef_viarule(
    parser: &mut Parser,
    start_line: usize,
    existing: &[LefViaRule],
    refs: &mut Vec<LayerRef>,
) -> Result<LefViaRule, LefDefError> {
    let name_token = parser.value_token(&format!("VIARULE statement at line {start_line}"))?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected viarule name after VIARULE at line {start_line}"),
        ));
    }
    let name = name_token.text.clone();
    if existing.iter().any(|viarule| viarule.name == name) {
        return Err(err_line(
            start_line,
            format!("duplicate LEF viarule '{name}'"),
        ));
    }
    // Only the GENERATE form is retained (see the module docs): every
    // VIARULE in the measured Sky130 tech LEFs carries it, and the
    // explicit-rect form is a named refusal, never a silent drop.
    let generate_token = parser.value_token(&format!("VIARULE '{name}' at line {start_line}"))?;
    if !is_kw(&generate_token, "GENERATE") {
        return Err(err_line(
            generate_token.line,
            format!(
                "unsupported VIARULE '{}' form: expected GENERATE after the viarule name, found '{}'; only the GENERATE form is retained by this subset, and the non-GENERATE form is a named refusal",
                name, generate_token.text
            ),
        ));
    }
    let mut cut_layer: Option<String> = None;
    let mut rects: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut spacing_by: Option<(f64, f64)> = None;
    let mut enclosures: Vec<(String, f64, f64)> = Vec::new();
    let mut current_layer: Option<String> = None;
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated VIARULE '{name}' started at line {start_line}: missing END {name}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            let end_token = parser.value_token(&format!("END of VIARULE '{name}'"))?;
            if end_token.text != name && !end_token.text.eq_ignore_ascii_case("VIARULE") {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "mismatched END '{}' for VIARULE '{name}' started at line {start_line}: expected END {name}",
                        end_token.text
                    ),
                ));
            }
            parser.consume_optional_semicolon();
            return Ok(LefViaRule {
                name,
                generate: true,
                cut_layer,
                rects,
                spacing_by,
                enclosures,
            });
        }
        let context = format!("VIARULE '{name}'");
        match token.text.to_ascii_uppercase().as_str() {
            "LAYER" if !token.quoted => {
                let layer_token = parser.value_token(&format!("LAYER in {context}"))?;
                if layer_token.text == ";" || is_kw(&layer_token, "END") {
                    return Err(err_line(
                        layer_token.line,
                        format!("expected layer name after LAYER in {context}"),
                    ));
                }
                refs.push(LayerRef {
                    layer: layer_token.text.clone(),
                    line: token.line,
                    context: context.clone(),
                });
                current_layer = Some(layer_token.text.clone());
                parser.skip_to_statement_end(VIARULE_STOPS);
            }
            "ENCLOSURE" if !token.quoted => {
                let Some(layer) = current_layer.clone() else {
                    return Err(err_line(
                        token.line,
                        format!("ENCLOSURE in {context} appears before any LAYER statement"),
                    ));
                };
                let (across, _) = parser
                    .value_nonnegative_f64(&format!("ENCLOSURE in {context}"), "ENCLOSURE")?;
                let (along, _) = parser
                    .value_nonnegative_f64(&format!("ENCLOSURE in {context}"), "ENCLOSURE")?;
                enclosures.push((layer, across, along));
                parser.skip_to_statement_end(VIARULE_STOPS);
            }
            "RECT" if !token.quoted => {
                let Some(layer) = current_layer.clone() else {
                    return Err(err_line(
                        token.line,
                        format!("RECT in {context} appears before any LAYER statement"),
                    ));
                };
                let rect = parse_rect4(parser, &format!("RECT in {context}"))?;
                match &cut_layer {
                    None => cut_layer = Some(layer),
                    Some(existing) if *existing != layer => {
                        return Err(err_line(
                            token.line,
                            format!(
                                "RECT in {context} on layer '{layer}' follows RECTs on cut layer '{existing}': only a single cut-layer RECT group is retained in a VIARULE"
                            ),
                        ));
                    }
                    _ => {}
                }
                rects.push(rect);
                parser.skip_to_statement_end(VIARULE_STOPS);
            }
            "SPACING" if !token.quoted => {
                ensure_not_duplicate(&spacing_by, &token, "SPACING")?;
                let (x, _) =
                    parser.value_nonnegative_f64(&format!("SPACING in {context}"), "SPACING")?;
                let by_token = parser.value_token(&format!("SPACING in {context}"))?;
                if !is_kw(&by_token, "BY") {
                    return Err(err_line(
                        by_token.line,
                        format!(
                            "expected BY in SPACING in {context}, found '{}': only SPACING <x> BY <y> is retained in a VIARULE",
                            by_token.text
                        ),
                    ));
                }
                let (y, _) =
                    parser.value_nonnegative_f64(&format!("SPACING in {context}"), "SPACING")?;
                spacing_by = Some((x, y));
                parser.skip_to_statement_end(VIARULE_STOPS);
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!("unsupported LEF statement '{}' in {context}", token.text),
                ));
            }
        }
    }
}

/// Consume the value part of a macro `FOREIGN` statement (the keyword is
/// already consumed), accepting only its default form: a foreign cell name
/// with no point/orientation, or point `(0, 0)` with orientation `N` (the
/// LEF defaults; see the module documentation). The point may be written
/// bare (`0 0`, the LEF grammar form) or parenthesized (`( 0 0 )`, as some
/// writers emit). Any non-default point or orientation — the
/// macro-to-foreign-cell placement correspondence, which this subset does
/// not model — is a named refusal carrying the offending values, never a
/// silent drop. The terminating `;` is left for the caller's
/// `skip_to_statement_end`.
fn accept_default_foreign(parser: &mut Parser, context: &str) -> Result<(), LefDefError> {
    let name_token = parser.value_token("FOREIGN statement")?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected foreign cell name after FOREIGN in {context}"),
        ));
    }
    let refusal = |line: usize, point: (f64, f64), orient: &str| {
        err_line(
            line,
            format!(
                "unsupported FOREIGN statement in {context}: non-default point ({}, {}) \
                 with orientation '{orient}' is the macro-to-foreign-cell placement \
                 correspondence and is not retained by this subset; only the default \
                 FOREIGN form (no point/orientation, or (0 0) N) is accepted and skipped",
                point.0, point.1
            ),
        )
    };
    // Optional point: absent when the next token ends the statement.
    let is_statement_end = |parser: &Parser| {
        parser.peek().is_none_or(|token| {
            (!token.quoted && token.text == ";")
                || (!token.quoted
                    && (is_kw(token, "END")
                        || MACRO_STOPS.iter().any(|keyword| is_kw(token, keyword))))
        })
    };
    if is_statement_end(parser) {
        return Ok(());
    }
    let point_context = format!("FOREIGN point in {context}");
    let (x, y) = if parser.peek_is("(") {
        parser.next_token();
        let (x, _) = parser.value_f64(&point_context)?;
        let (y, _) = parser.value_f64(&point_context)?;
        let close = parser.value_token(&point_context)?;
        if close.text != ")" || close.quoted {
            return Err(err_line(
                close.line,
                format!(
                    "expected ')' after FOREIGN point in {context}, found '{}'",
                    close.text
                ),
            ));
        }
        (x, y)
    } else if parser
        .peek()
        .is_some_and(|token| !token.quoted && token.text.parse::<f64>().is_ok())
    {
        let (x, _) = parser.value_f64(&point_context)?;
        let (y, _) = parser.value_f64(&point_context)?;
        (x, y)
    } else {
        let token = parser.peek().cloned().expect("statement-end checked above");
        return Err(err_line(
            token.line,
            format!(
                "unsupported FOREIGN statement in {context}: expected a point or ';' \
                 after the foreign cell name, found '{}'",
                token.text
            ),
        ));
    };
    // Optional orientation, defaulting to N. LEF grammar allows it only
    // after a point.
    let orient = if is_statement_end(parser) {
        "N".to_string()
    } else {
        let token = parser.value_token("FOREIGN orientation")?;
        if token.quoted {
            return Err(err_line(
                token.line,
                format!(
                    "unsupported FOREIGN orientation '{}' in {context}",
                    token.text
                ),
            ));
        }
        token.text.to_ascii_uppercase()
    };
    const ORIENTATIONS: &[&str] = &["N", "W", "S", "E", "FN", "FS", "FW", "FE"];
    if !ORIENTATIONS.contains(&orient.as_str()) {
        return Err(err_line(
            parser.peek().map_or(name_token.line, |token| token.line),
            format!(
                "unsupported FOREIGN orientation '{orient}' in {context}: expected one of {}",
                ORIENTATIONS.join(", ")
            ),
        ));
    }
    if x != 0.0 || y != 0.0 || orient != "N" {
        return Err(refusal(name_token.line, (x, y), &orient));
    }
    Ok(())
}

/// Whether `token` begins a new pin-level statement (or ends the pin), used
/// to tell a missing-`;` statement boundary from an unexpected extra token.
fn is_pin_statement_boundary(token: &Token) -> bool {
    !token.quoted
        && (PIN_STOPS
            .iter()
            .any(|keyword| token.text.eq_ignore_ascii_case(keyword))
            || token.text.len() > 7
                && token
                    .text
                    .get(..7)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ANTENNA")))
}

fn parse_lef_pin(
    parser: &mut Parser,
    macro_name: &str,
    start_line: usize,
    existing: &[LefPin],
    refs: &mut Vec<LayerRef>,
) -> Result<LefPin, LefDefError> {
    let name_token = parser.value_token(&format!("PIN statement at line {start_line}"))?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected pin name after PIN at line {start_line}"),
        ));
    }
    let name = name_token.text.clone();
    if existing.iter().any(|pin| pin.name == name) {
        return Err(err_line(
            start_line,
            format!("duplicate PIN '{name}' in MACRO '{macro_name}'"),
        ));
    }
    let context = format!("PIN '{name}' in MACRO '{macro_name}'");
    let mut direction: Option<String> = None;
    let mut pin_use: Option<String> = None;
    let mut shape: Option<String> = None;
    let mut antenna: Vec<LefAntennaArea> = Vec::new();
    let mut ports: Vec<LefPort> = Vec::new();
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated PIN '{name}' in MACRO '{macro_name}' started at line {start_line}: missing END {name}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            // `END <pin name>` (or the `END PIN` alias) closes the pin; a
            // bare `END` followed by the next statement also closes it.
            match parser.peek().cloned() {
                Some(next) if next.text == name || is_kw(&next, "PIN") => {
                    parser.next_token();
                    parser.consume_optional_semicolon();
                    return Ok(LefPin {
                        name,
                        direction,
                        use_: pin_use,
                        shape,
                        antenna,
                        ports,
                    });
                }
                Some(next)
                    if is_pin_statement_boundary(&next)
                        || MACRO_STOPS
                            .iter()
                            .any(|keyword| next.text.eq_ignore_ascii_case(keyword)) =>
                {
                    return Ok(LefPin {
                        name,
                        direction,
                        use_: pin_use,
                        shape,
                        antenna,
                        ports,
                    });
                }
                Some(next) => {
                    return Err(err_line(
                        next.line,
                        format!(
                            "mismatched END '{}' for PIN '{name}' in MACRO '{macro_name}' started at line {start_line}: expected END {name}",
                            next.text
                        ),
                    ));
                }
                None => {
                    return Err(err_line(
                        start_line,
                        format!(
                            "unterminated PIN '{name}' in MACRO '{macro_name}' started at line {start_line}: missing END {name}"
                        ),
                    ));
                }
            }
        }
        let upper = token.text.to_ascii_uppercase();
        if upper.starts_with("ANTENNA") && upper.len() > 7 && !token.quoted {
            let (area, _) =
                parser.value_nonnegative_f64(&format!("{upper} in {context}"), &upper)?;
            // Optional layer name (for example ANTENNAPARTIALMETALAREA).
            // A further bare number is not a layer: that form (e.g. several
            // area/layer pairs) is not retained by this subset.
            let mut layer: Option<String> = None;
            if let Some(next) = parser.peek().cloned()
                && !(next.text == ";" && !next.quoted)
                && !is_pin_statement_boundary(&next)
            {
                if next.text.parse::<f64>().is_ok() {
                    return Err(err_line(
                        next.line,
                        format!(
                            "unsupported {upper} statement in {context}: expected an area and at most one layer name, found '{}'",
                            next.text
                        ),
                    ));
                }
                let layer_token = parser.next_token().expect("peeked above");
                refs.push(LayerRef {
                    layer: layer_token.text.clone(),
                    line: token.line,
                    context: format!("{upper} statement in {context}"),
                });
                layer = Some(layer_token.text.clone());
            }
            if let Some(next) = parser.peek().cloned()
                && !(next.text == ";" && !next.quoted)
                && !is_pin_statement_boundary(&next)
            {
                return Err(err_line(
                    next.line,
                    format!(
                        "unsupported {upper} statement in {context}: unexpected token '{}' after the area{}
                            ; only '<area> [layer]' is retained",
                        next.text,
                        layer.as_deref().map_or("", |_| " and layer"),
                    ),
                ));
            }
            antenna.push(LefAntennaArea {
                kind: upper,
                area,
                layer,
            });
            parser.skip_to_statement_end(PIN_STOPS);
            continue;
        }
        match upper.as_str() {
            "DIRECTION" if !token.quoted => {
                ensure_not_duplicate(&direction, &token, "DIRECTION")?;
                let value = parser.value_token(&format!("DIRECTION in {context}"))?;
                if value.text == ";" {
                    return Err(err_line(
                        value.line,
                        format!("expected value after DIRECTION in {context}"),
                    ));
                }
                direction = Some(value.text.clone());
                parser.skip_to_statement_end(PIN_STOPS);
            }
            "USE" if !token.quoted => {
                ensure_not_duplicate(&pin_use, &token, "USE")?;
                let value = parser.value_token(&format!("USE in {context}"))?;
                if value.text == ";" {
                    return Err(err_line(
                        value.line,
                        format!("expected value after USE in {context}"),
                    ));
                }
                pin_use = Some(value.text.clone());
                parser.skip_to_statement_end(PIN_STOPS);
            }
            "SHAPE" if !token.quoted => {
                ensure_not_duplicate(&shape, &token, "SHAPE")?;
                let value = parser.value_token(&format!("SHAPE in {context}"))?;
                if value.text == ";" {
                    return Err(err_line(
                        value.line,
                        format!("expected value after SHAPE in {context}"),
                    ));
                }
                shape = Some(value.text.clone());
                parser.skip_to_statement_end(PIN_STOPS);
            }
            "PORT" if !token.quoted => {
                let port_start = token.line;
                let port_context = format!("PORT of PIN '{name}' in MACRO '{macro_name}'");
                let mut shapes: Vec<LefPortShape> = Vec::new();
                let mut current_layer: Option<String> = None;
                loop {
                    let Some(port_token) = parser.next_token() else {
                        return Err(err_line(
                            port_start,
                            format!(
                                "unterminated PORT of PIN '{name}' in MACRO '{macro_name}' started at line {port_start}: missing END"
                            ),
                        ));
                    };
                    if port_token.text == ";" && !port_token.quoted {
                        continue;
                    }
                    if is_kw(&port_token, "END") {
                        // Bare END closes the PORT. (Not `END PORT`: that
                        // would be indistinguishable from a bare END that
                        // closes one PORT before the next PORT statement.)
                        break;
                    }
                    match port_token.text.to_ascii_uppercase().as_str() {
                        "LAYER" if !port_token.quoted => {
                            let layer_token =
                                parser.value_token(&format!("LAYER in {port_context}"))?;
                            if layer_token.text == ";" {
                                return Err(err_line(
                                    layer_token.line,
                                    format!("expected layer name after LAYER in {port_context}"),
                                ));
                            }
                            refs.push(LayerRef {
                                layer: layer_token.text.clone(),
                                line: port_token.line,
                                context: port_context.clone(),
                            });
                            current_layer = Some(layer_token.text.clone());
                            parser.skip_to_statement_end(PORT_STOPS);
                        }
                        "RECT" if !port_token.quoted => {
                            let Some(layer) = current_layer.clone() else {
                                return Err(err_line(
                                    port_token.line,
                                    format!(
                                        "RECT in {port_context} appears before any LAYER statement"
                                    ),
                                ));
                            };
                            let rect = parse_rect4(parser, &format!("RECT in {port_context}"))?;
                            shapes.push(LefPortShape {
                                layer,
                                shape: LefShape::Rect(rect),
                            });
                            parser.skip_to_statement_end(PORT_STOPS);
                        }
                        "POLYGON" if !port_token.quoted => {
                            let Some(layer) = current_layer.clone() else {
                                return Err(err_line(
                                    port_token.line,
                                    format!(
                                        "POLYGON in {port_context} appears before any LAYER statement"
                                    ),
                                ));
                            };
                            let points = parse_polygon_points(
                                parser,
                                &format!("PORT of PIN '{name}' in MACRO '{macro_name}'"),
                            )?;
                            shapes.push(LefPortShape {
                                layer,
                                shape: LefShape::Polygon(points),
                            });
                            parser.skip_to_statement_end(PORT_STOPS);
                        }
                        _ => {
                            return Err(err_line(
                                port_token.line,
                                format!(
                                    "unsupported statement '{}' in {port_context}",
                                    port_token.text
                                ),
                            ));
                        }
                    }
                }
                ports.push(LefPort { shapes });
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!("unsupported LEF statement '{}' in {context}", token.text),
                ));
            }
        }
    }
}

fn parse_lef_macro(
    parser: &mut Parser,
    start_line: usize,
    existing: &[LefMacro],
    refs: &mut Vec<LayerRef>,
    skipped: &mut Vec<String>,
) -> Result<LefMacro, LefDefError> {
    let name_token = parser.value_token(&format!("MACRO statement at line {start_line}"))?;
    if name_token.text == ";" || is_kw(&name_token, "END") {
        return Err(err_line(
            name_token.line,
            format!("expected macro name after MACRO at line {start_line}"),
        ));
    }
    let name = name_token.text.clone();
    if existing.iter().any(|mac| mac.name == name) {
        return Err(err_line(
            start_line,
            format!("duplicate LEF macro '{name}'"),
        ));
    }
    let mut class: Option<String> = None;
    let mut size: Option<(f64, f64)> = None;
    let mut origin: (f64, f64) = (0.0, 0.0);
    let mut origin_seen = false;
    let mut site: Option<String> = None;
    let mut obs: Vec<LefObsRect> = Vec::new();
    let mut obs_polygons: Vec<LefObsPolygon> = Vec::new();
    let mut pins: Vec<LefPin> = Vec::new();
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated MACRO '{name}' started at line {start_line}: missing END {name}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            let end_token = parser.value_token(&format!("END of MACRO '{name}'"))?;
            if end_token.text != name && !end_token.text.eq_ignore_ascii_case("MACRO") {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "mismatched END '{}' for MACRO '{name}' started at line {start_line}: expected END {name}",
                        end_token.text
                    ),
                ));
            }
            parser.consume_optional_semicolon();
            return Ok(LefMacro {
                name,
                class,
                size,
                origin,
                site,
                obs,
                obs_polygons,
                pins,
            });
        }
        let context = format!("MACRO '{name}'");
        match token.text.to_ascii_uppercase().as_str() {
            "CLASS" if !token.quoted => {
                ensure_not_duplicate(&class, &token, "CLASS")?;
                let value = parser.value_token(&format!("CLASS in {context}"))?;
                class = Some(value.text.clone());
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "FOREIGN" if !token.quoted => {
                // `FOREIGN` may repeat (one per foreign cell); only the
                // default offset/orientation form is accepted and recorded
                // as skipped — see `accept_default_foreign`.
                accept_default_foreign(parser, &context)?;
                skipped.push("FOREIGN".to_string());
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "SIZE" if !token.quoted => {
                ensure_not_duplicate(&size, &token, "SIZE")?;
                let (w, _) = parser.value_f64(&format!("SIZE in {context}"))?;
                parser.expect_kw("BY", &format!("SIZE in {context}"))?;
                let (h, _) = parser.value_f64(&format!("SIZE in {context}"))?;
                size = Some((w, h));
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "ORIGIN" if !token.quoted => {
                if origin_seen {
                    return Err(err_line(
                        token.line,
                        format!("duplicate ORIGIN statement in {context}"),
                    ));
                }
                origin_seen = true;
                let (x, _) = parser.value_f64(&format!("ORIGIN in {context}"))?;
                let (y, _) = parser.value_f64(&format!("ORIGIN in {context}"))?;
                origin = (x, y);
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "SITE" if !token.quoted => {
                ensure_not_duplicate(&site, &token, "SITE")?;
                let value = parser.value_token(&format!("SITE in {context}"))?;
                if value.text == ";" {
                    return Err(err_line(
                        value.line,
                        format!("expected site name after SITE in {context}"),
                    ));
                }
                site = Some(value.text.clone());
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "SYMMETRY" if !token.quoted => {
                // Documented as ignored: placement symmetry, not geometry.
                skipped.push("SYMMETRY".to_string());
                parser.skip_to_statement_end(MACRO_STOPS);
            }
            "PIN" if !token.quoted => {
                let pin = parse_lef_pin(parser, &name, token.line, &pins, refs)?;
                pins.push(pin);
            }
            "OBS" if !token.quoted => {
                let obs_start = token.line;
                let mut current_layer: Option<String> = None;
                loop {
                    let Some(obs_token) = parser.next_token() else {
                        return Err(err_line(
                            obs_start,
                            format!(
                                "unterminated OBS in MACRO '{name}' started at line {obs_start}: missing END"
                            ),
                        ));
                    };
                    if obs_token.text == ";" && !obs_token.quoted {
                        continue;
                    }
                    if is_kw(&obs_token, "END") {
                        break;
                    }
                    let obs_context = format!("OBS of MACRO '{name}'");
                    match obs_token.text.to_ascii_uppercase().as_str() {
                        "LAYER" if !obs_token.quoted => {
                            let layer_token =
                                parser.value_token(&format!("LAYER in {obs_context}"))?;
                            if layer_token.text == ";" {
                                return Err(err_line(
                                    layer_token.line,
                                    format!("expected layer name after LAYER in {obs_context}"),
                                ));
                            }
                            refs.push(LayerRef {
                                layer: layer_token.text.clone(),
                                line: obs_token.line,
                                context: obs_context.clone(),
                            });
                            current_layer = Some(layer_token.text.clone());
                            parser.skip_to_statement_end(OBS_STOPS);
                        }
                        "RECT" if !obs_token.quoted => {
                            let Some(layer) = current_layer.clone() else {
                                return Err(err_line(
                                    obs_token.line,
                                    format!(
                                        "RECT in {obs_context} appears before any LAYER statement"
                                    ),
                                ));
                            };
                            let rect = parse_rect4(parser, &format!("RECT in {obs_context}"))?;
                            obs.push(LefObsRect { layer, rect });
                            parser.skip_to_statement_end(OBS_STOPS);
                        }
                        "POLYGON" if !obs_token.quoted => {
                            let Some(layer) = current_layer.clone() else {
                                return Err(err_line(
                                    obs_token.line,
                                    format!(
                                        "POLYGON in {obs_context} appears before any LAYER statement"
                                    ),
                                ));
                            };
                            let points = parse_polygon_points(parser, &obs_context)?;
                            obs_polygons.push(LefObsPolygon { layer, points });
                            parser.skip_to_statement_end(OBS_STOPS);
                        }
                        _ => {
                            return Err(err_line(
                                obs_token.line,
                                format!(
                                    "unsupported statement '{}' in {obs_context}",
                                    obs_token.text
                                ),
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(err_line(
                    token.line,
                    format!("unsupported LEF statement '{}' in {context}", token.text),
                ));
            }
        }
    }
}

/// Consume a record-skipped top-level block (`SITE` or
/// `PROPERTYDEFINITIONS`; see the module docs) to its matching `END`.
///
/// For the named kind (`SITE name`) the name is read first and the block
/// is consumed until `END <name>` (or the lenient `END <kind>` alias,
/// mirroring `VIA`/`MACRO`); the block body is flat `;`-terminated
/// statements, so consuming to the matching `END` — not to the first
/// inner `;` — is the whole consumption. For `PROPERTYDEFINITIONS`
/// there is no name and the block ends at `END PROPERTYDEFINITIONS`.
/// An `END` naming anything else, or EOF before the matching `END`, is
/// a named refusal. The caller records the census entry (`"SITE"` /
/// `"PROPERTYDEFINITIONS"`). (`VIARULE` blocks are parsed into the
/// retained model by `parse_lef_viarule`, not skipped here.)
fn skip_top_level_skipped_block(
    parser: &mut Parser,
    kind: &str,
    start_line: usize,
    named: bool,
) -> Result<(), LefDefError> {
    let expected_end = if named {
        let name_token = parser.value_token(&format!("{kind} statement at line {start_line}"))?;
        if name_token.text == ";" || is_kw(&name_token, "END") {
            return Err(err_line(
                name_token.line,
                format!("expected name after {kind} at line {start_line}"),
            ));
        }
        name_token.text.clone()
    } else {
        kind.to_string()
    };
    loop {
        let Some(token) = parser.next_token() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated {kind} '{expected_end}' started at line {start_line}: missing END {expected_end}"
                ),
            ));
        };
        if token.text == ";" && !token.quoted {
            continue;
        }
        if is_kw(&token, "END") {
            let end_token = parser.value_token(&format!("END of {kind} '{expected_end}'"))?;
            if end_token.text == expected_end || end_token.text.eq_ignore_ascii_case(kind) {
                parser.consume_optional_semicolon();
                return Ok(());
            }
            return Err(err_line(
                end_token.line,
                format!(
                    "mismatched END '{}' for {kind} '{expected_end}' started at line {start_line}: expected END {expected_end}",
                    end_token.text
                ),
            ));
        }
    }
}

/// Parse LEF text in the bounded subset documented at the module level.
pub fn parse_lef(text: &str) -> Result<LefLibrary, LefDefError> {
    LefLibrary::parse(text)
}

/// Parse LEF text like [`parse_lef`], but defer the end-of-parse
/// layer-reference validation: layers referenced by `VIA`/macro geometry
/// need not be declared in this file. This exists solely to parse a
/// macro-only LEF (which declares no layers, so strict [`parse_lef`] refuses
/// it at its first undeclared layer) for a subsequent
/// [`LefLibrary::merge_tech`] with a technology library that supplies the
/// declarations. A library parsed this way is not validated until it is
/// written: callers must route it through [`write_lef`] (directly, or via
/// `TechnologyStore::save_new`/`save_at`) after merging, which refuses any
/// still-undeclared layer by name.
pub fn parse_lef_without_layer_validation(text: &str) -> Result<LefLibrary, LefDefError> {
    LefLibrary::parse_without_layer_validation(text)
}

impl std::str::FromStr for LefLibrary {
    type Err = LefDefError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        LefLibrary::parse(text)
    }
}

/// Merge one integer header field (`DATABASE MICRONS`) across a merge:
/// `undeclared` is the parser default standing for "absent" (see
/// [`LefLibrary::merge_tech`]); exactly one non-default side wins, two
/// differing non-default sides are a named refusal.
fn merge_declared_header_i64(
    macro_value: i64,
    tech_value: i64,
    undeclared: i64,
    field: &str,
) -> Result<i64, LefDefError> {
    if macro_value == undeclared {
        Ok(tech_value)
    } else if tech_value == undeclared || tech_value == macro_value {
        Ok(macro_value)
    } else {
        Err(LefDefError::new(format!(
            "conflicting {field} values in merged libraries: macro declares \
             {macro_value}, technology declares {tech_value}"
        )))
    }
}

/// The string twin of [`merge_declared_header_i64`] (for `BUSBITCHARS` /
/// `DIVIDERCHAR`).
fn merge_declared_header_string(
    macro_value: &str,
    tech_value: &str,
    undeclared: &str,
    field: &str,
) -> Result<String, LefDefError> {
    if macro_value == undeclared {
        Ok(tech_value.to_string())
    } else if tech_value == undeclared || tech_value == macro_value {
        Ok(macro_value.to_string())
    } else {
        Err(LefDefError::new(format!(
            "conflicting {field} values in merged libraries: macro declares \
             '{macro_value}', technology declares '{tech_value}'"
        )))
    }
}

impl LefLibrary {
    /// Parse LEF text in the bounded subset documented at the module level.
    pub fn parse(text: &str) -> Result<LefLibrary, LefDefError> {
        Self::parse_impl(text, true)
    }

    /// Parse LEF text like [`Self::parse`], but defer the end-of-parse
    /// layer-reference validation (see
    /// [`parse_lef_without_layer_validation`]): the returned library may
    /// reference layers it does not declare, for a later
    /// [`Self::merge_tech`] to supply. Validate the merged result with
    /// [`write_lef`] before trusting or storing it.
    pub fn parse_without_layer_validation(text: &str) -> Result<LefLibrary, LefDefError> {
        Self::parse_impl(text, false)
    }

    fn parse_impl(text: &str, validate_layer_refs: bool) -> Result<LefLibrary, LefDefError> {
        let mut parser = Parser::new(lex(text)?);
        let mut library = LefLibrary {
            version: None,
            busbitchars: "[]".to_string(),
            dividerchar: "/".to_string(),
            dbu_per_micron: DEFAULT_DBU_PER_MICRON,
            layers: Vec::new(),
            vias: Vec::new(),
            viarules: Vec::new(),
            macros: Vec::new(),
            skipped: Vec::new(),
        };
        let mut refs: Vec<LayerRef> = Vec::new();
        'top: while let Some(token) = parser.next_token() {
            if token.text == ";" && !token.quoted {
                continue;
            }
            let upper = token.text.to_ascii_uppercase();
            match upper.as_str() {
                "VERSION" if !token.quoted => {
                    let value = parser.value_token("VERSION statement")?;
                    library.version = Some(value.text.clone());
                    parser.consume_optional_semicolon();
                }
                "BUSBITCHARS" if !token.quoted => {
                    let value = parser.value_token("BUSBITCHARS statement")?;
                    library.busbitchars = value.text.clone();
                    parser.consume_optional_semicolon();
                }
                "DIVIDERCHAR" if !token.quoted => {
                    let value = parser.value_token("DIVIDERCHAR statement")?;
                    library.dividerchar = value.text.clone();
                    parser.consume_optional_semicolon();
                }
                "UNITS" if !token.quoted => {
                    let start_line = token.line;
                    loop {
                        let Some(inner) = parser.next_token() else {
                            return Err(err_line(
                                start_line,
                                format!(
                                    "unterminated UNITS started at line {start_line}: missing END UNITS"
                                ),
                            ));
                        };
                        if inner.text == ";" && !inner.quoted {
                            continue;
                        }
                        if is_kw(&inner, "END") {
                            parser
                                .expect_kw("UNITS", &format!("END UNITS at line {start_line}"))?;
                            parser.consume_optional_semicolon();
                            break;
                        }
                        if is_kw(&inner, "DATABASE") {
                            parser.expect_kw(
                                "MICRONS",
                                &format!("DATABASE statement in UNITS at line {start_line}"),
                            )?;
                            let (value, value_token) = parser.value_i64(&format!(
                                "DATABASE MICRONS in UNITS at line {start_line}"
                            ))?;
                            if value <= 0 {
                                return Err(err_line(
                                    value_token.line,
                                    format!(
                                        "DATABASE MICRONS in UNITS must be positive, found '{value}'"
                                    ),
                                ));
                            }
                            library.dbu_per_micron = value;
                            parser.skip_to_statement_end(&["DATABASE", "END"]);
                        } else {
                            // Other unit categories are documented as ignored.
                            library.skipped.push(inner.text.to_ascii_uppercase());
                            parser.skip_to_statement_end(&["DATABASE", "END"]);
                        }
                    }
                }
                "LAYER" if !token.quoted => {
                    let layer = parse_lef_layer(
                        &mut parser,
                        token.line,
                        &library.layers,
                        &mut library.skipped,
                    )?;
                    library.layers.push(layer);
                }
                "SITE" if !token.quoted => {
                    // Top-level SITE section: record-skip (see module
                    // docs). The `SITE name ;` statement inside a MACRO
                    // is handled by the macro parser and unaffected.
                    skip_top_level_skipped_block(&mut parser, "SITE", token.line, true)?;
                    library.skipped.push("SITE".to_string());
                }
                "VIARULE" if !token.quoted => {
                    // Retained GENERATE form (see parse_lef_viarule and
                    // the module docs); no census entry is recorded for
                    // a parsed block.
                    let viarule =
                        parse_lef_viarule(&mut parser, token.line, &library.viarules, &mut refs)?;
                    library.viarules.push(viarule);
                }
                "PROPERTYDEFINITIONS" if !token.quoted => {
                    skip_top_level_skipped_block(
                        &mut parser,
                        "PROPERTYDEFINITIONS",
                        token.line,
                        false,
                    )?;
                    library.skipped.push("PROPERTYDEFINITIONS".to_string());
                }
                "VIA" if !token.quoted => {
                    let via = parse_lef_via(&mut parser, token.line, &library.vias, &mut refs)?;
                    library.vias.push(via);
                }
                "MACRO" if !token.quoted => {
                    let mac = parse_lef_macro(
                        &mut parser,
                        token.line,
                        &library.macros,
                        &mut refs,
                        &mut library.skipped,
                    )?;
                    library.macros.push(mac);
                }
                "END" if !token.quoted => {
                    let end_token = parser.value_token("END LIBRARY statement")?;
                    if end_token.text.eq_ignore_ascii_case("LIBRARY") {
                        break 'top;
                    }
                    return Err(err_line(
                        end_token.line,
                        format!("unsupported LEF statement 'END {}'", end_token.text),
                    ));
                }
                other if !token.quoted && LEF_IGNORED_SINGLETONS.contains(&other) => {
                    library.skipped.push(other.to_string());
                    parser.skip_until_semicolon();
                }
                _ => {
                    return Err(err_line(
                        token.line,
                        format!("unsupported LEF statement/section '{}'", token.text),
                    ));
                }
            }
        }
        if validate_layer_refs {
            let layer_names: BTreeSet<&str> = library
                .layers
                .iter()
                .map(|layer| layer.name.as_str())
                .collect();
            for reference in &refs {
                if !layer_names.contains(reference.layer.as_str()) {
                    return Err(err_line(
                        reference.line,
                        format!(
                            "unknown layer '{}' in {}",
                            reference.layer, reference.context
                        ),
                    ));
                }
            }
        }
        Ok(library)
    }

    /// Merge a parsed technology library into this (macro) library,
    /// returning the merged library: layers are `tech.layers` followed by
    /// this library's layers, vias and viarules likewise, and macros are
    /// this library's macros (the technology argument supplies structure, the receiver
    /// supplies cells — ONE tech + ONE macro library per merge). The
    /// receiver is typically parsed with
    /// [`Self::parse_without_layer_validation`], because a macro-only LEF
    /// declares no layers and strict [`Self::parse`] would refuse it before
    /// the technology could supply them; this method deliberately does not
    /// validate layer references itself, so validate the result through
    /// [`write_lef`] (as the technology store's save paths do), which
    /// refuses any layer still undeclared after the merge by name.
    ///
    /// Header fields: `version` is the receiver's when declared, else the
    /// technology's. For `dbu_per_micron`, `busbitchars` and `dividerchar`
    /// the parsers' defaults ([`DEFAULT_DBU_PER_MICRON`], `"[]"`, `"/"`)
    /// stand for "undeclared" (an explicit statement of the default value
    /// is indistinguishable from absence after parsing, and merges to the
    /// same value): if exactly one side differs from its default, that
    /// side wins; if both differ from the default and disagree, the merge
    /// is refused naming the field and both values.
    ///
    /// Named refusals (`LefDefError`, never a silent drop):
    ///
    /// - a layer name declared in both libraries:
    ///   `duplicate layer '<name>' declared in both technology and macro libraries`;
    /// - a via name declared in both libraries:
    ///   `duplicate via '<name>' declared in both technology and macro libraries`;
    /// - a viarule name declared in both libraries, likewise;
    /// - differing declared `DATABASE MICRONS` values:
    ///   `conflicting DATABASE MICRONS values in merged libraries: macro
    ///   declares <A>, technology declares <B>` (likewise `BUSBITCHARS` /
    ///   `DIVIDERCHAR`, quoted);
    /// - a technology library declaring macros (a tech file is layers/vias
    ///   only in this merge): `technology library declares macro '<name>': ...`.
    ///
    /// The merged [`LefLibrary::skipped`] census is the technology's
    /// entries followed by the receiver's, each in its own file order
    /// (technology first, then macro — the order the merged library's
    /// documentation is read in: structure before cells).
    pub fn merge_tech(self, tech: LefLibrary) -> Result<LefLibrary, LefDefError> {
        let tech_layer_names: BTreeSet<&str> = tech
            .layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        for layer in &self.layers {
            if tech_layer_names.contains(layer.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate layer '{}' declared in both technology and macro libraries",
                    layer.name
                )));
            }
        }
        let tech_via_names: BTreeSet<&str> =
            tech.vias.iter().map(|via| via.name.as_str()).collect();
        for via in &self.vias {
            if tech_via_names.contains(via.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate via '{}' declared in both technology and macro libraries",
                    via.name
                )));
            }
        }
        let tech_viarule_names: BTreeSet<&str> = tech
            .viarules
            .iter()
            .map(|viarule| viarule.name.as_str())
            .collect();
        for viarule in &self.viarules {
            if tech_viarule_names.contains(viarule.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate viarule '{}' declared in both technology and macro libraries",
                    viarule.name
                )));
            }
        }
        if let Some(mac) = tech.macros.first() {
            return Err(LefDefError::new(format!(
                "technology library declares macro '{}': a technology library merged \
                 with merge_tech supplies layers and vias only; pass the macro \
                 definitions in the base (macro) library",
                mac.name
            )));
        }
        let dbu_per_micron = merge_declared_header_i64(
            self.dbu_per_micron,
            tech.dbu_per_micron,
            DEFAULT_DBU_PER_MICRON,
            "DATABASE MICRONS",
        )?;
        let busbitchars = merge_declared_header_string(
            &self.busbitchars,
            &tech.busbitchars,
            "[]",
            "BUSBITCHARS",
        )?;
        let dividerchar =
            merge_declared_header_string(&self.dividerchar, &tech.dividerchar, "/", "DIVIDERCHAR")?;
        let version = self.version.clone().or_else(|| tech.version.clone());
        let mut layers = tech.layers;
        layers.extend(self.layers);
        let mut vias = tech.vias;
        vias.extend(self.vias);
        let mut viarules = tech.viarules;
        viarules.extend(self.viarules);
        let mut skipped = tech.skipped;
        skipped.extend(self.skipped);
        Ok(LefLibrary {
            version,
            busbitchars,
            dividerchar,
            dbu_per_micron,
            layers,
            vias,
            viarules,
            macros: self.macros,
            skipped,
        })
    }

    /// Build the local [`Technology`] view: routing/cut layers only, in LEF
    /// file order, `gds_layer` starting at 1 and `gds_datatype` equal to the
    /// zero-based position among included layers. Each included layer also
    /// carries its parsed LEF routing attributes (`preferred_direction` as
    /// written, `width_um`/`spacing_um`/`pitch_um` in micrometres), with
    /// `None` where the source declared no such statement; MASTERSLICE
    /// and OVERLAP layers are excluded with their attributes, before
    /// indexing, as before for MASTERSLICE. A non-positive
    /// `dbu_per_micron` is reported as [`DEFAULT_DBU_PER_MICRON`].
    pub fn to_technology(&self, name: impl Into<String>) -> Technology {
        let dbu_per_micron = if self.dbu_per_micron > 0 {
            self.dbu_per_micron
        } else {
            DEFAULT_DBU_PER_MICRON
        };
        let mut layers = Vec::new();
        for layer in &self.layers {
            let purpose = match layer.layer_type {
                LefLayerType::Routing => "drawing",
                LefLayerType::Cut => "cut",
                // Excluded before indexing, exactly like MASTERSLICE:
                // neither consumes an included-order index.
                LefLayerType::Masterslice | LefLayerType::Overlap => continue,
            };
            let index = layers.len();
            layers.push(TechnologyLayer {
                name: layer.name.clone(),
                purpose: purpose.to_string(),
                gds_layer: u16::try_from(index + 1).unwrap_or(u16::MAX),
                gds_datatype: u16::try_from(index).unwrap_or(u16::MAX),
                layer_type: layer.layer_type,
                // Preserve the routing attributes the LEF parser retained,
                // verbatim; absent statements stay `None` (never invented).
                preferred_direction: layer.direction.clone(),
                width_um: layer.width,
                spacing_um: layer.spacing,
                pitch_um: layer.pitch,
            });
        }
        Technology {
            name: name.into(),
            dbu_per_micron,
            layers,
        }
    }

    /// Map one LEF `DIRECTION` value to a router preference: `HORIZONTAL`
    /// (trimmed, case-insensitive) to [`PreferredDirection::Horizontal`] and
    /// `VERTICAL` to [`PreferredDirection::Vertical`]. Absent values, `ANY`
    /// and every other token yield `None`, leaving the surface's alternation
    /// in place.
    fn preferred_direction_from_lef_direction(
        direction: Option<&str>,
    ) -> Option<PreferredDirection> {
        let direction = direction?.trim();
        if direction.eq_ignore_ascii_case("HORIZONTAL") {
            Some(PreferredDirection::Horizontal)
        } else if direction.eq_ignore_ascii_case("VERTICAL") {
            Some(PreferredDirection::Vertical)
        } else {
            None
        }
    }

    /// The included LEF layer numbered `(gds_layer, gds_datatype)` under the
    /// [`Self::to_technology`] convention, or `None` when no included layer
    /// has exactly that pair. Layers are iterated directly (identical
    /// MASTERSLICE/OVERLAP skip, before indexing) rather than routed
    /// through the [`Technology`] view, which is a lossy numbering
    /// projection of the same layers.
    fn included_layer_for_gds_pair(&self, pair: (u16, u16)) -> Option<&LefLayer> {
        let mut index = 0usize;
        for layer in &self.layers {
            if matches!(
                layer.layer_type,
                LefLayerType::Masterslice | LefLayerType::Overlap
            ) {
                continue;
            }
            if index + 1 == usize::from(pair.0) && index == usize::from(pair.1) {
                return Some(layer);
            }
            index += 1;
        }
        None
    }

    /// Preferred-direction overrides for a router stack of
    /// `(gds_layer, gds_datatype)` pairs, aligned positionally with `stack`
    /// (duplicate pairs are resolved per position).
    ///
    /// Numbering reuses [`Self::to_technology`]: MASTERSLICE and OVERLAP
    /// layers are excluded before indexing, so included index `i` denotes
    /// the pair
    /// `(i + 1, i)`, and a layout pair maps to a LEF layer only on an exact
    /// match of both numbers. The entry is `Some` only for a pair mapping to
    /// a `ROUTING` layer whose `DIRECTION` is `HORIZONTAL` or `VERTICAL`
    /// (see `preferred_direction_from_lef_direction`); unmapped pairs,
    /// wrong-datatype pairs, CUT layers and absent/`ANY`/unrecognized
    /// directions are `None`, so the surface keeps its existing alternation
    /// for those entries. A `Some` value is a soft preference only: the
    /// router penalizes (does not forbid) moves against it.
    ///
    /// Exact-pair matching reduces but cannot eliminate mislabelling: a
    /// foreign layout's coincidental pair (for example `(1, 0)`) can denote a
    /// different metal. These overrides are truthful only under DEF-import
    /// provenance (the layout numbering came from this LEF) or an asserted
    /// LEF-order numbering. Spacing, width, grid and via cost are not derived
    /// here; no field of this method returns them.
    pub fn preferred_directions_for_stack(
        &self,
        stack: &[(u16, u16)],
    ) -> Vec<Option<PreferredDirection>> {
        stack
            .iter()
            .map(|&pair| {
                let layer = self.included_layer_for_gds_pair(pair)?;
                if layer.layer_type != LefLayerType::Routing {
                    return None;
                }
                Self::preferred_direction_from_lef_direction(layer.direction.as_deref())
            })
            .collect()
    }

    /// CUT-derived via-size overrides (DBU) for adjacent pairs of a router
    /// stack of `(gds_layer, gds_datatype)` pairs, aligned positionally with
    /// `stack.windows(2)`: the result has `stack.len().saturating_sub(1)`
    /// entries, so an empty or single-entry stack yields an empty vector.
    ///
    /// Endpoints are mapped by the [`Self::to_technology`] numbering (exact
    /// pair match, MASTERSLICE/OVERLAP excluded before indexing; see
    /// [`Self::preferred_directions_for_stack`] for the mislabelling caveat,
    /// which applies identically here) and both must map to `ROUTING`
    /// layers. A [`LefVia`] then qualifies for the pair when its rects include
    /// at least one rect on each endpoint's LEF layer name and at least one
    /// rect on a `CUT`-type layer. The first qualifying via in LEF file order
    /// wins; its size is the largest scaled extent over its CUT rects —
    /// `max(x_extent, y_extent)` per rect with extents normalized
    /// (`min <= max`), scaled from micrometres by the LEF `dbu_per_micron`
    /// (falling back to [`DEFAULT_DBU_PER_MICRON`] when non-positive) with
    /// the same rounding as `scale_microns`. Pairs with an unmapped or CUT
    /// endpoint, or with no qualifying via, are `None`, so the surface
    /// synthesizes the via size as it does today. This method does not derive
    /// spacing, width, grid or via cost from LEF; surfaces keep their typed
    /// values for those (width/clearance have their own helpers below).
    pub fn via_sizes_for_stack(&self, stack: &[(u16, u16)]) -> Vec<Option<i64>> {
        stack
            .windows(2)
            .map(|window| {
                let from = self.included_layer_for_gds_pair(window[0])?;
                if from.layer_type != LefLayerType::Routing {
                    return None;
                }
                let to = self.included_layer_for_gds_pair(window[1])?;
                if to.layer_type != LefLayerType::Routing {
                    return None;
                }
                let via = self.vias.iter().find(|via| {
                    via.rects.iter().any(|rect| rect.layer == from.name)
                        && via.rects.iter().any(|rect| rect.layer == to.name)
                        && via.rects.iter().any(|rect| {
                            self.layer_by_name(&rect.layer)
                                .is_some_and(|layer| layer.layer_type == LefLayerType::Cut)
                        })
                })?;
                self.via_cut_size_dbu(via)
            })
            .collect()
    }

    /// Per-layer wire-width overrides (DBU) for a router stack of
    /// `(gds_layer, gds_datatype)` pairs, aligned positionally with `stack`
    /// (duplicate pairs are resolved per position; an empty stack yields an
    /// empty vector).
    ///
    /// Numbering and the exact-pair caveat are those of
    /// [`Self::preferred_directions_for_stack`] (MASTERSLICE/OVERLAP
    /// excluded before indexing, exact pair match; see that method for the
    /// mislabelling
    /// caveat, which applies identically here). The entry is `Some` only
    /// for a pair mapping to a `ROUTING` layer with a present `WIDTH` that
    /// scales (nearest DBU, as `scale_microns`, at the caller-supplied
    /// `dbu_per_micron`) to a positive DBU value; unmapped pairs,
    /// wrong-datatype pairs, CUT layers and absent fields are `None`, so
    /// the surface keeps its global/synthesized width for those entries.
    ///
    /// Minima assertion: LEF `WIDTH` is a minimum (public LEF semantics,
    /// the same assertion as [`Self::drc_deck_text`]); using it as the
    /// emitted router wire width asserts that minimum is the intended
    /// width for this layer, and the value retained here is only that base
    /// minimum. A present field scaling to `0` (exactly zero or below half
    /// a DBU), a negative (hand-built models only; the parser rejects
    /// them), a non-finite or out-of-`i64` scaled value (unscalable, as in
    /// [`Self::via_sizes_for_stack`]), or a non-positive `dbu_per_micron`
    /// all yield `None` rather than an invalid or mis-scaled override.
    pub fn widths_for_stack(&self, stack: &[(u16, u16)], dbu_per_micron: i64) -> Vec<Option<i64>> {
        stack
            .iter()
            .map(|&pair| {
                let layer = self.included_layer_for_gds_pair(pair)?;
                if layer.layer_type != LefLayerType::Routing {
                    return None;
                }
                scaled_positive_dbu(
                    layer.width,
                    dbu_per_micron,
                    &format!("WIDTH of LEF layer '{}'", layer.name),
                )
            })
            .collect()
    }

    /// Per-layer clearance overrides (DBU) for a router stack of
    /// `(gds_layer, gds_datatype)` pairs, aligned positionally with `stack`
    /// (duplicate pairs are resolved per position; an empty stack yields an
    /// empty vector).
    ///
    /// Numbering and the exact-pair caveat are those of
    /// [`Self::preferred_directions_for_stack`] (MASTERSLICE/OVERLAP
    /// excluded before indexing, exact pair match; see that method for the
    /// mislabelling
    /// caveat, which applies identically here). The entry is `Some` only
    /// for a pair mapping to a `ROUTING` layer with a present `SPACING`
    /// that scales (nearest DBU, as `scale_microns`, at the
    /// caller-supplied `dbu_per_micron`) to a positive DBU value;
    /// unmapped pairs, wrong-datatype pairs, CUT layers and absent fields
    /// are `None`, so the surface keeps its global/synthesized clearance
    /// for those entries.
    ///
    /// Minima assertion: LEF `SPACING` is a same-layer minimum (public LEF
    /// semantics, the same assertion as [`Self::drc_deck_text`]); using it
    /// as the router's edge-to-edge track clearance asserts that base
    /// minimum is the intended clearance, and the value retained here is
    /// only that base minimum — spacing tables (retained on the layer) and
    /// conditional/contextual spacing are not represented here. A present
    /// field scaling to `0`
    /// (exactly zero or below half a DBU) yields `None`, not `Some(0)`, so
    /// the global fallback applies; likewise a negative (hand-built models
    /// only; the parser rejects them), a non-finite or out-of-`i64` scaled
    /// value (unscalable, as in [`Self::via_sizes_for_stack`]), or a
    /// non-positive `dbu_per_micron` all yield `None` rather than an
    /// invalid or mis-scaled override.
    pub fn clearances_for_stack(
        &self,
        stack: &[(u16, u16)],
        dbu_per_micron: i64,
    ) -> Vec<Option<i64>> {
        stack
            .iter()
            .map(|&pair| {
                let layer = self.included_layer_for_gds_pair(pair)?;
                if layer.layer_type != LefLayerType::Routing {
                    return None;
                }
                scaled_positive_dbu(
                    layer.spacing,
                    dbu_per_micron,
                    &format!("SPACING of LEF layer '{}'", layer.name),
                )
            })
            .collect()
    }

    /// Generate a partial ICStudio DRC deck text from this library's
    /// `ROUTING`- and `CUT`-layer width/spacing minima; see the module
    /// documentation for the integrator decision, the exact-pair
    /// provenance caveat, and why this is never complete signoff.
    ///
    /// Emits the `ICSTUDIO_DRC\t1` header and, in LEF file order, one
    /// `layer` line `(i + 1, i)` per routing or cut layer with at least
    /// one surviving rule (included index `i` counts CUT layers and
    /// excludes MASTERSLICE and OVERLAP layers, exactly as
    /// [`Self::to_technology`]), followed by its `min_width` rule
    /// (`<layer>.WIDTH`) when a width source is present and scales to a
    /// positive DBU value — `MINWIDTH` when present, else `WIDTH` (one
    /// `min_width` per layer, never both; the named field in a scaling
    /// error is the source actually scaled) — its same-layer
    /// `min_spacing` rule (`<layer>.SPACE`) when `SPACING` is present
    /// and scales likewise, and a `min_area` rule (`<layer>.MINAREA`)
    /// when `MINENCLOSEDAREA` is present and scales (squared) likewise.
    /// A `ROUTING` layer with no `SPACING` but a `SPACINGTABLE` instead
    /// emits one `spacing_table` rule per cell
    /// (`<layer>.SPACE_TABLE.<row>.<col>`, row/column in file order,
    /// run/width/spacing each scaled as a `SPACINGTABLE` field, every
    /// cell emitted even when its spacing scales to `0` — cells are
    /// lookup entries, so omitting one would change the selected cell;
    /// an empty table yields no rule — see the module documentation);
    /// a present
    /// `SPACING` takes precedence and the table is then ignored. A
    /// `CUT` layer with neither a scalar `SPACING` nor a
    /// `SPACINGTABLE` falls back to the `VIARULE`
    /// envelope (minimum over variants and axes of `SPACING <x> BY
    /// <y>`, scaled once) — see the module documentation for the full
    /// precedence and its soundness limit.
    ///
    /// Enclosure rules (`<cut>.ENC_<enclosing>`, kind `enclosure`,
    /// fields `(enclosing, enclosed)`) are emitted after all per-layer
    /// rules, ordered by (enclosed, enclosing) included index, for
    /// every surviving `(ROUTING enclosing, CUT enclosed)` pair
    /// collapsed as described in the module documentation: the minimum
    /// over all `GENERATE` viarule variants and both axes for that
    /// pair, merged in the same collapse with CUT-layer
    /// `ENCLOSURE BELOW`/`ABOVE` candidates named by included-order
    /// adjacency (previous/next included layer, routing only). A layer
    /// participating in a surviving enclosure rule emits its `layer`
    /// line even when it has no width/spacing rule. With no surviving
    /// enclosure rule and
    /// no `VIARULE`-sourced cut spacing, the output is byte-identical
    /// to the deck generated before enclosure generation existed.
    ///
    /// Named [`LefDefError`]s (never a header-only deck) for:
    /// non-positive `dbu_per_micron`; a layer that would emit a rule whose
    /// name is not a usable deck name (non-empty printable ASCII without
    /// whitespace — predicate duplicated locally, see
    /// `is_usable_drc_deck_name`) or that duplicates an already-emitted
    /// layer name (parsed libraries already have unique names; this guards
    /// hand-built models); an included index outside the deck's `u16`
    /// layer/datatype range; a negative, non-finite or out-of-`i64` field
    /// (scaling failures are errors, not omissions); and zero surviving
    /// rules overall. A present field that scales to `0` — exactly zero or
    /// below half a DBU, rounding to nearest — is omitted as vacuous.
    pub fn drc_deck_text(&self, dbu_per_micron: i64) -> Result<String, LefDefError> {
        if dbu_per_micron <= 0 {
            return Err(LefDefError::new(format!(
                "dbu_per_micron for generated DRC deck must be positive, found {dbu_per_micron}"
            )));
        }
        // --- Enclosure / VIARULE-spacing collapse (module docs) ---
        // Included layers in file order (MASTERSLICE/OVERLAP excluded
        // before indexing, exactly as in the emission loop below).
        let included: Vec<&LefLayer> = self
            .layers
            .iter()
            .filter(|layer| matches!(layer.layer_type, LefLayerType::Routing | LefLayerType::Cut))
            .collect();
        let mut layer_by_name_map: BTreeMap<&str, &LefLayer> = BTreeMap::new();
        let mut included_index_of: BTreeMap<&str, usize> = BTreeMap::new();
        for (position, layer) in included.iter().enumerate() {
            layer_by_name_map
                .entry(layer.name.as_str())
                .or_insert(layer);
            included_index_of
                .entry(layer.name.as_str())
                .or_insert(position);
        }
        // Isotropic weakening of an anisotropic (x, y) pair: the lesser
        // axis. A non-finite axis (hand-built models only; the parser
        // admits none) stays NaN so the scaling below names it as an
        // error instead of silently discarding it via f64::min.
        let axis_min = |x: f64, y: f64| {
            if x.is_finite() && y.is_finite() {
                x.min(y)
            } else {
                f64::NAN
            }
        };
        // (enclosing, cut) -> minimum margin in micrometres over all
        // candidates (VIARULE variants, CUT-layer adjacency below).
        let mut enclosure_min_um: BTreeMap<(String, String), f64> = BTreeMap::new();
        let mut record_enclosure = |enclosing: &str, cut: &str, margin_um: f64| {
            let entry = enclosure_min_um
                .entry((enclosing.to_string(), cut.to_string()))
                .or_insert(margin_um);
            *entry = entry.min(margin_um);
        };
        // cut layer name -> minimum VIARULE spacing envelope (um).
        let mut viarule_spacing_min_um: BTreeMap<String, f64> = BTreeMap::new();
        for viarule in &self.viarules {
            if !viarule.generate {
                continue;
            }
            let Some(cut_name) = &viarule.cut_layer else {
                continue;
            };
            let Some(cut_layer) = layer_by_name_map.get(cut_name.as_str()) else {
                continue;
            };
            if cut_layer.layer_type != LefLayerType::Cut {
                continue;
            }
            for (enclosing, across, along) in &viarule.enclosures {
                let Some(enclosing_layer) = layer_by_name_map.get(enclosing.as_str()) else {
                    continue;
                };
                if enclosing_layer.layer_type != LefLayerType::Routing {
                    continue;
                }
                record_enclosure(enclosing, cut_name, axis_min(*across, *along));
            }
            if let Some((x, y)) = viarule.spacing_by {
                let margin = axis_min(x, y);
                let entry = viarule_spacing_min_um
                    .entry(cut_name.clone())
                    .or_insert(margin);
                *entry = entry.min(margin);
            }
        }
        // CUT-layer ENCLOSURE BELOW/ABOVE candidates, under the
        // included-order adjacency inference (module docs): BELOW is
        // the previous included layer, ABOVE the next, each only when
        // that neighbour exists and is ROUTING.
        for (position, layer) in included.iter().enumerate() {
            if layer.layer_type != LefLayerType::Cut {
                continue;
            }
            if let Some((across, along)) = layer.enclosure_below
                && position > 0
                && included[position - 1].layer_type == LefLayerType::Routing
            {
                record_enclosure(
                    &included[position - 1].name,
                    &layer.name,
                    axis_min(across, along),
                );
            }
            if let Some((across, along)) = layer.enclosure_above
                && position + 1 < included.len()
                && included[position + 1].layer_type == LefLayerType::Routing
            {
                record_enclosure(
                    &included[position + 1].name,
                    &layer.name,
                    axis_min(across, along),
                );
            }
        }
        // Scale each collapsed pair margin once; a pair scaling to 0 is
        // vacuous and emits nothing (and makes nobody a participant).
        let mut enclosure_rules: Vec<(String, String, i64)> = Vec::new();
        let mut enclosure_participants: BTreeSet<&str> = BTreeSet::new();
        for ((enclosing, cut), margin_um) in &enclosure_min_um {
            let scaled = scale_generated_drc_field(*margin_um, dbu_per_micron, cut, "ENCLOSURE")?;
            if scaled > 0 {
                enclosure_rules.push((enclosing.clone(), cut.clone(), scaled));
                enclosure_participants.insert(enclosing.as_str());
                enclosure_participants.insert(cut.as_str());
            }
        }
        enclosure_rules.sort_by_cached_key(|(enclosing, cut, _)| {
            (
                included_index_of
                    .get(cut.as_str())
                    .copied()
                    .unwrap_or(usize::MAX),
                included_index_of
                    .get(enclosing.as_str())
                    .copied()
                    .unwrap_or(usize::MAX),
            )
        });

        let mut out = String::from("ICSTUDIO_DRC\t1\n");
        let mut included_index = 0usize;
        let mut rule_count = 0usize;
        let mut emitted_layer_names: BTreeSet<&str> = BTreeSet::new();
        for layer in &self.layers {
            // Excluded before indexing, exactly like MASTERSLICE.
            if matches!(
                layer.layer_type,
                LefLayerType::Masterslice | LefLayerType::Overlap
            ) {
                continue;
            }
            let index = included_index;
            included_index += 1;
            // ROUTING and CUT layers emit; MASTERSLICE/OVERLAP were
            // excluded before indexing above.
            if !matches!(layer.layer_type, LefLayerType::Routing | LefLayerType::Cut) {
                continue;
            }
            // One min_width per layer: MINWIDTH when present, else WIDTH.
            let (width_source, width_field) = match (layer.min_width, layer.width) {
                (Some(value), _) => (Some(value), "MINWIDTH"),
                (None, Some(value)) => (Some(value), "WIDTH"),
                (None, None) => (None, "WIDTH"),
            };
            let width_rule = match width_source {
                Some(value) => {
                    let scaled =
                        scale_generated_drc_field(value, dbu_per_micron, &layer.name, width_field)?;
                    (scaled > 0).then_some(scaled)
                }
                None => None,
            };
            // Same-layer spacing precedence: the plain SPACING scalar
            // wins; a ROUTING layer with only a SPACINGTABLE emits the
            // full table as one spacing_table rule per cell (run/width/
            // spacing each scaled linearly, every cell emitted); a CUT layer
            // with neither scalar nor table falls back to the VIARULE
            // spacing envelope (module docs).
            let spacing_rule = match layer.spacing {
                Some(value) => {
                    let scaled =
                        scale_generated_drc_field(value, dbu_per_micron, &layer.name, "SPACING")?;
                    (scaled > 0).then_some(scaled)
                }
                None => None,
            };
            let mut spacing_table_rules: Vec<(usize, usize, i64, i64, i64)> = Vec::new();
            if layer.spacing.is_none()
                && layer.layer_type == LefLayerType::Routing
                && let Some(table) = &layer.spacing_table
            {
                for (row_index, (run_um, pairs)) in table.rows.iter().enumerate() {
                    for (column_index, (width_um, spacing_um)) in pairs.iter().enumerate() {
                        let run = scale_generated_drc_field(
                            *run_um,
                            dbu_per_micron,
                            &layer.name,
                            "SPACINGTABLE",
                        )?;
                        let width = scale_generated_drc_field(
                            *width_um,
                            dbu_per_micron,
                            &layer.name,
                            "SPACINGTABLE",
                        )?;
                        let spacing = scale_generated_drc_field(
                            *spacing_um,
                            dbu_per_micron,
                            &layer.name,
                            "SPACINGTABLE",
                        )?;
                        // Every cell is emitted, even one whose
                        // spacing scales to 0: cells are lookup
                        // entries, so omitting one would change the
                        // cell selected for narrower pairs.
                        spacing_table_rules.push((row_index, column_index, run, width, spacing));
                    }
                }
            }
            // CUT tier: a present SPACINGTABLE blocks this tier
            // (the table tier itself remains routing-only above).
            let viarule_spacing_rule = match layer.spacing {
                None if layer.layer_type == LefLayerType::Cut && layer.spacing_table.is_none() => {
                    match viarule_spacing_min_um.get(layer.name.as_str()) {
                        Some(value) => {
                            let scaled = scale_generated_drc_field(
                                *value,
                                dbu_per_micron,
                                &layer.name,
                                "VIARULE SPACING",
                            )?;
                            (scaled > 0).then_some(scaled)
                        }
                        None => None,
                    }
                }
                _ => None,
            };
            // MINENCLOSEDAREA (square micrometres) scales squared.
            let min_area_rule = match layer.min_enclosed_area {
                Some(value) => {
                    let scaled = scale_generated_drc_area_field(
                        value,
                        dbu_per_micron,
                        &layer.name,
                        "MINENCLOSEDAREA",
                    )?;
                    (scaled > 0).then_some(scaled)
                }
                None => None,
            };
            if width_rule.is_none()
                && spacing_rule.is_none()
                && spacing_table_rules.is_empty()
                && viarule_spacing_rule.is_none()
                && min_area_rule.is_none()
                && !enclosure_participants.contains(layer.name.as_str())
            {
                continue;
            }
            if !is_usable_drc_deck_name(&layer.name) {
                return Err(LefDefError::new(format!(
                    "layer name '{}' cannot be used in generated DRC deck: layer names must be non-empty printable ASCII without whitespace",
                    layer.name
                )));
            }
            if !emitted_layer_names.insert(layer.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate layer name '{}' in generated DRC deck",
                    layer.name
                )));
            }
            let gds_layer = index + 1;
            if gds_layer > usize::from(u16::MAX) || index > usize::from(u16::MAX) {
                return Err(LefDefError::new(format!(
                    "included layer index {index} for layer '{}' exceeds the generated DRC deck layer/datatype range 0..=65535",
                    layer.name
                )));
            }
            out.push_str(&format!("layer\t{}\t{gds_layer}\t{index}\n", layer.name));
            if let Some(value) = width_rule {
                out.push_str(&format!(
                    "rule\t{}.WIDTH\tmin_width\t{}\t{value}\n",
                    layer.name, layer.name
                ));
                rule_count += 1;
            }
            if let Some(value) = spacing_rule.or(viarule_spacing_rule) {
                out.push_str(&format!(
                    "rule\t{}.SPACE\tmin_spacing\t{}\t{}\t{value}\n",
                    layer.name, layer.name, layer.name
                ));
                rule_count += 1;
            }
            for (row_index, column_index, run, width, spacing) in &spacing_table_rules {
                out.push_str(&format!(
                    "rule\t{}.SPACE_TABLE.{row_index}.{column_index}\tspacing_table\t{}\t{}\t{run}\t{width}\t{spacing}\n",
                    layer.name, layer.name, layer.name
                ));
                rule_count += 1;
            }
            if let Some(value) = min_area_rule {
                out.push_str(&format!(
                    "rule\t{}.MINAREA\tmin_area\t{}\t{value}\n",
                    layer.name, layer.name
                ));
                rule_count += 1;
            }
        }
        // Enclosure rules come after every per-layer rule, so both the
        // enclosing and enclosed layer lines above already exist when
        // the deck compiler resolves these references. Deck order per
        // the engine convention is (enclosing, enclosed).
        for (enclosing, cut, value) in &enclosure_rules {
            out.push_str(&format!(
                "rule\t{cut}.ENC_{enclosing}\tenclosure\t{enclosing}\t{cut}\t{value}\n"
            ));
            rule_count += 1;
        }
        if rule_count == 0 {
            return Err(LefDefError::new(
                "generated DRC deck would contain no rules: no ROUTING or CUT layer has a WIDTH/MINWIDTH/SPACING/MINENCLOSEDAREA (or, for ROUTING, a SPACINGTABLE cell; or, for CUT, a VIARULE spacing envelope) scaling to a positive DBU value, and no enclosure pair survives",
            ));
        }
        Ok(out)
    }

    /// Largest scaled CUT-rect extent of `via` in DBU, or `None` when the via
    /// has no CUT rect or an extent cannot be scaled into range.
    fn via_cut_size_dbu(&self, via: &LefVia) -> Option<i64> {
        let dbu_per_micron = if self.dbu_per_micron > 0 {
            self.dbu_per_micron
        } else {
            DEFAULT_DBU_PER_MICRON
        };
        let mut largest: Option<i64> = None;
        for rect in &via.rects {
            let is_cut = self
                .layer_by_name(&rect.layer)
                .is_some_and(|layer| layer.layer_type == LefLayerType::Cut);
            if !is_cut {
                continue;
            }
            let (x1, y1, x2, y2) = rect.rect;
            let x_extent = x1.max(x2) - x1.min(x2);
            let y_extent = y1.max(y2) - y1.min(y2);
            let scaled = scale_microns(
                x_extent.max(y_extent),
                dbu_per_micron,
                &format!("CUT rect of LEF VIA '{}'", via.name),
            )
            .ok()?;
            largest = Some(largest.map_or(scaled, |current| current.max(scaled)));
        }
        largest
    }

    fn layer_by_name(&self, name: &str) -> Option<&LefLayer> {
        self.layers.iter().find(|layer| layer.name == name)
    }
}

// ---------------------------------------------------------------------------
// DEF parser
// ---------------------------------------------------------------------------

fn parse_def_section_count(
    parser: &mut Parser,
    section: &str,
    start_line: usize,
) -> Result<Option<i64>, LefDefError> {
    if parser.peek_is(";") {
        parser.consume_optional_semicolon();
        return Ok(None);
    }
    let (value, value_token) =
        parser.value_i64(&format!("{section} header at line {start_line}"))?;
    if value < 0 {
        return Err(err_line(
            value_token.line,
            format!("{section} count must be non-negative, found {value}"),
        ));
    }
    parser.consume_optional_semicolon();
    Ok(Some(value))
}

fn parse_def_components(
    parser: &mut Parser,
    start_line: usize,
) -> Result<Vec<DefComponent>, LefDefError> {
    let declared = parse_def_section_count(parser, "COMPONENTS", start_line)?;
    let mut components: Vec<DefComponent> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    loop {
        let Some(token) = parser.peek().cloned() else {
            return Err(err_line(
                start_line,
                format!(
                    "unterminated COMPONENTS section started at line {start_line}: missing END COMPONENTS"
                ),
            ));
        };
        if is_kw(&token, "END") {
            parser.next_token();
            let end_token = parser.expect_kw(
                "COMPONENTS",
                &format!("END COMPONENTS at line {start_line}"),
            )?;
            parser.consume_optional_semicolon();
            if let Some(expected) = declared
                && expected != components.len() as i64
            {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "COMPONENTS count mismatch: declared {expected} but found {}",
                        components.len()
                    ),
                ));
            }
            return Ok(components);
        }
        if token.text != "-" || token.quoted {
            return Err(err_line(
                token.line,
                format!(
                    "expected '-' or END COMPONENTS in COMPONENTS section started at line {start_line}, found '{}'",
                    token.text
                ),
            ));
        }
        parser.next_token();
        let component_line = token.line;
        let name_token = parser.value_token(&format!(
            "component entry in COMPONENTS at line {start_line}"
        ))?;
        if name_token.text == ";" || name_token.text == "+" {
            return Err(err_line(
                name_token.line,
                format!("expected component name after '-' in COMPONENTS at line {start_line}"),
            ));
        }
        let macro_token =
            parser.value_token(&format!("macro name for component '{}'", name_token.text))?;
        if macro_token.text == ";" || macro_token.text == "+" {
            return Err(err_line(
                macro_token.line,
                format!(
                    "expected macro name for component '{}' in COMPONENTS",
                    name_token.text
                ),
            ));
        }
        let mut component = DefComponent {
            name: name_token.text.clone(),
            macro_name: macro_token.text.clone(),
            origin: (0, 0),
            orientation: Transform::R0,
        };
        loop {
            let Some(attr) = parser.peek().cloned() else {
                return Err(err_line(
                    start_line,
                    format!(
                        "unterminated COMPONENTS section started at line {start_line}: missing END COMPONENTS (in component '{}')",
                        component.name
                    ),
                ));
            };
            if attr.text == ";" && !attr.quoted {
                parser.next_token();
                break;
            }
            if attr.text != "+" || attr.quoted {
                return Err(err_line(
                    attr.line,
                    format!(
                        "unexpected token '{}' in COMPONENTS entry for '{}': expected '+' attribute or ';'",
                        attr.text, component.name
                    ),
                ));
            }
            parser.next_token();
            let attr_token =
                parser.value_token(&format!("attribute of component '{}'", component.name))?;
            let upper = attr_token.text.to_ascii_uppercase();
            match upper.as_str() {
                "PLACED" | "FIXED" | "COVER" if !attr_token.quoted => {
                    let context = format!("placement of component '{}'", component.name);
                    let (point, _) = parse_point(parser, &context)?;
                    let orient_token = parser
                        .value_token(&format!("orientation of component '{}'", component.name))?;
                    component.orientation = orientation_from_token(
                        &orient_token,
                        &format!("component '{}'", component.name),
                    )?;
                    component.origin = point;
                }
                "UNPLACED" if !attr_token.quoted => {
                    component.origin = (0, 0);
                    component.orientation = Transform::R0;
                }
                _ => {
                    // Documented as ignored: skip to the next '+' or ';'.
                    parser.skip_until_plus_or_semicolon();
                }
            }
        }
        if !seen.insert(component.name.clone()) {
            return Err(err_line(
                component_line,
                format!("duplicate DEF component '{}'", component.name),
            ));
        }
        components.push(component);
    }
}

fn parse_def_routing(
    parser: &mut Parser,
    net_name: &str,
    routing: &mut Vec<DefRoutePoint>,
) -> Result<(), LefDefError> {
    let mut current_layer: Option<String> = None;
    let mut pending_via: Option<(String, usize)> = None;
    let mut expect_layer = true;
    let mut prev_was_via_ident = false;
    while let Some(token) = parser.peek().cloned() {
        if !token.quoted && (token.text == "+" || token.text == ";") {
            break;
        }
        if !token.quoted && token.text == "(" {
            let context = format!("routing of net '{net_name}'");
            let (point, point_line) = parse_point(parser, &context)?;
            let Some(layer) = current_layer.clone() else {
                return Err(err_line(
                    point_line,
                    format!("routing point in net '{net_name}' appears before a routing layer"),
                ));
            };
            let via = pending_via.take();
            if via.is_some() {
                expect_layer = true;
            }
            prev_was_via_ident = false;
            routing.push(DefRoutePoint {
                layer,
                point,
                via: via.map(|(name, _)| name),
            });
            continue;
        }
        parser.next_token();
        if token.quoted {
            return Err(err_line(
                token.line,
                format!(
                    "unsupported routing token '{}' in net '{net_name}'",
                    token.text
                ),
            ));
        }
        if token.text == "," {
            continue;
        }
        let upper = token.text.to_ascii_uppercase();
        match upper.as_str() {
            "NEW" => {
                expect_layer = true;
                prev_was_via_ident = false;
            }
            "TAPER" | "STYLE" | "RECT" | "VIRTUAL" | "PROPERTY" => {
                return Err(err_line(
                    token.line,
                    format!(
                        "unsupported routing token '{}' in net '{net_name}'",
                        token.text
                    ),
                ));
            }
            "*" => {
                return Err(err_line(
                    token.line,
                    format!("unsupported '*' routing point in net '{net_name}'"),
                ));
            }
            _ => {
                if expect_layer || prev_was_via_ident {
                    current_layer = Some(token.text.clone());
                    expect_layer = false;
                    prev_was_via_ident = false;
                } else {
                    if pending_via.is_some() {
                        return Err(err_line(
                            token.line,
                            format!(
                                "duplicate via name '{}' before a routing point in net '{net_name}'",
                                token.text
                            ),
                        ));
                    }
                    pending_via = Some((token.text.clone(), token.line));
                    prev_was_via_ident = true;
                }
            }
        }
    }
    if let Some((via_name, via_line)) = pending_via {
        match routing.last_mut() {
            Some(last) if last.via.is_none() => {
                last.via = Some(via_name);
            }
            Some(_) => {
                return Err(err_line(
                    via_line,
                    format!("duplicate via '{via_name}' at end of routing in net '{net_name}'"),
                ));
            }
            None => {
                return Err(err_line(
                    via_line,
                    format!(
                        "via '{via_name}' in net '{net_name}' has no routing point to attach to"
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn parse_def_nets(parser: &mut Parser, start_line: usize) -> Result<Vec<DefNet>, LefDefError> {
    let declared = parse_def_section_count(parser, "NETS", start_line)?;
    let mut nets: Vec<DefNet> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    loop {
        let Some(token) = parser.peek().cloned() else {
            return Err(err_line(
                start_line,
                format!("unterminated NETS section started at line {start_line}: missing END NETS"),
            ));
        };
        if is_kw(&token, "END") {
            parser.next_token();
            let end_token = parser.expect_kw("NETS", &format!("END NETS at line {start_line}"))?;
            parser.consume_optional_semicolon();
            if let Some(expected) = declared
                && expected != nets.len() as i64
            {
                return Err(err_line(
                    end_token.line,
                    format!(
                        "NETS count mismatch: declared {expected} but found {}",
                        nets.len()
                    ),
                ));
            }
            return Ok(nets);
        }
        if token.text != "-" || token.quoted {
            return Err(err_line(
                token.line,
                format!(
                    "expected '-' or END NETS in NETS section started at line {start_line}, found '{}'",
                    token.text
                ),
            ));
        }
        parser.next_token();
        let net_line = token.line;
        let name_token = parser.value_token(&format!("net entry in NETS at line {start_line}"))?;
        if name_token.text == ";" || name_token.text == "+" || name_token.text == "(" {
            return Err(err_line(
                name_token.line,
                format!("expected net name after '-' in NETS at line {start_line}"),
            ));
        }
        let mut net = DefNet {
            name: name_token.text.clone(),
            connections: Vec::new(),
            routing: Vec::new(),
        };
        loop {
            let Some(item) = parser.peek().cloned() else {
                return Err(err_line(
                    start_line,
                    format!(
                        "unterminated NETS section started at line {start_line}: missing END NETS (in net '{}')",
                        net.name
                    ),
                ));
            };
            if item.text == ";" && !item.quoted {
                parser.next_token();
                break;
            }
            if !item.quoted && item.text == "(" {
                parser.next_token();
                let context = format!("connection of net '{}'", net.name);
                let comp_token = parser.value_token(&context)?;
                if comp_token.text == ")" || comp_token.text == "(" {
                    return Err(err_line(
                        comp_token.line,
                        format!("expected component name in {context}"),
                    ));
                }
                let pin_token = parser.value_token(&context)?;
                if pin_token.text == ")" || pin_token.text == "(" {
                    return Err(err_line(
                        pin_token.line,
                        format!("expected pin name in {context}"),
                    ));
                }
                // Tolerate extra tokens inside the connection parentheses.
                loop {
                    let Some(extra) = parser.next_token() else {
                        return Err(err_line(
                            item.line,
                            format!("unterminated connection in {context}"),
                        ));
                    };
                    if extra.text == ")" && !extra.quoted {
                        break;
                    }
                }
                net.connections.push(DefConnection {
                    component: comp_token.text.clone(),
                    pin: pin_token.text.clone(),
                });
                continue;
            }
            if item.text == "+" && !item.quoted {
                parser.next_token();
                let attr_token = parser.value_token(&format!("attribute of net '{}'", net.name))?;
                if attr_token.text.eq_ignore_ascii_case("ROUTED") && !attr_token.quoted {
                    parse_def_routing(parser, &net.name, &mut net.routing)?;
                } else {
                    // Documented as ignored: skip to the next '+' or ';'.
                    parser.skip_until_plus_or_semicolon();
                }
                continue;
            }
            return Err(err_line(
                item.line,
                format!(
                    "unexpected token '{}' in NETS entry for '{}': expected connection, '+' attribute or ';'",
                    item.text, net.name
                ),
            ));
        }
        if !seen.insert(net.name.clone()) {
            return Err(err_line(
                net_line,
                format!("duplicate DEF net '{}'", net.name),
            ));
        }
        nets.push(net);
    }
}

/// Parse DEF text in the bounded subset documented at the module level.
///
/// Routing classification (`+ ROUTED ...`): the first identifier starts a
/// layer segment; each `( x y )` point belongs to the current layer. An
/// identifier appearing after a point and before the next point is a via
/// name attached to that next point; an identifier after a via point is the
/// next segment's layer. A trailing via name after the last point attaches
/// to the last point. `NEW` resets to expecting a layer.
pub fn parse_def(text: &str) -> Result<DefDesign, LefDefError> {
    DefDesign::parse(text)
}

impl std::str::FromStr for DefDesign {
    type Err = LefDefError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        DefDesign::parse(text)
    }
}

impl DefDesign {
    /// Parse DEF text in the bounded subset documented at the module level.
    pub fn parse(text: &str) -> Result<DefDesign, LefDefError> {
        let mut parser = Parser::new(lex(text)?);
        let mut design = DefDesign {
            design: String::new(),
            dbu_per_micron: DEFAULT_DBU_PER_MICRON,
            die_area: Rect {
                min_x: 0,
                min_y: 0,
                max_x: 0,
                max_y: 0,
            },
            components: Vec::new(),
            nets: Vec::new(),
        };
        let mut ended = false;
        while let Some(token) = parser.next_token() {
            if token.text == ";" && !token.quoted {
                continue;
            }
            let upper = token.text.to_ascii_uppercase();
            match upper.as_str() {
                "VERSION" if !token.quoted => {
                    // Parsed and discarded: DefDesign has no version field.
                    if !parser.peek_is(";") && parser.peek().is_some() {
                        parser.next_token();
                    }
                    parser.consume_optional_semicolon();
                }
                "DIVIDERCHAR" | "BUSBITCHARS" if !token.quoted => {
                    if !parser.peek_is(";") && parser.peek().is_some() {
                        parser.next_token();
                    }
                    parser.consume_optional_semicolon();
                }
                "DESIGN" if !token.quoted => {
                    let value = parser.value_token("DESIGN statement")?;
                    if value.text == ";" {
                        return Err(err_line(value.line, "expected design name after DESIGN"));
                    }
                    if !design.design.is_empty() {
                        return Err(err_line(
                            value.line,
                            format!(
                                "duplicate DESIGN statement '{}' after '{}'",
                                value.text, design.design
                            ),
                        ));
                    }
                    design.design = value.text.clone();
                    parser.consume_optional_semicolon();
                }
                "UNITS" if !token.quoted => {
                    let start_line = token.line;
                    loop {
                        let Some(inner) = parser.peek().cloned() else {
                            return Err(err_line(
                                start_line,
                                format!(
                                    "unterminated UNITS started at line {start_line}: missing ';'"
                                ),
                            ));
                        };
                        if inner.text == ";" && !inner.quoted {
                            parser.next_token();
                            break;
                        }
                        if is_kw(&inner, "DISTANCE") {
                            parser.next_token();
                            parser.expect_kw(
                                "MICRONS",
                                &format!("DISTANCE statement in UNITS at line {start_line}"),
                            )?;
                            let (value, value_token) = parser.value_i64(&format!(
                                "DISTANCE MICRONS in UNITS at line {start_line}"
                            ))?;
                            if value <= 0 {
                                return Err(err_line(
                                    value_token.line,
                                    format!(
                                        "DISTANCE MICRONS in UNITS must be positive, found '{value}'"
                                    ),
                                ));
                            }
                            design.dbu_per_micron = value;
                        } else {
                            parser.next_token();
                        }
                    }
                }
                "DIEAREA" if !token.quoted => {
                    let start_line = token.line;
                    let mut points: Vec<(i64, i64)> = Vec::new();
                    while parser.peek_is("(") {
                        let (point, _) =
                            parse_point(&mut parser, &format!("DIEAREA at line {start_line}"))?;
                        points.push(point);
                    }
                    if points.len() < 2 {
                        return Err(err_line(
                            start_line,
                            "DIEAREA requires at least two points ( x y ) ( x y )",
                        ));
                    }
                    let min_x = points.iter().map(|point| point.0).min().expect("non-empty");
                    let max_x = points.iter().map(|point| point.0).max().expect("non-empty");
                    let min_y = points.iter().map(|point| point.1).min().expect("non-empty");
                    let max_y = points.iter().map(|point| point.1).max().expect("non-empty");
                    design.die_area = Rect::new(min_x, min_y, max_x, max_y).map_err(|error| {
                        err_line(start_line, format!("invalid DIEAREA: {error}"))
                    })?;
                    parser.consume_optional_semicolon();
                }
                "COMPONENTS" if !token.quoted => {
                    design.components = parse_def_components(&mut parser, token.line)?;
                }
                "NETS" if !token.quoted => {
                    design.nets = parse_def_nets(&mut parser, token.line)?;
                }
                "END" if !token.quoted => {
                    parser.expect_kw("DESIGN", &format!("END DESIGN at line {}", token.line))?;
                    ended = true;
                    break;
                }
                "NAMESCASESENSITIVE" if !token.quoted => {
                    parser.skip_until_semicolon();
                }
                _ => {
                    return Err(err_line(
                        token.line,
                        format!("unsupported DEF statement/section '{}'", token.text),
                    ));
                }
            }
        }
        if design.design.is_empty() {
            return Err(err_line(1, "DEF is missing a DESIGN statement"));
        }
        if !ended {
            return Err(err_line(
                parser.last_line(),
                format!(
                    "unterminated DEF design '{}': missing END DESIGN",
                    design.design
                ),
            ));
        }
        Ok(design)
    }
}

// ---------------------------------------------------------------------------
// Writers
// ---------------------------------------------------------------------------

fn validate_write_token(value: &str, context: &str) -> Result<(), LefDefError> {
    if value.is_empty() {
        return Err(LefDefError::new(format!(
            "invalid {context}: name/token must not be empty"
        )));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': contains whitespace or a control character and would not re-parse as a single token"
        )));
    }
    if let Some(c) = value
        .chars()
        .find(|c| matches!(c, '(' | ')' | ';' | ',' | '#' | '"'))
    {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': contains '{c}', which would split it into multiple tokens and it would not re-parse"
        )));
    }
    if value == "+" || value == "-" {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': a bare '+'/'-' is a separate lexer token and would not re-parse as a name"
        )));
    }
    if let Some(first) = value.chars().next()
        && (first == '+' || first == '-')
        && let Some(second) = value.chars().nth(1)
        && !second.is_ascii_digit()
    {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': a leading '+'/'-' not followed by a digit is a separate lexer token and would not re-parse as a name"
        )));
    }
    Ok(())
}

fn validate_write_section_name(value: &str, context: &str) -> Result<(), LefDefError> {
    validate_write_token(value, context)?;
    if value.eq_ignore_ascii_case("END") {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': 'END' is reserved as a section terminator and would not re-parse as a name"
        )));
    }
    Ok(())
}

fn validate_quoted_write_value(value: &str, context: &str) -> Result<(), LefDefError> {
    if value.chars().any(|c| c == '"' || c.is_control()) {
        return Err(LefDefError::new(format!(
            "invalid {context} {value:?}: contains a double quote or a control character and would not re-parse as a quoted LEF/DEF string"
        )));
    }
    Ok(())
}

fn validate_routing_token(value: &str, context: &str) -> Result<(), LefDefError> {
    validate_write_token(value, context)?;
    const RESERVED_ROUTING_TOKENS: &[&str] =
        &["NEW", "TAPER", "STYLE", "RECT", "VIRTUAL", "PROPERTY", "*"];
    if RESERVED_ROUTING_TOKENS
        .iter()
        .any(|keyword| value.eq_ignore_ascii_case(keyword))
    {
        return Err(LefDefError::new(format!(
            "invalid {context} '{value}': reserved DEF routing token would not re-parse as a layer or via name"
        )));
    }
    Ok(())
}

fn format_write_f64(value: f64, context: &str) -> Result<String, LefDefError> {
    if !value.is_finite() {
        return Err(LefDefError::new(format!(
            "{context} value {value} is not finite and would not re-parse as a number"
        )));
    }
    // `Debug` formatting for `f64` is the shortest representation that
    // round-trips to the identical value.
    Ok(format!("{value:?}"))
}

fn format_write_nonnegative_f64(value: f64, context: &str) -> Result<String, LefDefError> {
    let formatted = format_write_f64(value, context)?;
    if value < 0.0 {
        return Err(LefDefError::new(format!(
            "{context} must be non-negative, found {value}, and would not re-parse"
        )));
    }
    Ok(formatted)
}

/// Invert the module-level DEF orientation table.
///
/// `Transform` currently has exactly the eight variants in that table, so
/// the wildcard arm is defensive: it names an error if a variant is ever
/// added without a DEF token here.
#[allow(unreachable_patterns)]
fn def_orientation_token(
    transform: Transform,
    component_name: &str,
) -> Result<&'static str, LefDefError> {
    Ok(match transform {
        Transform::R0 => "N",
        Transform::R90 => "W",
        Transform::R180 => "S",
        Transform::R270 => "E",
        Transform::MY => "FN",
        Transform::MX => "FS",
        Transform::MXR90 => "FW",
        Transform::MYR90 => "FE",
        _ => {
            return Err(LefDefError::new(format!(
                "unsupported DEF orientation '{transform:?}' for component '{component_name}'"
            )));
        }
    })
}

/// Write a LEF library in exactly the subset [`parse_lef`] accepts; see the
/// module documentation for the emitted statements and the values rejected
/// with a named [`LefDefError`] because they would not re-parse. Output
/// order is the stored order of layers, vias and macros.
pub fn write_lef(library: &LefLibrary) -> Result<String, LefDefError> {
    if library.dbu_per_micron <= 0 {
        return Err(LefDefError::new(format!(
            "LEF dbu_per_micron must be positive, found {}, and would not re-parse",
            library.dbu_per_micron
        )));
    }
    let mut layer_names: BTreeSet<&str> = BTreeSet::new();
    for layer in &library.layers {
        validate_write_section_name(&layer.name, "LEF layer name")?;
        if !layer_names.insert(layer.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate LEF layer '{}' would not re-parse",
                layer.name
            )));
        }
    }
    let mut via_names: BTreeSet<&str> = BTreeSet::new();
    for via in &library.vias {
        validate_write_section_name(&via.name, "LEF via name")?;
        if !via_names.insert(via.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate LEF via '{}' would not re-parse",
                via.name
            )));
        }
        for rect in &via.rects {
            validate_write_token(
                &rect.layer,
                &format!("layer referenced by LEF VIA '{}'", via.name),
            )?;
            if !layer_names.contains(rect.layer.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown layer '{}' referenced by LEF VIA '{}': not declared in the library and would not re-parse",
                    rect.layer, via.name
                )));
            }
        }
    }
    let mut viarule_names: BTreeSet<&str> = BTreeSet::new();
    for viarule in &library.viarules {
        validate_write_section_name(&viarule.name, "LEF viarule name")?;
        if !viarule_names.insert(viarule.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate LEF viarule '{}' would not re-parse",
                viarule.name
            )));
        }
        if !viarule.generate {
            return Err(LefDefError::new(format!(
                "LEF VIARULE '{}' without GENERATE would not re-parse: only the GENERATE form is accepted by the parser",
                viarule.name
            )));
        }
        match (&viarule.cut_layer, viarule.rects.is_empty()) {
            (Some(cut), true) => {
                return Err(LefDefError::new(format!(
                    "LEF VIARULE '{}' declares cut layer '{cut}' but no RECT on it and would not re-parse to the same model",
                    viarule.name
                )));
            }
            (None, false) => {
                return Err(LefDefError::new(format!(
                    "LEF VIARULE '{}' carries RECTs but no cut layer and would not re-parse to the same model",
                    viarule.name
                )));
            }
            _ => {}
        }
        if let Some(cut) = &viarule.cut_layer {
            validate_write_token(cut, &format!("cut layer of LEF VIARULE '{}'", viarule.name))?;
            if !layer_names.contains(cut.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown layer '{cut}' referenced by LEF VIARULE '{}': not declared in the library and would not re-parse",
                    viarule.name
                )));
            }
        }
        for (layer, across, along) in &viarule.enclosures {
            validate_write_token(
                layer,
                &format!(
                    "enclosure layer referenced by LEF VIARULE '{}'",
                    viarule.name
                ),
            )?;
            if !layer_names.contains(layer.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown layer '{layer}' referenced by LEF VIARULE '{}': not declared in the library and would not re-parse",
                    viarule.name
                )));
            }
            // Value checks (non-negative, finite) run at emission
            // below via format_write_nonnegative_f64, as on layers.
            let _ = (across, along);
        }
    }
    let mut macro_names: BTreeSet<&str> = BTreeSet::new();
    for mac in &library.macros {
        validate_write_section_name(&mac.name, "LEF macro name")?;
        if !macro_names.insert(mac.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate LEF macro '{}' would not re-parse",
                mac.name
            )));
        }
        for rect in &mac.obs {
            validate_write_token(
                &rect.layer,
                &format!("layer referenced by OBS of LEF MACRO '{}'", mac.name),
            )?;
            if !layer_names.contains(rect.layer.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown layer '{}' referenced by OBS of LEF MACRO '{}': not declared in the library and would not re-parse",
                    rect.layer, mac.name
                )));
            }
        }
        for polygon in &mac.obs_polygons {
            validate_write_token(
                &polygon.layer,
                &format!("layer referenced by OBS of LEF MACRO '{}'", mac.name),
            )?;
            if !layer_names.contains(polygon.layer.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown layer '{}' referenced by OBS of LEF MACRO '{}': not declared in the library and would not re-parse",
                    polygon.layer, mac.name
                )));
            }
            if polygon.points.len() < 3 {
                return Err(LefDefError::new(format!(
                    "POLYGON in OBS of LEF MACRO '{}' on layer '{}' has {} points: at least 3 are required and would not re-parse",
                    mac.name,
                    polygon.layer,
                    polygon.points.len()
                )));
            }
        }
        let mut pin_names: BTreeSet<&str> = BTreeSet::new();
        for pin in &mac.pins {
            validate_write_section_name(
                &pin.name,
                &format!("LEF pin name in MACRO '{}'", mac.name),
            )?;
            if !pin_names.insert(pin.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate PIN '{}' in LEF MACRO '{}' would not re-parse",
                    pin.name, mac.name
                )));
            }
            let pin_context = format!("PIN '{}' in LEF MACRO '{}'", pin.name, mac.name);
            if let Some(direction) = &pin.direction {
                validate_write_token(direction, &format!("DIRECTION of {pin_context}"))?;
            }
            if let Some(pin_use) = &pin.use_ {
                validate_write_token(pin_use, &format!("USE of {pin_context}"))?;
            }
            if let Some(shape) = &pin.shape {
                validate_write_token(shape, &format!("SHAPE of {pin_context}"))?;
            }
            for antenna in &pin.antenna {
                validate_write_token(&antenna.kind, &format!("ANTENNA kind of {pin_context}"))?;
                if !antenna.kind.to_ascii_uppercase().starts_with("ANTENNA")
                    || antenna.kind.len() <= 7
                {
                    return Err(LefDefError::new(format!(
                        "ANTENNA kind '{}' of {pin_context} is not an ANTENNA* statement kind and would not re-parse as one",
                        antenna.kind
                    )));
                }
                format_write_nonnegative_f64(
                    antenna.area,
                    &format!("{} of {pin_context}", antenna.kind),
                )?;
                if let Some(layer) = &antenna.layer {
                    validate_write_token(
                        layer,
                        &format!("layer of {} of {pin_context}", antenna.kind),
                    )?;
                    if !layer_names.contains(layer.as_str()) {
                        return Err(LefDefError::new(format!(
                            "unknown layer '{layer}' referenced by {} of {pin_context}: not declared in the library and would not re-parse",
                            antenna.kind
                        )));
                    }
                }
            }
            for port in &pin.ports {
                for shape in &port.shapes {
                    validate_write_token(
                        &shape.layer,
                        &format!("layer referenced by PORT of {pin_context}"),
                    )?;
                    if !layer_names.contains(shape.layer.as_str()) {
                        return Err(LefDefError::new(format!(
                            "unknown layer '{}' referenced by PORT of {pin_context}: not declared in the library and would not re-parse",
                            shape.layer
                        )));
                    }
                    if let LefShape::Polygon(points) = &shape.shape
                        && points.len() < 3
                    {
                        return Err(LefDefError::new(format!(
                            "POLYGON in PORT of {pin_context} on layer '{}' has {} points: at least 3 are required and would not re-parse",
                            shape.layer,
                            points.len()
                        )));
                    }
                }
            }
        }
    }

    let mut out = String::new();
    if let Some(version) = &library.version {
        validate_write_token(version, "LEF VERSION value")?;
        out.push_str(&format!("VERSION {version} ;\n"));
    }
    validate_quoted_write_value(&library.busbitchars, "LEF BUSBITCHARS value")?;
    out.push_str(&format!("BUSBITCHARS \"{}\" ;\n", library.busbitchars));
    validate_quoted_write_value(&library.dividerchar, "LEF DIVIDERCHAR value")?;
    out.push_str(&format!("DIVIDERCHAR \"{}\" ;\n", library.dividerchar));
    out.push_str(&format!(
        "UNITS\n  DATABASE MICRONS {} ;\nEND UNITS\n",
        library.dbu_per_micron
    ));

    for layer in &library.layers {
        let context = format!("LEF layer '{}'", layer.name);
        out.push_str(&format!("LAYER {}\n", layer.name));
        out.push_str(&format!("  TYPE {} ;\n", layer.layer_type.as_str()));
        if let Some(width) = layer.width {
            out.push_str(&format!(
                "  WIDTH {} ;\n",
                format_write_nonnegative_f64(width, &format!("WIDTH of {context}"))?
            ));
        }
        if let Some(min_width) = layer.min_width {
            out.push_str(&format!(
                "  MINWIDTH {} ;\n",
                format_write_nonnegative_f64(min_width, &format!("MINWIDTH of {context}"))?
            ));
        }
        if let Some(spacing) = layer.spacing {
            out.push_str(&format!(
                "  SPACING {} ;\n",
                format_write_nonnegative_f64(spacing, &format!("SPACING of {context}"))?
            ));
        }
        if let Some(table) = &layer.spacing_table {
            if table.rows.is_empty() {
                return Err(LefDefError::new(format!(
                    "SPACINGTABLE of {context} has no PARALLELRUNLENGTH rows and would not re-parse"
                )));
            }
            out.push_str("  SPACINGTABLE");
            for (run_length, pairs) in &table.rows {
                if pairs.is_empty() {
                    return Err(LefDefError::new(format!(
                        "SPACINGTABLE of {context} has a PARALLELRUNLENGTH row with no WIDTH pairs and would not re-parse"
                    )));
                }
                out.push_str(&format!(
                    " PARALLELRUNLENGTH {}",
                    format_write_nonnegative_f64(
                        *run_length,
                        &format!("SPACINGTABLE PARALLELRUNLENGTH of {context}")
                    )?
                ));
                for (width, spacing) in pairs {
                    out.push_str(&format!(
                        " WIDTH {} {}",
                        format_write_nonnegative_f64(
                            *width,
                            &format!("SPACINGTABLE WIDTH of {context}")
                        )?,
                        format_write_nonnegative_f64(
                            *spacing,
                            &format!("SPACINGTABLE SPACING of {context}")
                        )?
                    ));
                }
            }
            out.push_str(" ;\n");
        }
        if let Some(pitch) = layer.pitch {
            out.push_str(&format!(
                "  PITCH {} ;\n",
                format_write_nonnegative_f64(pitch, &format!("PITCH of {context}"))?
            ));
        }
        if let Some(direction) = &layer.direction {
            validate_write_token(direction, &format!("DIRECTION of {context}"))?;
            out.push_str(&format!("  DIRECTION {direction} ;\n"));
        }
        if let Some(min_enclosed_area) = layer.min_enclosed_area {
            out.push_str(&format!(
                "  MINENCLOSEDAREA {} ;\n",
                format_write_nonnegative_f64(
                    min_enclosed_area,
                    &format!("MINENCLOSEDAREA of {context}")
                )?
            ));
        }
        for (side, enclosure) in [
            ("BELOW", layer.enclosure_below),
            ("ABOVE", layer.enclosure_above),
        ] {
            if let Some((across, along)) = enclosure {
                out.push_str(&format!(
                    "  ENCLOSURE {side} {} {} ;\n",
                    format_write_nonnegative_f64(
                        across,
                        &format!("ENCLOSURE {side} of {context}")
                    )?,
                    format_write_nonnegative_f64(along, &format!("ENCLOSURE {side} of {context}"))?
                ));
            }
        }
        if let Some(resistance) = layer.resistance_rpersq {
            out.push_str(&format!(
                "  RESISTANCE RPERSQ {} ;\n",
                format_write_nonnegative_f64(resistance, &format!("RESISTANCE of {context}"))?
            ));
        }
        if let Some(capacitance) = layer.capacitance_cpersqdist {
            out.push_str(&format!(
                "  CAPACITANCE CPERSQDIST {} ;\n",
                format_write_nonnegative_f64(capacitance, &format!("CAPACITANCE of {context}"))?
            ));
        }
        out.push_str(&format!("END {}\n", layer.name));
    }

    for via in &library.vias {
        if via.is_default {
            out.push_str(&format!("VIA {} DEFAULT\n", via.name));
        } else {
            out.push_str(&format!("VIA {}\n", via.name));
        }
        let mut current_layer: Option<&str> = None;
        for rect in &via.rects {
            if current_layer != Some(rect.layer.as_str()) {
                out.push_str(&format!("  LAYER {} ;\n", rect.layer));
                current_layer = Some(rect.layer.as_str());
            }
            let rect_context = format!("RECT of LEF VIA '{}' on layer '{}'", via.name, rect.layer);
            out.push_str(&format!(
                "  RECT {} {} {} {} ;\n",
                format_write_f64(rect.rect.0, &rect_context)?,
                format_write_f64(rect.rect.1, &rect_context)?,
                format_write_f64(rect.rect.2, &rect_context)?,
                format_write_f64(rect.rect.3, &rect_context)?,
            ));
        }
        if let Some(resistance) = via.resistance {
            out.push_str(&format!(
                "  RESISTANCE {} ;\n",
                format_write_nonnegative_f64(
                    resistance,
                    &format!("RESISTANCE of LEF VIA '{}'", via.name)
                )?
            ));
        }
        out.push_str(&format!("END {}\n", via.name));
    }

    for viarule in &library.viarules {
        out.push_str(&format!("VIARULE {} GENERATE\n", viarule.name));
        for (layer, across, along) in &viarule.enclosures {
            let context = format!(
                "ENCLOSURE on layer '{layer}' of LEF VIARULE '{}'",
                viarule.name
            );
            out.push_str(&format!("  LAYER {layer} ;\n"));
            out.push_str(&format!(
                "  ENCLOSURE {} {} ;\n",
                format_write_nonnegative_f64(*across, &context)?,
                format_write_nonnegative_f64(*along, &context)?
            ));
        }
        if let Some(cut) = &viarule.cut_layer {
            out.push_str(&format!("  LAYER {cut} ;\n"));
            let rect_context = format!(
                "RECT on cut layer '{cut}' of LEF VIARULE '{}'",
                viarule.name
            );
            for rect in &viarule.rects {
                out.push_str(&format!(
                    "  RECT {} {} {} {} ;\n",
                    format_write_f64(rect.0, &rect_context)?,
                    format_write_f64(rect.1, &rect_context)?,
                    format_write_f64(rect.2, &rect_context)?,
                    format_write_f64(rect.3, &rect_context)?,
                ));
            }
        }
        if let Some((x, y)) = viarule.spacing_by {
            let context = format!("SPACING of LEF VIARULE '{}'", viarule.name);
            out.push_str(&format!(
                "  SPACING {} BY {} ;\n",
                format_write_nonnegative_f64(x, &context)?,
                format_write_nonnegative_f64(y, &context)?
            ));
        }
        out.push_str(&format!("END {}\n", viarule.name));
    }

    for mac in &library.macros {
        let context = format!("LEF MACRO '{}'", mac.name);
        out.push_str(&format!("MACRO {}\n", mac.name));
        if let Some(class) = &mac.class {
            validate_write_token(class, &format!("CLASS of {context}"))?;
            out.push_str(&format!("  CLASS {class} ;\n"));
        }
        if let Some((width, height)) = mac.size {
            out.push_str(&format!(
                "  SIZE {} BY {} ;\n",
                format_write_f64(width, &format!("SIZE of {context}"))?,
                format_write_f64(height, &format!("SIZE of {context}"))?,
            ));
        }
        out.push_str(&format!(
            "  ORIGIN {} {} ;\n",
            format_write_f64(mac.origin.0, &format!("ORIGIN of {context}"))?,
            format_write_f64(mac.origin.1, &format!("ORIGIN of {context}"))?,
        ));
        if let Some(site) = &mac.site {
            validate_write_token(site, &format!("SITE of {context}"))?;
            out.push_str(&format!("  SITE {site} ;\n"));
        }
        for pin in &mac.pins {
            let pin_context = format!("PIN '{}' in LEF MACRO '{}'", pin.name, mac.name);
            out.push_str(&format!("  PIN {}\n", pin.name));
            if let Some(direction) = &pin.direction {
                out.push_str(&format!("    DIRECTION {direction} ;\n"));
            }
            if let Some(pin_use) = &pin.use_ {
                out.push_str(&format!("    USE {pin_use} ;\n"));
            }
            if let Some(shape) = &pin.shape {
                out.push_str(&format!("    SHAPE {shape} ;\n"));
            }
            for antenna in &pin.antenna {
                let mut line = format!(
                    "    {} {}",
                    antenna.kind,
                    format_write_nonnegative_f64(
                        antenna.area,
                        &format!("{} of {pin_context}", antenna.kind)
                    )?
                );
                if let Some(layer) = &antenna.layer {
                    line.push_str(&format!(" {layer}"));
                }
                line.push_str(" ;\n");
                out.push_str(&line);
            }
            for port in &pin.ports {
                out.push_str("    PORT\n");
                let mut current_layer: Option<&str> = None;
                for port_shape in &port.shapes {
                    if current_layer != Some(port_shape.layer.as_str()) {
                        out.push_str(&format!("      LAYER {} ;\n", port_shape.layer));
                        current_layer = Some(port_shape.layer.as_str());
                    }
                    let shape_context = format!(
                        "shape in PORT of {pin_context} on layer '{}'",
                        port_shape.layer
                    );
                    match &port_shape.shape {
                        LefShape::Rect(rect) => {
                            out.push_str(&format!(
                                "      RECT {} {} {} {} ;\n",
                                format_write_f64(rect.0, &shape_context)?,
                                format_write_f64(rect.1, &shape_context)?,
                                format_write_f64(rect.2, &shape_context)?,
                                format_write_f64(rect.3, &shape_context)?,
                            ));
                        }
                        LefShape::Polygon(points) => {
                            out.push_str("      POLYGON");
                            for (x, y) in points {
                                out.push_str(&format!(
                                    " {} {}",
                                    format_write_f64(*x, &shape_context)?,
                                    format_write_f64(*y, &shape_context)?
                                ));
                            }
                            out.push_str(" ;\n");
                        }
                    }
                }
                out.push_str("    END\n");
            }
            out.push_str(&format!("  END {}\n", pin.name));
        }
        if !mac.obs.is_empty() || !mac.obs_polygons.is_empty() {
            out.push_str("  OBS\n");
            let mut current_layer: Option<&str> = None;
            for rect in &mac.obs {
                if current_layer != Some(rect.layer.as_str()) {
                    out.push_str(&format!("    LAYER {} ;\n", rect.layer));
                    current_layer = Some(rect.layer.as_str());
                }
                let rect_context = format!(
                    "RECT of OBS of LEF MACRO '{}' on layer '{}'",
                    mac.name, rect.layer
                );
                out.push_str(&format!(
                    "    RECT {} {} {} {} ;\n",
                    format_write_f64(rect.rect.0, &rect_context)?,
                    format_write_f64(rect.rect.1, &rect_context)?,
                    format_write_f64(rect.rect.2, &rect_context)?,
                    format_write_f64(rect.rect.3, &rect_context)?,
                ));
            }
            for polygon in &mac.obs_polygons {
                if current_layer != Some(polygon.layer.as_str()) {
                    out.push_str(&format!("    LAYER {} ;\n", polygon.layer));
                    current_layer = Some(polygon.layer.as_str());
                }
                let polygon_context = format!(
                    "POLYGON in OBS of LEF MACRO '{}' on layer '{}'",
                    mac.name, polygon.layer
                );
                out.push_str("    POLYGON");
                for (x, y) in &polygon.points {
                    out.push_str(&format!(
                        " {} {}",
                        format_write_f64(*x, &polygon_context)?,
                        format_write_f64(*y, &polygon_context)?
                    ));
                }
                out.push_str(" ;\n");
            }
            out.push_str("  END\n");
        }
        out.push_str(&format!("END {}\n", mac.name));
    }
    out.push_str("END LIBRARY\n");
    Ok(out)
}

/// Write a DEF design in exactly the subset [`parse_def`] accepts; see the
/// module documentation for the emitted statements, the routing encoding,
/// and the values rejected with a named [`LefDefError`] because they would
/// not re-parse. Output order is the stored order of components and nets.
pub fn write_def(design: &DefDesign) -> Result<String, LefDefError> {
    validate_write_token(&design.design, "DEF design name")?;
    if design.dbu_per_micron <= 0 {
        return Err(LefDefError::new(format!(
            "DEF dbu_per_micron for design '{}' must be positive, found {}, and would not re-parse",
            design.design, design.dbu_per_micron
        )));
    }
    design.die_area.validate().map_err(|error| {
        LefDefError::new(format!(
            "invalid DEF die area of '{}': {error}",
            design.design
        ))
    })?;
    let mut component_names: BTreeSet<&str> = BTreeSet::new();
    for component in &design.components {
        validate_write_token(&component.name, "DEF component name")?;
        validate_write_token(
            &component.macro_name,
            &format!("macro name of DEF component '{}'", component.name),
        )?;
        if !component_names.insert(component.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate DEF component '{}' would not re-parse",
                component.name
            )));
        }
    }
    let mut net_names: BTreeSet<&str> = BTreeSet::new();
    for net in &design.nets {
        validate_write_token(&net.name, "DEF net name")?;
        if !net_names.insert(net.name.as_str()) {
            return Err(LefDefError::new(format!(
                "duplicate DEF net '{}' would not re-parse",
                net.name
            )));
        }
        for connection in &net.connections {
            validate_write_token(
                &connection.component,
                &format!("component in a connection of DEF net '{}'", net.name),
            )?;
            validate_write_token(
                &connection.pin,
                &format!("pin in a connection of DEF net '{}'", net.name),
            )?;
        }
        for point in &net.routing {
            validate_routing_token(
                &point.layer,
                &format!("routing layer in DEF net '{}'", net.name),
            )?;
            if let Some(via) = &point.via {
                validate_routing_token(via, &format!("routing via in DEF net '{}'", net.name))?;
            }
        }
    }

    let mut out = String::new();
    out.push_str(&format!("DESIGN {} ;\n", design.design));
    out.push_str(&format!(
        "UNITS DISTANCE MICRONS {} ;\n",
        design.dbu_per_micron
    ));
    out.push_str(&format!(
        "DIEAREA ( {} {} ) ( {} {} ) ;\n",
        design.die_area.min_x, design.die_area.min_y, design.die_area.max_x, design.die_area.max_y
    ));
    out.push_str(&format!("COMPONENTS {} ;\n", design.components.len()));
    for component in &design.components {
        let orientation = def_orientation_token(component.orientation, &component.name)?;
        out.push_str(&format!(
            "  - {} {} + PLACED ( {} {} ) {} ;\n",
            component.name,
            component.macro_name,
            component.origin.0,
            component.origin.1,
            orientation
        ));
    }
    out.push_str("END COMPONENTS\n");
    out.push_str(&format!("NETS {} ;\n", design.nets.len()));
    for net in &design.nets {
        let mut line = format!("  - {}", net.name);
        for connection in &net.connections {
            line.push_str(&format!(" ( {} {} )", connection.component, connection.pin));
        }
        if !net.routing.is_empty() {
            // Mirror `parse_def_routing`: track the layer the parser will
            // believe is current and whether its next identifier would be
            // read as a layer (`expect_layer`) rather than a via.
            let mut current_layer: Option<&str> = None;
            let mut expect_layer = true;
            let mut tokens: Vec<String> = Vec::new();
            for point in &net.routing {
                if current_layer != Some(point.layer.as_str()) {
                    if !expect_layer {
                        tokens.push("NEW".to_string());
                    }
                    tokens.push(point.layer.clone());
                    current_layer = Some(point.layer.as_str());
                    expect_layer = false;
                } else if point.via.is_some() && expect_layer {
                    // Restate the current layer so the via token that
                    // follows is read as a via, not as the next layer.
                    tokens.push(point.layer.clone());
                    expect_layer = false;
                }
                if let Some(via) = &point.via {
                    tokens.push(via.clone());
                }
                tokens.push(format!("( {} {} )", point.point.0, point.point.1));
                if point.via.is_some() {
                    // The parser expects a layer identifier next.
                    expect_layer = true;
                }
            }
            line.push_str(" + ROUTED");
            for token in &tokens {
                line.push(' ');
                line.push_str(token);
            }
        }
        line.push_str(" ;\n");
        out.push_str(&line);
    }
    out.push_str("END NETS\n");
    out.push_str("END DESIGN\n");
    Ok(out)
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

fn scale_microns(value: f64, dbu_per_micron: i64, context: &str) -> Result<i64, LefDefError> {
    let scaled = value * dbu_per_micron as f64;
    if !scaled.is_finite() || scaled.abs() > i64::MAX as f64 {
        return Err(LefDefError::new(format!(
            "scaled value for {context} is out of range: {value} microns at {dbu_per_micron} DBU/micron"
        )));
    }
    Ok(scaled.round() as i64)
}

/// Whether `name` can appear as a layer name in a generated DRC deck:
/// non-empty, every byte printable ASCII (`is_ascii_graphic`, so no
/// whitespace or tab separators). Derived rule names (`<name>.WIDTH` /
/// `<name>.SPACE`) inherit this.
///
/// Duplicated locally from the `icstudio-drc` deck compiler's name
/// validation: `icstudio-drc` depends on this crate, so this crate cannot
/// import that predicate without a dependency cycle. Keep in sync with
/// `validate_name` in `icstudio-drc/src/deck.rs`.
fn is_usable_drc_deck_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Scale an optional LEF `WIDTH`/`SPACING` field for the router stack
/// helpers: `Some(scaled)` only when the field is present, `dbu_per_micron`
/// is positive, scaling succeeds (overflow/non-finite failures are `None`,
/// mirroring the via-size helper's `.ok()` precedent), and the result is
/// strictly positive. Zero (including sub-half-DBU rounding), negative
/// values (possible only in hand-built models; the parser rejects them)
/// and absent fields are all `None`.
fn scaled_positive_dbu(value: Option<f64>, dbu_per_micron: i64, context: &str) -> Option<i64> {
    let value = value?;
    if dbu_per_micron <= 0 {
        return None;
    }
    let scaled = scale_microns(value, dbu_per_micron, context).ok()?;
    (scaled > 0).then_some(scaled)
}

/// Scale one `WIDTH`/`MINWIDTH`/`SPACING`/`SPACINGTABLE` field for
/// [`LefLibrary::drc_deck_text`].
/// Negative fields are named errors (as the writers reject them); the
/// `scale_microns` rounding then applies, so a positive sub-half-DBU value
/// scales to `0` (the caller omits that rule as vacuous) while a
/// non-finite or out-of-`i64` result is a named error, not an omission.
fn scale_generated_drc_field(
    value: f64,
    dbu_per_micron: i64,
    layer_name: &str,
    field: &str,
) -> Result<i64, LefDefError> {
    if value < 0.0 {
        return Err(LefDefError::new(format!(
            "{field} of LEF layer '{layer_name}' must be non-negative for generated DRC deck, found {value}"
        )));
    }
    scale_microns(
        value,
        dbu_per_micron,
        &format!("{field} of LEF layer '{layer_name}'"),
    )
}

/// Scale one square-micrometre field (`MINENCLOSEDAREA`) for
/// [`LefLibrary::drc_deck_text`]: `value * dbu_per_micron^2` — the
/// linear factor squared, since the target is DBU² per µm² — rounded to
/// the nearest DBU² (`f64::round`, the same policy as
/// [`scale_generated_drc_field`]), so doubling the target
/// DBU-per-micron quadruples the result. Negative fields are named
/// errors; a positive sub-half-DBU² value scales to `0` (the caller
/// omits that rule as vacuous); a non-finite or out-of-`i64` result is a
/// named error, not an omission.
fn scale_generated_drc_area_field(
    value: f64,
    dbu_per_micron: i64,
    layer_name: &str,
    field: &str,
) -> Result<i64, LefDefError> {
    if value < 0.0 {
        return Err(LefDefError::new(format!(
            "{field} of LEF layer '{layer_name}' must be non-negative for generated DRC deck, found {value}"
        )));
    }
    let factor = dbu_per_micron as f64;
    let scaled = value * factor * factor;
    if !scaled.is_finite() || scaled.abs() > i64::MAX as f64 {
        return Err(LefDefError::new(format!(
            "scaled value for {field} of LEF layer '{layer_name}' is out of range: {value} square microns at {dbu_per_micron} DBU/micron (squared scaling)"
        )));
    }
    Ok(scaled.round() as i64)
}

fn microns_rect_to_dbu(
    rect: (f64, f64, f64, f64),
    dbu_per_micron: i64,
    context: &str,
) -> Result<Rect, LefDefError> {
    let x1 = scale_microns(rect.0, dbu_per_micron, context)?;
    let y1 = scale_microns(rect.1, dbu_per_micron, context)?;
    let x2 = scale_microns(rect.2, dbu_per_micron, context)?;
    let y2 = scale_microns(rect.3, dbu_per_micron, context)?;
    Rect::new(x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2))
        .map_err(|error| LefDefError::new(format!("invalid rectangle for {context}: {error}")))
}

/// The GDS transform: reflect about the X axis (when mirrored), then
/// rotate counterclockwise, in exact quarter turns. This mirrors the
/// transform semantics documented on [`Transform`] in `crate::layout`;
/// there is no reusable transform-point helper in this crate.
fn apply_layout_transform(transform: Transform, x: i128, y: i128) -> (i128, i128) {
    let (x, y) = match transform {
        Transform::MX | Transform::MY | Transform::MXR90 | Transform::MYR90 => (x, -y),
        Transform::R0 | Transform::R90 | Transform::R180 | Transform::R270 => (x, y),
    };
    match transform {
        Transform::R90 | Transform::MXR90 => (-y, x),
        Transform::R180 | Transform::MY => (-x, -y),
        Transform::R270 | Transform::MYR90 => (y, -x),
        Transform::R0 | Transform::MX => (x, y),
    }
}

/// Map one point through an instance chain, innermost instance first
/// (the chain is ordered outermost to innermost, as collected while
/// descending from the top cell).
fn map_layout_point(point: (i64, i64), chain: &[(Transform, (i64, i64))]) -> (i128, i128) {
    let (mut x, mut y) = (i128::from(point.0), i128::from(point.1));
    for (transform, origin) in chain.iter().rev() {
        (x, y) = apply_layout_transform(*transform, x, y);
        x += i128::from(origin.0);
        y += i128::from(origin.1);
    }
    (x, y)
}

fn include_layout_bounds(
    bounds: &mut Option<(i128, i128, i128, i128)>,
    min_x: i128,
    min_y: i128,
    max_x: i128,
    max_y: i128,
) {
    *bounds = Some(match *bounds {
        Some((a, b, c, d)) => (a.min(min_x), b.min(min_y), c.max(max_x), d.max(max_y)),
        None => (min_x, min_y, max_x, max_y),
    });
}

/// Collect the flattened bounds of every shape reachable from `cell_name`,
/// applying the instance chain accumulated while descending from the top
/// cell. Rectangle corners, polygon vertices and path centreline points
/// contribute their mapped coordinates; a path point additionally expands
/// by `ceil(width / 2)` on every side, the conservative stroke bound (the
/// layout model records no cap style for a path).
fn collect_layout_bounds(
    layout: &Layout,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    bounds: &mut Option<(i128, i128, i128, i128)>,
) -> Result<(), LefDefError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        LefDefError::new(format!(
            "layout '{}' hierarchy references missing cell '{cell_name}'",
            layout.name
        ))
    })?;
    for shape in &cell.shapes {
        match &shape.geometry {
            Geometry::Rectangle(rect) => {
                let corners = [
                    (rect.min_x, rect.min_y),
                    (rect.max_x, rect.min_y),
                    (rect.max_x, rect.max_y),
                    (rect.min_x, rect.max_y),
                ];
                for corner in corners {
                    let (x, y) = map_layout_point(corner, chain);
                    include_layout_bounds(bounds, x, y, x, y);
                }
            }
            Geometry::Polygon(points) => {
                for point in points {
                    let (x, y) = map_layout_point(*point, chain);
                    include_layout_bounds(bounds, x, y, x, y);
                }
            }
            Geometry::Path { points, width } => {
                let half = i128::from(*width).div_euclid(2) + i128::from(*width).rem_euclid(2);
                for point in points {
                    let (x, y) = map_layout_point(*point, chain);
                    include_layout_bounds(bounds, x - half, y - half, x + half, y + half);
                }
            }
        }
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        let result = collect_layout_bounds(layout, &instance.cell, chain, bounds);
        chain.pop();
        result?;
    }
    Ok(())
}

fn layout_bound_to_i64(value: i128, axis: &str, layout_name: &str) -> Result<i64, LefDefError> {
    i64::try_from(value).map_err(|_| {
        LefDefError::new(format!(
            "flattened layout bounds for DEF design '{layout_name}' exceed signed 64-bit database units: {axis} coordinate {value} does not fit"
        ))
    })
}

/// Exact integer DBU per micrometre for a layout: `1e-6 / dbu_in_meters`
/// must be a positive integer that is exactly representable as an `f64`
/// (and fits `i64`). Binary floating-point division is not exact for the
/// usual decimal units — `1e-6 / 1e-9` is `999.9999999999999`, not `1000`
/// — so the quotient must lie within a relative `1e-12` of the nearest
/// integer; anything further away (for example `333.333...` for a `3e-9`
/// database unit) is rejected with a named [`LefDefError`] rather than
/// silently rounded.
///
/// Neutral derivation shared by DEF conversion
/// ([`DefDesign::from_layout`]) and generated DRC decks
/// ([`LefLibrary::drc_deck_text`]); callers that need a deck for a layout
/// pass this value as its `dbu_per_micron`.
pub fn layout_dbu_per_micron(layout: &Layout) -> Result<i64, LefDefError> {
    let quotient = 1e-6 / layout.dbu_in_meters;
    let rounded = quotient.round();
    let valid = quotient.is_finite()
        && quotient > 0.0
        && (1.0..9_223_372_036_854_775_808.0).contains(&rounded)
        && rounded as i64 as f64 == rounded
        && (quotient - rounded).abs() <= quotient.abs() * 1e-12;
    if !valid {
        return Err(LefDefError::new(format!(
            "cannot derive dbu_per_micron for layout '{}': dbu_in_meters {} does not give an exact positive integer dbu_per_micron (1e-6 / dbu_in_meters = {quotient}); an integer number of database units per micron is required",
            layout.name, layout.dbu_in_meters
        )));
    }
    Ok(rounded as i64)
}

impl DefDesign {
    /// Convert this DEF design against a LEF library into a validated
    /// [`Layout`]; see the module documentation for the exact rules.
    /// Unknown macros, layers and vias are errors naming them.
    pub fn to_layout(&self, lef: &LefLibrary) -> Result<Layout, LefDefError> {
        if self.design.is_empty() {
            return Err(LefDefError::new("DEF design name must not be empty"));
        }
        self.die_area.validate().map_err(|error| {
            LefDefError::new(format!(
                "invalid DEF die area of '{}': {error}",
                self.design
            ))
        })?;
        let dbu_per_micron = if self.dbu_per_micron > 0 {
            self.dbu_per_micron
        } else if lef.dbu_per_micron > 0 {
            lef.dbu_per_micron
        } else {
            DEFAULT_DBU_PER_MICRON
        };
        let technology = lef.to_technology(self.design.clone());
        let mut tech_by_layer: BTreeMap<&str, &TechnologyLayer> = BTreeMap::new();
        for layer in &technology.layers {
            tech_by_layer.insert(layer.name.as_str(), layer);
        }

        let tech_for = |layer_name: &str, context: &str| -> Result<&TechnologyLayer, LefDefError> {
            if let Some(layer) = tech_by_layer.get(layer_name) {
                return Ok(layer);
            }
            if lef.layer_by_name(layer_name).is_some() {
                Err(LefDefError::new(format!(
                    "layer '{layer_name}' in {context} is not a routing or cut layer"
                )))
            } else {
                Err(LefDefError::new(format!(
                    "unknown layer '{layer_name}' in {context}"
                )))
            }
        };

        // One cell per LEF macro, holding its OBS rectangles.
        let mut cells: BTreeMap<String, LayoutCell> = BTreeMap::new();
        for mac in &lef.macros {
            if mac.name == self.design {
                return Err(LefDefError::new(format!(
                    "DEF design name '{}' collides with LEF macro of the same name",
                    self.design
                )));
            }
            if cells.contains_key(&mac.name) {
                return Err(LefDefError::new(format!(
                    "duplicate LEF macro '{name}' in library",
                    name = mac.name
                )));
            }
            let mut shapes = Vec::new();
            for obs in &mac.obs {
                let context = format!("OBS of MACRO '{}'", mac.name);
                let tech = tech_for(&obs.layer, &context)?;
                let rect = microns_rect_to_dbu(
                    obs.rect,
                    dbu_per_micron,
                    &format!(
                        "OBS rectangle on layer '{}' of MACRO '{}'",
                        obs.layer, mac.name
                    ),
                )?;
                shapes.push(LayoutShape {
                    layer: tech.gds_layer,
                    datatype: tech.gds_datatype,
                    geometry: Geometry::Rectangle(rect),
                });
            }
            for polygon in &mac.obs_polygons {
                let context = format!("OBS of MACRO '{}'", mac.name);
                let tech = tech_for(&polygon.layer, &context)?;
                let mut points: Vec<(i64, i64)> = Vec::with_capacity(polygon.points.len());
                for (x, y) in &polygon.points {
                    points.push((
                        scale_microns(
                            *x,
                            dbu_per_micron,
                            &format!(
                                "OBS POLYGON on layer '{}' of MACRO '{}'",
                                polygon.layer, mac.name
                            ),
                        )?,
                        scale_microns(
                            *y,
                            dbu_per_micron,
                            &format!(
                                "OBS POLYGON on layer '{}' of MACRO '{}'",
                                polygon.layer, mac.name
                            ),
                        )?,
                    ));
                }
                shapes.push(LayoutShape {
                    layer: tech.gds_layer,
                    datatype: tech.gds_datatype,
                    geometry: Geometry::Polygon(points),
                });
            }
            cells.insert(
                mac.name.clone(),
                LayoutCell {
                    labels: Vec::new(),
                    name: mac.name.clone(),
                    shapes,
                    instances: Vec::new(),
                },
            );
        }

        // Routed nets become Path shapes in the top cell.
        let via_names: BTreeSet<&str> = lef.vias.iter().map(|via| via.name.as_str()).collect();
        let mut top_shapes: Vec<LayoutShape> = Vec::new();
        for net in &self.nets {
            for point in &net.routing {
                let context = format!("routed net '{}'", net.name);
                tech_for(&point.layer, &context)?;
                if let Some(via) = &point.via
                    && !via_names.contains(via.as_str())
                {
                    return Err(LefDefError::new(format!(
                        "unknown via '{via}' in routed net '{}'",
                        net.name
                    )));
                }
            }
            let mut index = 0usize;
            while index < net.routing.len() {
                let layer_name = net.routing[index].layer.clone();
                let tech = tech_for(&layer_name, &format!("routed net '{}'", net.name))?;
                let mut points: Vec<(i64, i64)> = Vec::new();
                while index < net.routing.len() && net.routing[index].layer == layer_name {
                    let point = net.routing[index].point;
                    if points.last() != Some(&point) {
                        points.push(point);
                    }
                    index += 1;
                }
                if points.len() < 2 {
                    continue;
                }
                let lef_layer = lef
                    .layer_by_name(&layer_name)
                    .expect("routing layer was validated above");
                let width = match lef_layer.width {
                    Some(width_microns) => {
                        let width_dbu = scale_microns(
                            width_microns,
                            dbu_per_micron,
                            &format!(
                                "WIDTH of layer '{layer_name}' used by routed net '{}'",
                                net.name
                            ),
                        )?;
                        if width_dbu < 0 {
                            return Err(LefDefError::new(format!(
                                "WIDTH of layer '{layer_name}' used by routed net '{}' must be non-negative, found {width_dbu}",
                                net.name
                            )));
                        }
                        width_dbu
                    }
                    None => DEFAULT_ROUTE_WIDTH_DBU,
                };
                top_shapes.push(LayoutShape {
                    layer: tech.gds_layer,
                    datatype: tech.gds_datatype,
                    geometry: Geometry::Path { points, width },
                });
            }
        }

        // Components become instances of their macro cells in the top cell.
        let macro_names: BTreeSet<&str> = lef.macros.iter().map(|mac| mac.name.as_str()).collect();
        let mut top_instances: Vec<Instance> = Vec::new();
        let mut seen_components: BTreeSet<&str> = BTreeSet::new();
        for component in &self.components {
            if !seen_components.insert(component.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate DEF component '{}'",
                    component.name
                )));
            }
            if !macro_names.contains(component.macro_name.as_str()) {
                return Err(LefDefError::new(format!(
                    "unknown macro '{}' referenced by component '{}'",
                    component.macro_name, component.name
                )));
            }
            top_instances.push(Instance {
                name: component.name.clone(),
                cell: component.macro_name.clone(),
                origin: component.origin,
                transform: component.orientation,
            });
        }

        cells.insert(
            self.design.clone(),
            LayoutCell {
                labels: Vec::new(),
                name: self.design.clone(),
                shapes: top_shapes,
                instances: top_instances,
            },
        );
        let layout = Layout {
            name: self.design.clone(),
            dbu_in_meters: 1e-6 / dbu_per_micron as f64,
            top: self.design.clone(),
            cells,
        };
        layout
            .validate()
            .map_err(|error| LefDefError::new(format!("converted layout is invalid: {error}")))?;
        Ok(layout)
    }

    /// Convert a validated [`Layout`] into a DEF design; the reverse of
    /// [`DefDesign::to_layout`] for the component placements it carries.
    ///
    /// - `design` is the layout name and `dbu_per_micron` is derived from
    ///   `layout.dbu_in_meters` by [`layout_dbu_per_micron`]: the quotient
    ///   `1e-6 / dbu_in_meters` must be a positive integer exactly
    ///   representable as an `f64`, else a named error.
    /// - `die_area` is the flattened bounds in DBU of every shape
    ///   reachable from the top cell, with instance transforms applied
    ///   recursively (rectangle corners, polygon vertices, and path
    ///   centreline points expanded by `ceil(width / 2)`). Shapes in
    ///   cells that are not reachable from the top cell have no flattened
    ///   placement and do not contribute. When no reachable shape
    ///   contributes a bound, the die area is `(0, 0)-(0, 0)`.
    /// - `components` are the instances of the top cell only, in stored
    ///   order: name, `macro_name` is the instance's cell, origin, and
    ///   orientation is the instance transform directly. Nested
    ///   instances below the top cell are not emitted, because DEF
    ///   component placements are a flat design list.
    /// - `nets` is empty: layouts carry no connectivity.
    ///
    /// The layout is validated with [`Layout::validate`] first, so
    /// duplicate instance names in the top cell are already rejected
    /// there; component-name duplicates are nevertheless checked again
    /// here, as are the die-area invariants, before the design is
    /// returned. Token-level writer invariants (names containing
    /// whitespace, for example) remain [`write_def`]'s to enforce.
    pub fn from_layout(layout: &Layout) -> Result<DefDesign, LefDefError> {
        layout.validate().map_err(|error| {
            LefDefError::new(format!(
                "invalid layout '{}' for DEF conversion: {error}",
                layout.name
            ))
        })?;
        let dbu_per_micron = layout_dbu_per_micron(layout)?;
        let top = layout.cells.get(&layout.top).ok_or_else(|| {
            LefDefError::new(format!(
                "top cell '{}' is not defined in layout '{}'",
                layout.top, layout.name
            ))
        })?;
        let mut components: Vec<DefComponent> = Vec::new();
        let mut seen_components: BTreeSet<&str> = BTreeSet::new();
        for instance in &top.instances {
            if !seen_components.insert(instance.name.as_str()) {
                return Err(LefDefError::new(format!(
                    "duplicate DEF component '{}' derived from layout '{}'",
                    instance.name, layout.name
                )));
            }
            components.push(DefComponent {
                name: instance.name.clone(),
                macro_name: instance.cell.clone(),
                origin: instance.origin,
                orientation: instance.transform,
            });
        }
        let mut chain: Vec<(Transform, (i64, i64))> = Vec::new();
        let mut bounds: Option<(i128, i128, i128, i128)> = None;
        collect_layout_bounds(layout, &layout.top, &mut chain, &mut bounds)?;
        let die_area = match bounds {
            None => Rect {
                min_x: 0,
                min_y: 0,
                max_x: 0,
                max_y: 0,
            },
            Some((min_x, min_y, max_x, max_y)) => Rect {
                min_x: layout_bound_to_i64(min_x, "X", &layout.name)?,
                min_y: layout_bound_to_i64(min_y, "Y", &layout.name)?,
                max_x: layout_bound_to_i64(max_x, "X", &layout.name)?,
                max_y: layout_bound_to_i64(max_y, "Y", &layout.name)?,
            },
        };
        die_area.validate().map_err(|error| {
            LefDefError::new(format!(
                "invalid DEF die area derived from layout '{}': {error}",
                layout.name
            ))
        })?;
        Ok(DefDesign {
            design: layout.name.clone(),
            dbu_per_micron,
            die_area,
            components,
            nets: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEF_SAMPLE: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
MANUFACTURINGGRID 0.005 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
  PITCH 0.40 ;
  RESISTANCE RPERSQ 0.10 ;
  CAPACITANCE CPERSQDIST 0.20 ;
END metal1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
  PITCH 0.40 ;
END metal2
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  SITE core ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
    LAYER metal2 ;
    RECT 0.10 1.10 0.90 1.30 ;
  END
END INVX1
MACRO BUFX2
  CLASS CORE ;
  SIZE 2.0 BY 2.0 ;
  SITE core ;
  OBS
    LAYER metal1 ;
    RECT 0.0 0.0 2.0 0.20 ;
  END
END BUFX2
END LIBRARY
"#;

    /// Stack fixture: MASTERSLICE first (excluded before indexing), then
    /// metal/via interleaved in file order. Included pairs are therefore
    /// metal1 `(1, 0)`, via1 `(2, 1)`, metal2 `(3, 2)`, via2 `(4, 3)`,
    /// metal3 `(5, 4)`, metal4 `(6, 5)`, metal5 `(7, 6)`, metal6 `(8, 7)`.
    /// Directions deliberately break H/V alternation: metal1 is vertical,
    /// metal2 (lowercase) and metal3 are both horizontal, metal4 is `ANY`,
    /// metal5 an unrecognized token and metal6 declares none.
    const LEF_STACK_SAMPLE: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
LAYER metal1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION horizontal ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END metal2
LAYER via2
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via2
LAYER metal3
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END metal3
LAYER metal4
  TYPE ROUTING ;
  DIRECTION ANY ;
END metal4
LAYER metal5
  TYPE ROUTING ;
  DIRECTION DIAGONAL ;
END metal5
LAYER metal6
  TYPE ROUTING ;
END metal6
VIA VIA12
  LAYER metal1 ;
  RECT -0.20 -0.20 0.20 0.20 ;
  LAYER via1 ;
  RECT 0.10 -0.10 -0.10 0.05 ;
  LAYER metal2 ;
  RECT -0.20 -0.20 0.20 0.20 ;
END VIA12
VIA VIA12B
  LAYER metal1 ;
  RECT -0.20 -0.20 0.20 0.20 ;
  LAYER via1 ;
  RECT -0.15 -0.15 0.15 0.15 ;
  LAYER metal2 ;
  RECT -0.20 -0.20 0.20 0.20 ;
END VIA12B
VIA VIA23
  LAYER metal2 ;
  RECT -0.20 -0.20 0.20 0.20 ;
  LAYER via2 ;
  RECT -0.05 -0.05 0.05 0.05 ;
  LAYER metal3 ;
  RECT -0.20 -0.20 0.20 0.20 ;
END VIA23
END LIBRARY
"#;

    const DEF_SAMPLE: &str = r#"VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 10000 10000 ) ;
COMPONENTS 3 ;
  - U1 INVX1 + PLACED ( 1000 2000 ) N ;
  - U2 BUFX2 + PLACED ( 3000 2000 ) FS ;
  - U3 INVX1 + FIXED ( 5000 4000 ) FE ;
END COMPONENTS
NETS 2 ;
  - n1 ( U1 A ) ( U2 Y ) + ROUTED metal1 ( 1000 2000 ) ( 3000 2000 ) VIA12 ( 3000 2000 ) metal2 ( 3000 2000 ) ( 3000 4000 ) ;
  - n2 ( U2 A ) ( U3 Y ) + ROUTED metal1 ( 3000 2100 ) ( 5000 2100 ) ;
END NETS
END DESIGN
"#;

    fn assert_approx(actual: Option<f64>, expected: f64) {
        let value = actual.expect("expected a value");
        assert!(
            (value - expected).abs() < 1e-12,
            "expected {expected}, found {value}"
        );
    }

    #[test]
    fn lef_fields_layers_via_and_macros() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        assert_eq!(lef.version.as_deref(), Some("5.8"));
        assert_eq!(lef.busbitchars, "[]");
        assert_eq!(lef.dividerchar, "/");
        assert_eq!(lef.dbu_per_micron, 1000);
        assert_eq!(lef.layers.len(), 4);

        let metal1 = &lef.layers[0];
        assert_eq!(metal1.name, "metal1");
        assert_eq!(metal1.layer_type, LefLayerType::Routing);
        assert_approx(metal1.width, 0.20);
        assert_approx(metal1.spacing, 0.20);
        assert_approx(metal1.pitch, 0.40);
        assert_eq!(metal1.direction.as_deref(), Some("HORIZONTAL"));
        assert_approx(metal1.resistance_rpersq, 0.10);
        assert_approx(metal1.capacitance_cpersqdist, 0.20);

        assert_eq!(lef.layers[1].name, "metal2");
        assert_eq!(lef.layers[1].layer_type, LefLayerType::Routing);
        assert_eq!(lef.layers[2].name, "via1");
        assert_eq!(lef.layers[2].layer_type, LefLayerType::Cut);
        assert_eq!(lef.layers[3].name, "OVERLAP");
        assert_eq!(lef.layers[3].layer_type, LefLayerType::Masterslice);

        assert_eq!(lef.vias.len(), 1);
        let via = &lef.vias[0];
        assert_eq!(via.name, "VIA12");
        assert_eq!(via.rects.len(), 3);
        assert_eq!(via.rects[0].layer, "metal1");
        assert_eq!(via.rects[1].layer, "via1");
        assert_eq!(via.rects[2].layer, "metal2");
        assert!((via.rects[0].rect.0 + 0.10).abs() < 1e-12);
        assert!((via.rects[0].rect.2 - 0.10).abs() < 1e-12);

        assert_eq!(lef.macros.len(), 2);
        let inv = &lef.macros[0];
        assert_eq!(inv.name, "INVX1");
        assert_eq!(inv.class.as_deref(), Some("CORE"));
        let (w, h) = inv.size.expect("size");
        assert!((w - 1.0).abs() < 1e-12 && (h - 2.0).abs() < 1e-12);
        assert_eq!(inv.origin, (0.0, 0.0));
        assert_eq!(inv.site.as_deref(), Some("core"));
        assert_eq!(inv.obs.len(), 2);
        assert_eq!(inv.obs[0].layer, "metal1");
        assert!((inv.obs[0].rect.2 - 0.90).abs() < 1e-12);
        assert_eq!(inv.obs[1].layer, "metal2");
        assert_eq!(lef.macros[1].name, "BUFX2");
        assert_eq!(lef.macros[1].obs.len(), 1);
    }

    #[test]
    fn lef_to_technology_excludes_masterslice_and_numbers_in_order() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let technology = lef.to_technology("demo");
        assert_eq!(technology.name, "demo");
        assert_eq!(technology.dbu_per_micron, 1000);
        assert_eq!(technology.layers.len(), 3);
        assert!(technology.layer("OVERLAP").is_none());

        let metal1 = technology.layer("metal1").unwrap();
        assert_eq!(metal1.purpose, "drawing");
        assert_eq!(metal1.gds_layer, 1);
        assert_eq!(metal1.gds_datatype, 0);
        let metal2 = technology.layer("metal2").unwrap();
        assert_eq!(metal2.gds_layer, 2);
        assert_eq!(metal2.gds_datatype, 1);
        let via1 = technology.layer("via1").unwrap();
        assert_eq!(via1.purpose, "cut");
        assert_eq!(via1.gds_layer, 3);
        assert_eq!(via1.gds_datatype, 2);
    }

    #[test]
    fn lef_to_technology_preserves_routing_attributes_and_none_where_absent() {
        // LEF_SAMPLE metal1/metal2 declare DIRECTION, WIDTH, SPACING and
        // PITCH; the CUT layer via1 declares only WIDTH/SPACING.
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let technology = lef.to_technology("demo");

        let metal1 = technology.layer("metal1").unwrap();
        assert_eq!(metal1.preferred_direction.as_deref(), Some("HORIZONTAL"));
        assert_eq!(metal1.width_um, Some(0.20));
        assert_eq!(metal1.spacing_um, Some(0.20));
        assert_eq!(metal1.pitch_um, Some(0.40));

        let metal2 = technology.layer("metal2").unwrap();
        assert_eq!(metal2.preferred_direction.as_deref(), Some("VERTICAL"));
        assert_eq!(metal2.width_um, Some(0.20));
        assert_eq!(metal2.spacing_um, Some(0.20));
        assert_eq!(metal2.pitch_um, Some(0.40));

        let via1 = technology.layer("via1").unwrap();
        assert_eq!(via1.preferred_direction, None);
        assert_eq!(via1.width_um, Some(0.20));
        assert_eq!(via1.spacing_um, Some(0.20));
        assert_eq!(via1.pitch_um, None);

        // A layer declaring none of the four statements keeps `None`
        // everywhere: absent statements are never invented.
        let bare = parse_lef("LAYER bare\n  TYPE ROUTING ;\nEND bare\n").unwrap();
        let bare_layer = bare.to_technology("demo").layer("bare").unwrap().clone();
        assert_eq!(bare_layer.preferred_direction, None);
        assert_eq!(bare_layer.width_um, None);
        assert_eq!(bare_layer.spacing_um, None);
        assert_eq!(bare_layer.pitch_um, None);
    }

    const LEF_DRC_SAMPLE: &str = r#"LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
  SPACING 0.10 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.10 ;
END metal2
"#;

    fn lef_drc_sample() -> LefLibrary {
        parse_lef(LEF_DRC_SAMPLE).unwrap()
    }

    #[test]
    fn lef_drc_deck_text_exact_routing_and_cut_included_order() {
        let lef = lef_drc_sample();
        // OVERLAP (MASTERSLICE) is excluded before indexing; via1 (CUT)
        // is included index 1 and emits width/spacing like a routing
        // layer, so metal2 is index 2 -> (3, 2). metal2 has no SPACING,
        // so no metal2.SPACE.
        assert_eq!(
            lef.drc_deck_text(1000).unwrap(),
            "ICSTUDIO_DRC\t1\n\
             layer\tmetal1\t1\t0\n\
             rule\tmetal1.WIDTH\tmin_width\tmetal1\t200\n\
             rule\tmetal1.SPACE\tmin_spacing\tmetal1\tmetal1\t100\n\
             layer\tvia1\t2\t1\n\
             rule\tvia1.WIDTH\tmin_width\tvia1\t200\n\
             rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t200\n\
             layer\tmetal2\t3\t2\n\
             rule\tmetal2.WIDTH\tmin_width\tmetal2\t100\n"
        );
        assert_eq!(
            lef.drc_deck_text(2000).unwrap(),
            "ICSTUDIO_DRC\t1\n\
             layer\tmetal1\t1\t0\n\
             rule\tmetal1.WIDTH\tmin_width\tmetal1\t400\n\
             rule\tmetal1.SPACE\tmin_spacing\tmetal1\tmetal1\t200\n\
             layer\tvia1\t2\t1\n\
             rule\tvia1.WIDTH\tmin_width\tvia1\t400\n\
             rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t400\n\
             layer\tmetal2\t3\t2\n\
             rule\tmetal2.WIDTH\tmin_width\tmetal2\t200\n"
        );
    }

    #[test]
    fn lef_drc_deck_text_rejects_bad_dbu_no_rules_and_bad_names() {
        let lef = lef_drc_sample();
        for dbu_per_micron in [0, -1000] {
            let error = lef.drc_deck_text(dbu_per_micron).unwrap_err().to_string();
            assert!(error.contains("dbu_per_micron"), "{error}");
            assert!(error.contains(&dbu_per_micron.to_string()), "{error}");
        }

        let no_rules = parse_lef("LAYER m1\n TYPE ROUTING ;\n PITCH 0.5 ;\nEND m1\n").unwrap();
        let error = no_rules.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("no rules"), "{error}");

        for bad_name in ["bad name", "", "bad\tname", "métal"] {
            let mut lef = lef_drc_sample();
            lef.layers[1].name = bad_name.to_string();
            let error = lef.drc_deck_text(1000).unwrap_err().to_string();
            assert!(error.contains("printable ASCII"), "{error}");
        }

        // Hand-built duplicate emitted layer names are guard-checked too
        // (parsed libraries already reject duplicates).
        let mut lef = lef_drc_sample();
        lef.layers[3].name = "metal1".to_string();
        let error = lef.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("duplicate layer name 'metal1'"), "{error}");
    }

    #[test]
    fn lef_drc_deck_text_omits_sub_half_dbu_rules() {
        let mut lef = lef_drc_sample();
        // 0.0004 um at 1000 DBU/um is 0.4 DBU, rounding to 0: the WIDTH
        // rule is omitted as vacuous, but SPACING keeps the layer.
        lef.layers[1].width = Some(0.0004);
        assert_eq!(
            lef.drc_deck_text(1000).unwrap(),
            "ICSTUDIO_DRC\t1\n\
             layer\tmetal1\t1\t0\n\
             rule\tmetal1.SPACE\tmin_spacing\tmetal1\tmetal1\t100\n\
             layer\tvia1\t2\t1\n\
             rule\tvia1.WIDTH\tmin_width\tvia1\t200\n\
             rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t200\n\
             layer\tmetal2\t3\t2\n\
             rule\tmetal2.WIDTH\tmin_width\tmetal2\t100\n"
        );

        // When every field is sub-half-DBU, omission reaches zero rules.
        lef.layers[1].spacing = Some(0.0004);
        lef.layers[2].width = Some(0.0004);
        lef.layers[2].spacing = Some(0.0004);
        lef.layers[3].width = Some(0.0001);
        let error = lef.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("no rules"), "{error}");
    }

    #[test]
    fn lef_drc_deck_text_rejects_scale_overflow_and_negative_fields() {
        // CUT fields now emit, so a huge CUT value errors like a routing
        // one (before the routing layer is even reached in file order
        // only when the CUT layer precedes it; here metal1 is first and
        // clean, via1 then fails scaling).
        let mut lef = lef_drc_sample();
        lef.layers[2].width = Some(1e19);
        let error = lef.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("out of range"), "{error}");
        assert!(error.contains("WIDTH"), "{error}");
        assert!(error.contains("via1"), "{error}");

        let mut lef = lef_drc_sample();
        lef.layers[1].width = Some(1e19);
        let error = lef.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("out of range"), "{error}");
        assert!(error.contains("WIDTH"), "{error}");
        assert!(error.contains("metal1"), "{error}");

        let mut lef = lef_drc_sample();
        lef.layers[1].width = Some(-0.1);
        let error = lef.drc_deck_text(1000).unwrap_err().to_string();
        assert!(error.contains("non-negative"), "{error}");
        assert!(error.contains("metal1"), "{error}");
    }

    #[test]
    fn layout_dbu_per_micron_exact_round_trip_and_non_integer_error() {
        let mut layout = layout_for_def();
        for (dbu_in_meters, expected) in [(1e-9, 1000), (2e-9, 500), (1e-7, 10), (1e-6, 1)] {
            layout.dbu_in_meters = dbu_in_meters;
            assert_eq!(layout_dbu_per_micron(&layout).unwrap(), expected);
        }

        // 1e-6 / 3e-9 = 333.333... is not an integer number of DBU/um.
        layout.dbu_in_meters = 3e-9;
        let error = layout_dbu_per_micron(&layout).unwrap_err().to_string();
        assert!(error.contains("mydesign"), "{error}");
        assert!(error.contains("dbu_in_meters"), "{error}");
        assert!(
            error.contains("exact positive integer dbu_per_micron"),
            "{error}"
        );
        assert!(error.contains("333."), "{error}");

        layout.dbu_in_meters = 4e-6;
        let error = layout_dbu_per_micron(&layout).unwrap_err().to_string();
        assert!(
            error.contains("exact positive integer dbu_per_micron"),
            "{error}"
        );

        // The derived value feeds the deck generator directly.
        layout.dbu_in_meters = 1e-9;
        let lef = lef_drc_sample();
        let deck = lef
            .drc_deck_text(layout_dbu_per_micron(&layout).unwrap())
            .unwrap();
        assert!(
            deck.contains("rule\tmetal1.WIDTH\tmin_width\tmetal1\t200\n"),
            "{deck}"
        );
    }

    #[test]
    fn lef_preferred_direction_helper_cases_and_rejections() {
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some("HORIZONTAL")),
            Some(PreferredDirection::Horizontal)
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some(" vertical ")),
            Some(PreferredDirection::Vertical)
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some("horizontal")),
            Some(PreferredDirection::Horizontal)
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some("ANY")),
            None
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some("DIAGONAL")),
            None
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(Some("")),
            None
        );
        assert_eq!(
            LefLibrary::preferred_direction_from_lef_direction(None),
            None
        );
    }

    #[test]
    fn lef_stack_directions_exact_pair_routing_only_and_positional() {
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        // metal1 vertical, metal2/metal3 both horizontal (lowercase in the
        // file for metal2), metal4 ANY, metal5 unrecognized, metal6 absent:
        // every `None` leaves the surface alternation in place.
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 0), (3, 2), (5, 4), (6, 5), (7, 6), (8, 7)]),
            vec![
                Some(PreferredDirection::Vertical),
                Some(PreferredDirection::Horizontal),
                Some(PreferredDirection::Horizontal),
                None,
                None,
                None,
            ]
        );
        // Exact-pair match only: (1, 1) and (3, 0) have a mapped layer number
        // but the wrong datatype; (2, 1) maps to the CUT layer via1; the
        // rest map to nothing.
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 1), (3, 0), (2, 1), (99, 98), (0, 0)]),
            vec![None, None, None, None, None]
        );
        // Duplicate pairs resolve positionally.
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 0), (1, 0), (3, 2)]),
            vec![
                Some(PreferredDirection::Vertical),
                Some(PreferredDirection::Vertical),
                Some(PreferredDirection::Horizontal),
            ]
        );
    }

    #[test]
    fn lef_stack_directions_masterslice_does_not_shift_indices() {
        // LEF_STACK_SAMPLE declares MASTERSLICE first, yet metal1 is (1, 0).
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 0)]),
            vec![Some(PreferredDirection::Vertical)]
        );

        // MASTERSLICE between routing layers does not shift later indices:
        // metal2 is (2, 1), not the (3, 2) it would have if OVERLAP counted.
        let lef = parse_lef(
            "LAYER metal1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\nEND metal1\n\
             LAYER OVERLAP\n TYPE MASTERSLICE ;\nEND OVERLAP\n\
             LAYER metal2\n TYPE ROUTING ;\n DIRECTION VERTICAL ;\nEND metal2\n",
        )
        .unwrap();
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 0), (2, 1), (3, 2)]),
            vec![
                Some(PreferredDirection::Horizontal),
                Some(PreferredDirection::Vertical),
                None,
            ]
        );
    }

    #[test]
    fn lef_stack_via_sizes_first_qualifying_cut_extent_scaled() {
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        assert_eq!(lef.dbu_per_micron, 2000);
        // VIA12 CUT rect (0.10,-0.10)-(-0.10,0.05): normalized extents
        // 0.20 x 0.15 um, max 0.20 um at 2000 DBU/um = 400 DBU. The later
        // VIA12B (600 DBU) also qualifies for metal1-metal2 but first wins.
        // VIA23 CUT rect is 0.10 x 0.10 um = 200 DBU.
        assert_eq!(
            lef.via_sizes_for_stack(&[(1, 0), (3, 2), (5, 4)]),
            vec![Some(400), Some(200)]
        );
        // Non-positive DBU falls back to DEFAULT_DBU_PER_MICRON (1000).
        let mut fallback = lef.clone();
        fallback.dbu_per_micron = 0;
        assert_eq!(
            fallback.via_sizes_for_stack(&[(1, 0), (3, 2), (5, 4)]),
            vec![Some(200), Some(100)]
        );
        // No via covers metal3-metal4.
        assert_eq!(lef.via_sizes_for_stack(&[(5, 4), (6, 5)]), vec![None]);
        // CUT endpoint (2, 1) is via1, and unmapped/wrong-datatype endpoints
        // never qualify, even where a VIA has rects on the named layers.
        assert_eq!(
            lef.via_sizes_for_stack(&[(1, 0), (2, 1), (3, 2)]),
            vec![None, None]
        );
        assert_eq!(lef.via_sizes_for_stack(&[(1, 0), (99, 98)]), vec![None]);
        assert_eq!(lef.via_sizes_for_stack(&[(1, 0), (3, 0)]), vec![None]);
    }

    #[test]
    fn lef_stack_via_without_cut_rect_does_not_qualify() {
        // V12 has rects on both endpoints but none on the CUT layer; VONLY
        // has a CUT rect but no metal2 rect. Neither qualifies for m1-m2.
        let lef = parse_lef(
            "UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
             LAYER m1\n TYPE ROUTING ;\nEND m1\n\
             LAYER cut1\n TYPE CUT ;\nEND cut1\n\
             LAYER m2\n TYPE ROUTING ;\nEND m2\n\
             VIA V12\n\
              LAYER m1 ;\n RECT 0 0 1 1 ;\n\
              LAYER m2 ;\n RECT 0 0 1 1 ;\n END V12\n\
             VIA VONLY\n\
              LAYER m1 ;\n RECT 0 0 1 1 ;\n\
              LAYER cut1 ;\n RECT 0 0 1 1 ;\n END VONLY\n",
        )
        .unwrap();
        assert_eq!(lef.via_sizes_for_stack(&[(1, 0), (3, 2)]), vec![None]);
    }

    #[test]
    fn lef_stack_helpers_empty_and_single_alignment() {
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        assert_eq!(
            lef.preferred_directions_for_stack(&[]),
            Vec::<Option<PreferredDirection>>::new()
        );
        assert_eq!(
            lef.preferred_directions_for_stack(&[(1, 0)]),
            vec![Some(PreferredDirection::Vertical)]
        );
        assert_eq!(lef.via_sizes_for_stack(&[]), Vec::<Option<i64>>::new());
        assert_eq!(
            lef.via_sizes_for_stack(&[(1, 0)]),
            Vec::<Option<i64>>::new()
        );
        assert_eq!(lef.widths_for_stack(&[], 2000), Vec::<Option<i64>>::new());
        assert_eq!(
            lef.clearances_for_stack(&[], 2000),
            Vec::<Option<i64>>::new()
        );
        assert_eq!(lef.widths_for_stack(&[(1, 0)], 2000), vec![Some(400)]);
        assert_eq!(lef.clearances_for_stack(&[(1, 0)], 2000), vec![Some(400)]);
    }

    #[test]
    fn lef_stack_widths_and_clearances_exact_scaled_routing_only() {
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        // metal1/metal2/metal3 declare WIDTH/SPACING 0.20 um; at the
        // caller's 2000 DBU/um that is 400 DBU. metal4/metal5/metal6
        // declare neither field, so they are None (surface fallback).
        let stack = [(1, 0), (3, 2), (5, 4), (6, 5), (7, 6), (8, 7)];
        assert_eq!(
            lef.widths_for_stack(&stack, 2000),
            vec![Some(400), Some(400), Some(400), None, None, None]
        );
        assert_eq!(
            lef.clearances_for_stack(&stack, 2000),
            vec![Some(400), Some(400), Some(400), None, None, None]
        );
        // Scaling uses the caller-supplied DBU/um, not the LEF UNITS value.
        assert_eq!(
            lef.widths_for_stack(&stack, 1000),
            vec![Some(200), Some(200), Some(200), None, None, None]
        );
        assert_eq!(lef.clearances_for_stack(&[(5, 4)], 1000), vec![Some(200)]);
        // Exact-pair match only: (1, 1)/(3, 0) have the wrong datatype;
        // (2, 1) maps to the CUT layer via1, whose WIDTH/SPACING never
        // qualify; the rest map to nothing.
        let unmatched = [(1, 1), (3, 0), (2, 1), (99, 98), (0, 0)];
        assert_eq!(
            lef.widths_for_stack(&unmatched, 2000),
            vec![None, None, None, None, None]
        );
        assert_eq!(
            lef.clearances_for_stack(&unmatched, 2000),
            vec![None, None, None, None, None]
        );
        // Duplicate pairs resolve positionally.
        assert_eq!(
            lef.widths_for_stack(&[(1, 0), (1, 0)], 2000),
            vec![Some(400), Some(400)]
        );
    }

    #[test]
    fn lef_stack_widths_clearances_zero_omitted_overflow_and_bad_dbu_none() {
        let lef = parse_lef(
            "LAYER m1\n TYPE ROUTING ;\n WIDTH 0 ;\n SPACING 0 ;\nEND m1\n\
             LAYER m2\n TYPE ROUTING ;\n WIDTH 0.0004 ;\n SPACING 0.0004 ;\nEND m2\n\
             LAYER m3\n TYPE ROUTING ;\n WIDTH 0.25 ;\n SPACING 0.5 ;\nEND m3\n\
             LAYER m4\n TYPE ROUTING ;\nEND m4\n",
        )
        .unwrap();
        let stack = [(1, 0), (2, 1), (3, 2), (4, 3)];
        // m1 is exactly zero and m2 rounds to zero at 1000 DBU/um
        // (0.4 DBU): both are None, never Some(0). m4 omits the fields.
        assert_eq!(
            lef.widths_for_stack(&stack, 1000),
            vec![None, None, Some(250), None]
        );
        assert_eq!(
            lef.clearances_for_stack(&stack, 1000),
            vec![None, None, Some(500), None]
        );
        // A non-positive caller DBU/um scales nothing (documented None).
        assert_eq!(
            lef.widths_for_stack(&stack, 0),
            vec![None, None, None, None]
        );
        assert_eq!(
            lef.clearances_for_stack(&stack, -1000),
            vec![None, None, None, None]
        );
        // Unscalable (overflow) and negative hand-built fields are None,
        // mirroring the via-size helper's precedent.
        let mut bad = lef.clone();
        bad.layers[2].width = Some(1e30);
        bad.layers[2].spacing = Some(f64::INFINITY);
        assert_eq!(bad.widths_for_stack(&stack, 1000)[2], None);
        assert_eq!(bad.clearances_for_stack(&stack, 1000)[2], None);
        bad.layers[2].width = Some(-1.0);
        bad.layers[2].spacing = Some(-1.0);
        assert_eq!(bad.widths_for_stack(&stack, 1000)[2], None);
        assert_eq!(bad.clearances_for_stack(&stack, 1000)[2], None);
    }

    #[test]
    fn lef_stack_widths_clearances_masterslice_does_not_shift_indices() {
        // LEF_STACK_SAMPLE declares MASTERSLICE first, yet metal1 is (1, 0).
        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        assert_eq!(lef.widths_for_stack(&[(1, 0)], 2000), vec![Some(400)]);

        // MASTERSLICE between routing layers does not shift later indices:
        // metal2 is (2, 1), not the (3, 2) it would have if OVERLAP counted.
        let lef = parse_lef(
            "LAYER metal1\n TYPE ROUTING ;\n WIDTH 0.10 ;\n SPACING 0.20 ;\nEND metal1\n\
             LAYER OVERLAP\n TYPE MASTERSLICE ;\nEND OVERLAP\n\
             LAYER metal2\n TYPE ROUTING ;\n WIDTH 0.30 ;\n SPACING 0.40 ;\nEND metal2\n",
        )
        .unwrap();
        let stack = [(1, 0), (2, 1), (3, 2)];
        assert_eq!(
            lef.widths_for_stack(&stack, 1000),
            vec![Some(100), Some(300), None]
        );
        assert_eq!(
            lef.clearances_for_stack(&stack, 1000),
            vec![Some(200), Some(400), None]
        );
    }

    #[test]
    fn lef_stack_overrides_survive_technology_store_round_trip() {
        use crate::tech_store::TechnologyStore;

        let root = std::env::temp_dir().join(format!(
            "icstudio-lefdef-stack-overrides-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let lef = parse_lef(LEF_STACK_SAMPLE).unwrap();
        TechnologyStore::save_new(&root, "stacktech", &lef).unwrap();
        // Stored bytes are the canonical re-emission, which keeps DIRECTION
        // tokens (including lowercase) and VIA rects.
        let stored_text =
            std::fs::read_to_string(TechnologyStore::path(&root, "stacktech").unwrap()).unwrap();
        assert!(
            stored_text.contains("DIRECTION VERTICAL ;"),
            "{stored_text}"
        );
        assert!(
            stored_text.contains("DIRECTION horizontal ;"),
            "{stored_text}"
        );
        assert!(stored_text.contains("VIA VIA12\n"), "{stored_text}");

        let reloaded = TechnologyStore::open(&root, "stacktech").unwrap();
        assert_eq!(reloaded, lef);
        assert_eq!(
            reloaded.preferred_directions_for_stack(&[(1, 0), (3, 2), (5, 4), (6, 5)]),
            vec![
                Some(PreferredDirection::Vertical),
                Some(PreferredDirection::Horizontal),
                Some(PreferredDirection::Horizontal),
                None,
            ]
        );
        assert_eq!(
            reloaded.via_sizes_for_stack(&[(1, 0), (3, 2), (5, 4)]),
            vec![Some(400), Some(200)]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lef_defaults_when_units_absent() {
        let lef = parse_lef("LAYER m\n TYPE ROUTING ;\n WIDTH 0.1 ;\nEND m\n").unwrap();
        assert_eq!(lef.version, None);
        assert_eq!(lef.busbitchars, "[]");
        assert_eq!(lef.dividerchar, "/");
        assert_eq!(lef.dbu_per_micron, DEFAULT_DBU_PER_MICRON);
    }

    #[test]
    fn def_fields_components_nets_and_diearea() {
        let def = parse_def(DEF_SAMPLE).unwrap();
        assert_eq!(def.design, "top");
        assert_eq!(def.dbu_per_micron, 1000);
        assert_eq!(
            def.die_area,
            Rect {
                min_x: 0,
                min_y: 0,
                max_x: 10000,
                max_y: 10000
            }
        );
        assert_eq!(def.components.len(), 3);
        assert_eq!(def.components[0].name, "U1");
        assert_eq!(def.components[0].macro_name, "INVX1");
        assert_eq!(def.components[0].origin, (1000, 2000));
        assert_eq!(def.components[0].orientation, Transform::R0);
        assert_eq!(def.components[1].orientation, Transform::MX);
        assert_eq!(def.components[2].orientation, Transform::MYR90);

        assert_eq!(def.nets.len(), 2);
        let n1 = &def.nets[0];
        assert_eq!(n1.name, "n1");
        assert_eq!(n1.connections.len(), 2);
        assert_eq!(n1.connections[0].component, "U1");
        assert_eq!(n1.connections[0].pin, "A");
        assert_eq!(n1.connections[1].pin, "Y");
        assert_eq!(n1.routing.len(), 5);
        assert_eq!(n1.routing[0].layer, "metal1");
        assert_eq!(n1.routing[0].point, (1000, 2000));
        assert_eq!(n1.routing[0].via, None);
        assert_eq!(n1.routing[2].via.as_deref(), Some("VIA12"));
        assert_eq!(n1.routing[2].point, (3000, 2000));
        assert_eq!(n1.routing[3].layer, "metal2");
        assert_eq!(n1.routing[4].point, (3000, 4000));
        assert_eq!(def.nets[1].routing.len(), 2);
    }

    #[test]
    fn def_to_layout_instances_obs_shapes_and_paths() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let def = parse_def(DEF_SAMPLE).unwrap();
        let layout = def.to_layout(&lef).unwrap();
        layout.validate().unwrap();
        assert_eq!(layout.name, "top");
        assert_eq!(layout.top, "top");
        assert!((layout.dbu_in_meters - 1e-9).abs() < 1e-18);

        // Macro cells carry OBS rectangles scaled from microns to DBU.
        let inv = &layout.cells["INVX1"];
        assert_eq!(inv.shapes.len(), 2);
        assert_eq!(inv.shapes[0].layer, 1);
        assert_eq!(inv.shapes[0].datatype, 0);
        assert_eq!(
            inv.shapes[0].geometry,
            Geometry::Rectangle(Rect::new(100, 100, 900, 300).unwrap())
        );
        assert_eq!(inv.shapes[1].layer, 2);
        assert_eq!(inv.shapes[1].datatype, 1);
        assert_eq!(
            inv.shapes[1].geometry,
            Geometry::Rectangle(Rect::new(100, 1100, 900, 1300).unwrap())
        );

        let top = &layout.cells["top"];
        assert_eq!(top.instances.len(), 3);
        assert_eq!(top.instances[0].name, "U1");
        assert_eq!(top.instances[0].cell, "INVX1");
        assert_eq!(top.instances[0].origin, (1000, 2000));
        assert_eq!(top.instances[0].transform, Transform::R0);
        assert_eq!(top.instances[1].transform, Transform::MX);
        assert_eq!(top.instances[2].transform, Transform::MYR90);

        // n1 has a metal1 run and a metal2 run; n2 one metal1 run.
        assert_eq!(top.shapes.len(), 3);
        assert_eq!(
            top.shapes[0].geometry,
            Geometry::Path {
                points: vec![(1000, 2000), (3000, 2000)],
                width: 200
            }
        );
        assert_eq!(top.shapes[0].layer, 1);
        assert_eq!(top.shapes[0].datatype, 0);
        assert_eq!(
            top.shapes[1].geometry,
            Geometry::Path {
                points: vec![(3000, 2000), (3000, 4000)],
                width: 200
            }
        );
        assert_eq!(top.shapes[1].layer, 2);
        assert_eq!(top.shapes[1].datatype, 1);
        assert_eq!(
            top.shapes[2].geometry,
            Geometry::Path {
                points: vec![(3000, 2100), (5000, 2100)],
                width: 200
            }
        );
    }

    /// Nested fixture for the reverse mapping: TOP instances MID under
    /// `R90` and LEAF under `MX`, and MID instances LEAF under `MX`.
    /// LEAF carries a rectangle, a width-6 path and a polygon, so the
    /// die area exercises corner, vertex and stroke bounds.
    fn layout_for_def() -> Layout {
        let mut cells: BTreeMap<String, LayoutCell> = BTreeMap::new();
        cells.insert(
            "LEAF".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "LEAF".to_string(),
                shapes: vec![
                    LayoutShape {
                        layer: 1,
                        datatype: 0,
                        geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 30).unwrap()),
                    },
                    LayoutShape {
                        layer: 1,
                        datatype: 0,
                        geometry: Geometry::Path {
                            points: vec![(0, 0), (20, 10)],
                            width: 6,
                        },
                    },
                    LayoutShape {
                        layer: 2,
                        datatype: 0,
                        geometry: Geometry::Polygon(vec![(5, 5), (15, 5), (5, 25)]),
                    },
                ],
                instances: Vec::new(),
            },
        );
        cells.insert(
            "MID".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "MID".to_string(),
                shapes: vec![LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry: Geometry::Rectangle(Rect::new(100, 100, 110, 120).unwrap()),
                }],
                instances: vec![Instance {
                    name: "leaf_inst".to_string(),
                    cell: "LEAF".to_string(),
                    origin: (5, 7),
                    transform: Transform::MX,
                }],
            },
        );
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "TOP".to_string(),
                shapes: vec![
                    LayoutShape {
                        layer: 1,
                        datatype: 0,
                        geometry: Geometry::Rectangle(Rect::new(0, 0, 50, 60).unwrap()),
                    },
                    LayoutShape {
                        layer: 2,
                        datatype: 0,
                        geometry: Geometry::Polygon(vec![(200, 0), (260, 0), (200, 40)]),
                    },
                ],
                instances: vec![
                    Instance {
                        name: "mid_inst".to_string(),
                        cell: "MID".to_string(),
                        origin: (1000, 2000),
                        transform: Transform::R90,
                    },
                    Instance {
                        name: "leaf_top".to_string(),
                        cell: "LEAF".to_string(),
                        origin: (-500, 300),
                        transform: Transform::MX,
                    },
                ],
            },
        );
        Layout {
            name: "mydesign".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn def_from_layout_components_die_area_and_dbu_are_exact() {
        let layout = layout_for_def();
        layout.validate().unwrap();
        let def = DefDesign::from_layout(&layout).unwrap();
        assert_eq!(def.design, "mydesign");
        assert_eq!(def.dbu_per_micron, 1000);
        // Hand-computed flattened bounds: LEAF's local bound is
        // (-3,-3)..(23,30) (the width-6 path expands its points by 3);
        // under MX at (5,7) inside MID it is (2,-23)..(28,10), so MID's
        // subtree bound is (2,-23)..(110,120); under R90 at (1000,2000)
        // in TOP that is (880,2002)..(1023,2110). TOP's own shapes reach
        // (0,0)..(260,60), and the direct LEAF instance under MX at
        // (-500,300) reaches (-503,270)..(-477,303).
        assert_eq!(
            def.die_area,
            Rect {
                min_x: -503,
                min_y: 0,
                max_x: 1023,
                max_y: 2110,
            }
        );
        // Only the top cell's instances become components, in stored
        // order, with the instance transform as the orientation; the
        // nested `leaf_inst` inside MID is not emitted.
        assert_eq!(
            def.components,
            vec![
                DefComponent {
                    name: "mid_inst".to_string(),
                    macro_name: "MID".to_string(),
                    origin: (1000, 2000),
                    orientation: Transform::R90,
                },
                DefComponent {
                    name: "leaf_top".to_string(),
                    macro_name: "LEAF".to_string(),
                    origin: (-500, 300),
                    orientation: Transform::MX,
                },
            ]
        );
        assert!(def.nets.is_empty());
        // The written DEF re-parses to the identical model.
        let text = write_def(&def).unwrap();
        assert_eq!(parse_def(&text).unwrap(), def);
    }

    #[test]
    fn def_from_layout_empty_layout_has_zero_die_area() {
        let mut cells: BTreeMap<String, LayoutCell> = BTreeMap::new();
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "TOP".to_string(),
                shapes: Vec::new(),
                instances: Vec::new(),
            },
        );
        let layout = Layout {
            name: "empty".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        let def = DefDesign::from_layout(&layout).unwrap();
        assert_eq!(def.design, "empty");
        assert_eq!(def.dbu_per_micron, 1000);
        assert_eq!(
            def.die_area,
            Rect {
                min_x: 0,
                min_y: 0,
                max_x: 0,
                max_y: 0,
            }
        );
        assert!(def.components.is_empty());
        assert!(def.nets.is_empty());
        assert_eq!(parse_def(&write_def(&def).unwrap()).unwrap(), def);
    }

    #[test]
    fn def_from_layout_rejects_non_integer_dbu_per_micron() {
        // 1e-6 / 3e-9 = 333.333... is not an integer number of DBU/um.
        let mut layout = layout_for_def();
        layout.dbu_in_meters = 3e-9;
        let error = DefDesign::from_layout(&layout).unwrap_err().to_string();
        assert!(error.contains("mydesign"), "{error}");
        assert!(error.contains("dbu_in_meters"), "{error}");
        assert!(
            error.contains("exact positive integer dbu_per_micron"),
            "{error}"
        );
        assert!(error.contains("333."), "{error}");

        // A database unit larger than a micrometre gives a quotient
        // below 1, which is likewise not a positive integer.
        let mut layout = layout_for_def();
        layout.dbu_in_meters = 4e-6;
        let error = DefDesign::from_layout(&layout).unwrap_err().to_string();
        assert!(
            error.contains("exact positive integer dbu_per_micron"),
            "{error}"
        );
    }

    #[test]
    fn def_from_layout_validates_the_layout_first() {
        let mut layout = layout_for_def();
        layout.top = "MISSING".to_string();
        let error = DefDesign::from_layout(&layout).unwrap_err().to_string();
        assert!(error.contains("invalid layout 'mydesign'"), "{error}");
        assert!(error.contains("top cell 'MISSING'"), "{error}");
    }

    #[test]
    fn orientation_mapping_covers_all_eight() {
        let cases: [(&str, Transform); 8] = [
            ("N", Transform::R0),
            ("W", Transform::R90),
            ("S", Transform::R180),
            ("E", Transform::R270),
            ("FN", Transform::MY),
            ("FS", Transform::MX),
            ("FW", Transform::MXR90),
            ("FE", Transform::MYR90),
        ];
        let mut text =
            String::from("DESIGN orienttop ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 8 ;\n");
        for (index, (code, _)) in cases.iter().enumerate() {
            text.push_str(&format!(
                " - U{index} INVX1 + PLACED ( {} 0 ) {code} ;\n",
                index * 1000
            ));
        }
        text.push_str("END COMPONENTS\nEND DESIGN\n");
        let def = parse_def(&text).unwrap();
        assert_eq!(def.components.len(), 8);
        for (component, (_, expected)) in def.components.iter().zip(cases.iter()) {
            assert_eq!(
                component.orientation, *expected,
                "component {}",
                component.name
            );
        }
    }

    #[test]
    fn parsed_structs_and_conversions_are_deterministic() {
        let lef_first = parse_lef(LEF_SAMPLE).unwrap();
        let lef_second = LefLibrary::parse(LEF_SAMPLE).unwrap();
        assert_eq!(lef_first, lef_second);
        let def_first = parse_def(DEF_SAMPLE).unwrap();
        let def_second = DefDesign::parse(DEF_SAMPLE).unwrap();
        assert_eq!(def_first, def_second);
        assert_eq!(LEF_SAMPLE.parse::<LefLibrary>().unwrap(), lef_first);
        assert_eq!(DEF_SAMPLE.parse::<DefDesign>().unwrap(), def_first);
        assert_eq!(
            lef_first.to_technology("demo"),
            lef_second.to_technology("demo")
        );
        assert_eq!(
            def_first.to_layout(&lef_first).unwrap(),
            def_second.to_layout(&lef_second).unwrap()
        );
    }

    #[test]
    fn default_route_width_used_when_layer_has_no_width() {
        let lef = parse_lef(
            "UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nLAYER metal3\n TYPE ROUTING ;\n PITCH 0.5 ;\nEND metal3\n",
        )
        .unwrap();
        let def = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nNETS 1 ;\n - n ( PIN a ) + ROUTED metal3 ( 0 0 ) ( 100 0 ) ;\nEND NETS\nEND DESIGN\n",
        )
        .unwrap();
        let layout = def.to_layout(&lef).unwrap();
        assert_eq!(
            layout.cells["d"].shapes[0].geometry,
            Geometry::Path {
                points: vec![(0, 0), (100, 0)],
                width: DEFAULT_ROUTE_WIDTH_DBU
            }
        );
    }

    #[test]
    fn unterminated_layer_reports_start_line() {
        let error = parse_lef("LAYER metal1\n TYPE ROUTING ;\n WIDTH 0.2 ;\n").unwrap_err();
        let message = error.to_string();
        assert!(message.contains("line 1"), "{message}");
        assert!(message.contains("unterminated LAYER 'metal1'"), "{message}");
        assert!(message.contains("missing END metal1"), "{message}");
    }

    #[test]
    fn unterminated_macro_and_obs_report_lines() {
        let macro_error = parse_lef(
            "LAYER m\n TYPE ROUTING ;\nEND m\nMACRO BAD\n CLASS CORE ;\n SIZE 1 BY 1 ;\n",
        )
        .unwrap_err()
        .to_string();
        assert!(macro_error.contains("line 4"), "{macro_error}");
        assert!(
            macro_error.contains("unterminated MACRO 'BAD'"),
            "{macro_error}"
        );

        let obs_error = parse_lef(
            "LAYER m\n TYPE ROUTING ;\nEND m\nMACRO BAD\n OBS\n  LAYER m ;\n  RECT 0 0 1 1 ;\n",
        )
        .unwrap_err()
        .to_string();
        assert!(obs_error.contains("line 5"), "{obs_error}");
        assert!(
            obs_error.contains("unterminated OBS in MACRO 'BAD'"),
            "{obs_error}"
        );
    }

    #[test]
    fn unterminated_components_reports_start_line() {
        let error = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - U1 INVX1 + PLACED ( 0 0 ) N ;\n",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("line 3"), "{error}");
        assert!(error.contains("unterminated COMPONENTS"), "{error}");
        assert!(error.contains("END COMPONENTS"), "{error}");
    }

    #[test]
    fn bad_numbers_report_lines() {
        let lef_error = parse_lef("LAYER metal1\n TYPE ROUTING ;\n WIDTH abc ;\nEND metal1\n")
            .unwrap_err()
            .to_string();
        assert!(lef_error.contains("line 3"), "{lef_error}");
        assert!(lef_error.contains("invalid number 'abc'"), "{lef_error}");
        assert!(lef_error.contains("WIDTH in LAYER 'metal1'"), "{lef_error}");

        let def_error = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( xx 10 ) ;\nEND DESIGN\n",
        )
        .unwrap_err()
        .to_string();
        assert!(def_error.contains("line 3"), "{def_error}");
        assert!(def_error.contains("invalid integer 'xx'"), "{def_error}");
    }

    #[test]
    fn unknown_layer_in_via_and_macro_obs_report_lines() {
        let via_error = parse_lef(
            "LAYER metal1\n TYPE ROUTING ;\nEND metal1\nVIA V1\n LAYER ghost ;\n RECT 0 0 1 1 ;\nEND V1\n",
        )
        .unwrap_err()
        .to_string();
        assert!(via_error.contains("line 5"), "{via_error}");
        assert!(
            via_error.contains("unknown layer 'ghost' in VIA 'V1'"),
            "{via_error}"
        );

        let obs_error = parse_lef(
            "LAYER metal1\n TYPE ROUTING ;\nEND metal1\nMACRO M1\n OBS\n  LAYER ghost ;\n  RECT 0 0 1 1 ;\n END\nEND M1\n",
        )
        .unwrap_err()
        .to_string();
        assert!(obs_error.contains("line 6"), "{obs_error}");
        assert!(
            obs_error.contains("unknown layer 'ghost' in OBS of MACRO 'M1'"),
            "{obs_error}"
        );
    }

    #[test]
    fn unknown_macro_in_def_is_conversion_error() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let def = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - U9 GHOST + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
        )
        .unwrap();
        let error = def.to_layout(&lef).unwrap_err().to_string();
        assert!(error.contains("unknown macro 'GHOST'"), "{error}");
        assert!(error.contains("component 'U9'"), "{error}");
    }

    #[test]
    fn unknown_layer_and_via_in_routing_are_conversion_errors() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let ghost_layer = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nNETS 1 ;\n - n1 ( PIN a ) + ROUTED ghost ( 0 0 ) ( 100 0 ) ;\nEND NETS\nEND DESIGN\n",
        )
        .unwrap();
        let error = ghost_layer.to_layout(&lef).unwrap_err().to_string();
        assert!(error.contains("unknown layer 'ghost'"), "{error}");
        assert!(error.contains("routed net 'n1'"), "{error}");

        let ghost_via = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nNETS 1 ;\n - n1 ( PIN a ) + ROUTED metal1 ( 0 0 ) ( 100 0 ) NOVIA ( 100 0 ) ;\nEND NETS\nEND DESIGN\n",
        )
        .unwrap();
        let error = ghost_via.to_layout(&lef).unwrap_err().to_string();
        assert!(error.contains("unknown via 'NOVIA'"), "{error}");
        assert!(error.contains("routed net 'n1'"), "{error}");
    }

    #[test]
    fn bad_orientation_reports_line() {
        let error = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - U1 INVX1 + PLACED ( 0 0 ) XX ;\nEND COMPONENTS\nEND DESIGN\n",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("line 4"), "{error}");
        assert!(error.contains("bad orientation 'XX'"), "{error}");
        assert!(error.contains("component 'U1'"), "{error}");
    }

    #[test]
    fn mismatched_layer_end_and_count_mismatch_are_errors() {
        let mismatch = parse_lef("LAYER metal1\n TYPE ROUTING ;\nEND metal2\n")
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("line 3"), "{mismatch}");
        assert!(
            mismatch.contains("mismatched END 'metal2' for LAYER 'metal1'"),
            "{mismatch}"
        );

        let count = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 2 ;\n - U1 INVX1 + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
        )
        .unwrap_err()
        .to_string();
        assert!(count.contains("line 5"), "{count}");
        assert!(
            count.contains("COMPONENTS count mismatch: declared 2 but found 1"),
            "{count}"
        );
    }

    #[test]
    fn unsupported_constructs_are_named_errors() {
        // Since the S0 tech-LEF widening, a `PROPERTY` inside a `LAYER`
        // is an enumerated skip (censused), not a refusal; an unknown
        // `LAYER` statement still refuses by name.
        let property =
            parse_lef("LAYER metal1\n TYPE ROUTING ;\n PROPERTY foo \"bar\" ;\nEND metal1\n")
                .unwrap();
        assert_eq!(property.skipped, ["PROPERTY"]);
        let unknown_layer_statement =
            parse_lef("LAYER metal1\n TYPE ROUTING ;\n BOGUSSTATEMENT 1 ;\nEND metal1\n")
                .unwrap_err()
                .to_string();
        assert!(
            unknown_layer_statement.contains("line 3"),
            "{unknown_layer_statement}"
        );
        assert!(
            unknown_layer_statement.contains("unsupported LEF statement 'BOGUSSTATEMENT'"),
            "{unknown_layer_statement}"
        );

        let tracks = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nTRACKS X 0 DO 10 STEP 100 LAYER metal1 ;\nEND DESIGN\n",
        )
        .unwrap_err()
        .to_string();
        assert!(tracks.contains("line 3"), "{tracks}");
        assert!(
            tracks.contains("unsupported DEF statement/section 'TRACKS'"),
            "{tracks}"
        );

        // A top-level SITE section is record-skipped since S0 (censused
        // as "SITE"), not refused; asserted here so the inversion of the
        // pre-S0 expectation is explicit.
        let site = parse_lef("SITE core\n SIZE 1 BY 1 ;\nEND core\n").unwrap();
        assert_eq!(site.skipped, ["SITE"]);
        assert!(site.layers.is_empty() && site.macros.is_empty());
    }

    #[test]
    fn masterslice_obs_layer_is_rejected_at_conversion() {
        let lef = parse_lef(
            "LAYER OVERLAP\n TYPE MASTERSLICE ;\nEND OVERLAP\nMACRO M1\n SIZE 1 BY 1 ;\n OBS\n  LAYER OVERLAP ;\n  RECT 0 0 1 1 ;\n END\nEND M1\n",
        )
        .unwrap();
        let def = parse_def(
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - U1 M1 + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
        )
        .unwrap();
        let error = def.to_layout(&lef).unwrap_err().to_string();
        assert!(error.contains("layer 'OVERLAP'"), "{error}");
        assert!(error.contains("not a routing or cut layer"), "{error}");
    }

    #[test]
    fn lef_writer_round_trips_sample_and_minimal_fixtures() {
        let lef = parse_lef(LEF_SAMPLE).unwrap();
        let text = write_lef(&lef).unwrap();
        assert_eq!(write_lef(&lef).unwrap(), text);
        assert!(text.contains("VERSION 5.8 ;"), "{text}");
        assert!(text.contains("END LIBRARY"), "{text}");
        assert_eq!(parse_lef(&text).unwrap(), lef);

        let minimal = parse_lef("LAYER m\n TYPE ROUTING ;\n WIDTH 0.1 ;\nEND m\n").unwrap();
        assert_eq!(parse_lef(&write_lef(&minimal).unwrap()).unwrap(), minimal);
    }

    #[test]
    fn def_writer_round_trips_sample_and_minimal_fixtures() {
        let def = parse_def(DEF_SAMPLE).unwrap();
        let text = write_def(&def).unwrap();
        assert_eq!(write_def(&def).unwrap(), text);
        assert!(text.contains("DESIGN top ;"), "{text}");
        assert!(text.ends_with("END DESIGN\n"), "{text}");
        assert_eq!(parse_def(&text).unwrap(), def);

        let minimal = parse_def("DESIGN d ;\nEND DESIGN\n").unwrap();
        assert_eq!(parse_def(&write_def(&minimal).unwrap()).unwrap(), minimal);
    }

    #[test]
    fn hand_built_lef_model_write_parse_round_trip() {
        let library = LefLibrary {
            version: Some("5.8".to_string()),
            busbitchars: "[]".to_string(),
            dividerchar: "/".to_string(),
            dbu_per_micron: 2000,
            layers: vec![
                LefLayer {
                    name: "metal1".to_string(),
                    layer_type: LefLayerType::Routing,
                    width: Some(0.1),
                    spacing: Some(0.3),
                    pitch: Some(0.4),
                    direction: Some("HORIZONTAL".to_string()),
                    resistance_rpersq: Some(0.07),
                    capacitance_cpersqdist: Some(0.2),
                    min_width: Some(0.1),
                    spacing_table: Some(LefSpacingTable {
                        rows: vec![(0.0, vec![(0.1, 0.3), (3.0, 0.45)])],
                    }),
                    min_enclosed_area: Some(0.14),
                    enclosure_below: Some((0.01, 0.02)),
                    enclosure_above: Some((0.03, 0.04)),
                },
                LefLayer {
                    name: "via1".to_string(),
                    layer_type: LefLayerType::Cut,
                    width: Some(0.2),
                    spacing: None,
                    pitch: None,
                    direction: None,
                    resistance_rpersq: None,
                    capacitance_cpersqdist: None,
                    min_width: None,
                    spacing_table: None,
                    min_enclosed_area: None,
                    enclosure_below: None,
                    enclosure_above: None,
                },
                LefLayer {
                    name: "OVERLAP".to_string(),
                    layer_type: LefLayerType::Masterslice,
                    width: None,
                    spacing: None,
                    pitch: None,
                    direction: None,
                    resistance_rpersq: None,
                    capacitance_cpersqdist: None,
                    min_width: None,
                    spacing_table: None,
                    min_enclosed_area: None,
                    enclosure_below: None,
                    enclosure_above: None,
                },
            ],
            vias: vec![
                LefVia {
                    name: "VIA12".to_string(),
                    is_default: true,
                    rects: vec![
                        LefViaRect {
                            layer: "metal1".to_string(),
                            rect: (-0.1, -0.1, 0.1, 0.1),
                        },
                        LefViaRect {
                            layer: "via1".to_string(),
                            rect: (-0.1, -0.1, 0.1, 0.1),
                        },
                        LefViaRect {
                            layer: "metal1".to_string(),
                            rect: (-0.05, -0.05, 0.05, 0.05),
                        },
                    ],
                    resistance: Some(2.5),
                },
                LefVia {
                    name: "VIA_EMPTY".to_string(),
                    is_default: false,
                    rects: Vec::new(),
                    resistance: None,
                },
            ],
            viarules: Vec::new(),
            macros: vec![
                LefMacro {
                    name: "INVX1".to_string(),
                    class: Some("CORE".to_string()),
                    size: Some((1.25, 2.5)),
                    origin: (-0.5, 0.25),
                    site: Some("core".to_string()),
                    obs: vec![
                        LefObsRect {
                            layer: "metal1".to_string(),
                            rect: (0.1, 0.1, 0.9, 0.3),
                        },
                        LefObsRect {
                            layer: "metal1".to_string(),
                            rect: (0.1, 0.4, 0.9, 0.6),
                        },
                        LefObsRect {
                            layer: "via1".to_string(),
                            rect: (0.2, 0.2, 0.4, 0.4),
                        },
                    ],
                    obs_polygons: Vec::new(),
                    pins: Vec::new(),
                },
                LefMacro {
                    name: "EMPTY".to_string(),
                    class: None,
                    size: None,
                    origin: (0.0, 0.0),
                    site: None,
                    obs: Vec::new(),
                    obs_polygons: Vec::new(),
                    pins: Vec::new(),
                },
            ],
            skipped: Vec::new(),
        };
        let text = write_lef(&library).unwrap();
        assert_eq!(parse_lef(&text).unwrap(), library);
    }

    #[test]
    fn hand_built_def_model_write_parse_round_trip() {
        let routing_point = |layer: &str, point: (i64, i64), via: Option<&str>| DefRoutePoint {
            layer: layer.to_string(),
            point,
            via: via.map(str::to_string),
        };
        let design = DefDesign {
            design: "top2".to_string(),
            dbu_per_micron: 2000,
            die_area: Rect {
                min_x: -100,
                min_y: -200,
                max_x: 10000,
                max_y: 20000,
            },
            components: vec![
                DefComponent {
                    name: "U1".to_string(),
                    macro_name: "INVX1".to_string(),
                    origin: (-1000, 2000),
                    orientation: Transform::R90,
                },
                DefComponent {
                    name: "U2".to_string(),
                    macro_name: "BUFX2".to_string(),
                    origin: (3000, 2000),
                    orientation: Transform::MXR90,
                },
                DefComponent {
                    name: "U3".to_string(),
                    macro_name: "INVX1".to_string(),
                    origin: (0, 0),
                    orientation: Transform::R0,
                },
            ],
            nets: vec![
                DefNet {
                    name: "n1".to_string(),
                    connections: vec![
                        DefConnection {
                            component: "U1".to_string(),
                            pin: "A".to_string(),
                        },
                        DefConnection {
                            component: "U2".to_string(),
                            pin: "Y".to_string(),
                        },
                    ],
                    routing: vec![
                        routing_point("metal1", (0, 0), None),
                        routing_point("metal1", (100, 0), Some("VIA12")),
                        routing_point("metal1", (100, 100), Some("VIA12")),
                        routing_point("metal2", (100, 100), None),
                        routing_point("metal2", (200, 100), Some("VIA23")),
                        routing_point("metal1", (200, 200), None),
                        routing_point("metal1", (300, 200), None),
                        routing_point("metal2", (300, 200), Some("VIA23")),
                    ],
                },
                DefNet {
                    name: "n2".to_string(),
                    connections: vec![DefConnection {
                        component: "PIN".to_string(),
                        pin: "a".to_string(),
                    }],
                    routing: Vec::new(),
                },
                DefNet {
                    name: "n3".to_string(),
                    connections: Vec::new(),
                    routing: vec![routing_point("metal1", (5, 5), Some("VIA12"))],
                },
            ],
        };
        let text = write_def(&design).unwrap();
        assert_eq!(parse_def(&text).unwrap(), design);
    }

    #[test]
    fn lef_f64_formatting_round_trips_bit_exact() {
        assert_eq!(format_write_f64(0.2, "test").unwrap(), "0.2");
        assert_eq!(format_write_f64(1.0, "test").unwrap(), "1.0");
        let values: [f64; 15] = [
            0.0,
            -0.0,
            0.1,
            0.2,
            1.0,
            -2.5,
            1e-7,
            1e20,
            1e300,
            5e-324,
            0.30000000000000004,
            123456.7890123,
            2.2250738585072014e-308,
            1.7976931348623157e308,
            -1.5e-10,
        ];
        for value in values {
            let formatted = format_write_f64(value, "test").unwrap();
            let reparsed: f64 = formatted.parse().unwrap();
            assert_eq!(
                reparsed.to_bits(),
                value.to_bits(),
                "{value} via {formatted}"
            );

            let library = LefLibrary {
                version: None,
                busbitchars: "[]".to_string(),
                dividerchar: "/".to_string(),
                dbu_per_micron: DEFAULT_DBU_PER_MICRON,
                layers: vec![LefLayer {
                    name: "m".to_string(),
                    layer_type: LefLayerType::Routing,
                    width: None,
                    spacing: None,
                    pitch: None,
                    direction: None,
                    resistance_rpersq: None,
                    capacitance_cpersqdist: None,
                    min_width: None,
                    spacing_table: None,
                    min_enclosed_area: None,
                    enclosure_below: None,
                    enclosure_above: None,
                }],
                vias: Vec::new(),
                viarules: Vec::new(),
                macros: vec![LefMacro {
                    name: "M1".to_string(),
                    class: None,
                    size: None,
                    origin: (value, value),
                    site: None,
                    obs: Vec::new(),
                    obs_polygons: Vec::new(),
                    pins: Vec::new(),
                }],
                skipped: Vec::new(),
            };
            let parsed = parse_lef(&write_lef(&library).unwrap()).unwrap();
            assert_eq!(parsed.macros[0].origin.0.to_bits(), value.to_bits());
            assert_eq!(parsed.macros[0].origin.1.to_bits(), value.to_bits());
        }
    }

    #[test]
    fn write_def_maps_all_eight_orientations() {
        // `Transform` has exactly these eight variants, so there is no
        // constructible unsupported orientation; the writer's error arm is
        // defensive for a future variant. Every variant must invert here.
        let cases: [(Transform, &str); 8] = [
            (Transform::R0, "N"),
            (Transform::R90, "W"),
            (Transform::R180, "S"),
            (Transform::R270, "E"),
            (Transform::MY, "FN"),
            (Transform::MX, "FS"),
            (Transform::MXR90, "FW"),
            (Transform::MYR90, "FE"),
        ];
        let design = DefDesign {
            design: "orienttop".to_string(),
            dbu_per_micron: 1000,
            die_area: Rect {
                min_x: 0,
                min_y: 0,
                max_x: 0,
                max_y: 0,
            },
            components: cases
                .iter()
                .enumerate()
                .map(|(index, (transform, _))| DefComponent {
                    name: format!("U{index}"),
                    macro_name: "INVX1".to_string(),
                    origin: (index as i64 * 1000, 0),
                    orientation: *transform,
                })
                .collect(),
            nets: Vec::new(),
        };
        let text = write_def(&design).unwrap();
        for (_, code) in cases {
            assert!(text.contains(&format!(") {code} ;")), "{code} in {text}");
        }
        assert_eq!(parse_def(&text).unwrap(), design);
    }

    #[test]
    fn writers_reject_whitespace_and_control_names() {
        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.layers[0].name = "bad name".to_string();
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("LEF layer name"), "{error}");
        assert!(error.contains("bad name"), "{error}");
        assert!(error.contains("whitespace"), "{error}");

        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.layers[0].name = "bad\u{7}name".to_string();
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("control"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.components[0].name = "bad component".to_string();
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("DEF component name"), "{error}");
        assert!(error.contains("bad component"), "{error}");
        assert!(error.contains("whitespace"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.design = "bad design".to_string();
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("DEF design name"), "{error}");
        assert!(error.contains("whitespace"), "{error}");
    }

    #[test]
    fn writers_reject_unreparseable_values() {
        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.layers[0].width = Some(-1.0);
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("WIDTH of LEF layer 'metal1'"), "{error}");
        assert!(error.contains("non-negative"), "{error}");

        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.macros[0].origin = (f64::NAN, 0.0);
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("ORIGIN of LEF MACRO 'INVX1'"), "{error}");
        assert!(error.contains("not finite"), "{error}");

        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.dbu_per_micron = 0;
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("dbu_per_micron must be positive"), "{error}");

        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        lef.vias[0].rects[0].layer = "ghost".to_string();
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("unknown layer 'ghost'"), "{error}");
        assert!(error.contains("VIA 'VIA12'"), "{error}");

        let mut lef = parse_lef(LEF_SAMPLE).unwrap();
        let duplicate = lef.layers[0].clone();
        lef.layers.push(duplicate);
        let error = write_lef(&lef).unwrap_err().to_string();
        assert!(error.contains("duplicate LEF layer 'metal1'"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.dbu_per_micron = 0;
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("dbu_per_micron"), "{error}");
        assert!(error.contains("must be positive"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.nets[0].routing[0].layer = "NEW".to_string();
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("routing layer in DEF net 'n1'"), "{error}");
        assert!(error.contains("reserved DEF routing token"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.nets[0].routing[2].via = Some("*".to_string());
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("routing via in DEF net 'n1'"), "{error}");
        assert!(error.contains("reserved DEF routing token"), "{error}");

        let mut def = parse_def(DEF_SAMPLE).unwrap();
        def.die_area = Rect {
            min_x: 10,
            min_y: 0,
            max_x: 0,
            max_y: 10,
        };
        let error = write_def(&def).unwrap_err().to_string();
        assert!(error.contains("invalid DEF die area"), "{error}");
    }

    /// Technology fixture for `merge_tech`: structure only (layers/vias),
    /// DBU 2000 declared, one censused singleton.
    const MERGE_TECH_LEF: &str = r#"VERSION 5.8 ;
MANUFACTURINGGRID 0.005 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal2
LAYER via_cut
  TYPE CUT ;
END via_cut
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via_cut ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
END LIBRARY
"#;

    /// Macro fixture for `merge_tech`: declares no structure for the layers
    /// its geometry uses (metal1/metal2 come from the tech file), declares
    /// one layer/via of its own, and carries one censused statement
    /// (`SYMMETRY`). No `UNITS`, so its DBU is the parser default.
    const MERGE_MACRO_LEF: &str = r#"VERSION 5.8 ;
LAYER extra
  TYPE ROUTING ;
END extra
VIA VIA_EXTRA
  LAYER extra ;
  RECT 0.0 0.0 1.0 1.0 ;
  LAYER metal1 ;
  RECT 0.0 0.0 1.0 1.0 ;
END VIA_EXTRA
MACRO CELL1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  SYMMETRY X Y ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
    LAYER extra ;
    RECT 0.10 0.40 0.90 0.60 ;
  END
  PIN P1
    PORT
      LAYER metal2 ;
      RECT 0.10 0.70 0.90 0.90 ;
    END
  END P1
END CELL1
END LIBRARY
"#;

    #[test]
    fn merge_tech_orders_union_and_concatenates_census_tech_first() {
        // Strict parse refuses the macro file at its first undeclared
        // layer; the deferred-validation parse is what merge consumes.
        let strict_error = parse_lef(MERGE_MACRO_LEF).unwrap_err().to_string();
        assert!(
            strict_error.contains("unknown layer 'metal1'"),
            "{strict_error}"
        );
        let macro_library = LefLibrary::parse_without_layer_validation(MERGE_MACRO_LEF).unwrap();
        let unmerged_error = write_lef(&macro_library).unwrap_err().to_string();
        assert!(
            unmerged_error.contains("unknown layer 'metal1'"),
            "{unmerged_error}"
        );
        assert_eq!(
            parse_lef_without_layer_validation(MERGE_MACRO_LEF).unwrap(),
            macro_library
        );

        let tech_library = parse_lef(MERGE_TECH_LEF).unwrap();
        let merged = macro_library.merge_tech(tech_library).unwrap();

        // Layers/vias: technology first (file order), then the macro
        // file's own declarations; macros are the macro file's.
        let layer_names: Vec<&str> = merged
            .layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        assert_eq!(layer_names, ["metal1", "metal2", "via_cut", "extra"]);
        let via_names: Vec<&str> = merged.vias.iter().map(|via| via.name.as_str()).collect();
        assert_eq!(via_names, ["VIA12", "VIA_EXTRA"]);
        let macro_names: Vec<&str> = merged.macros.iter().map(|mac| mac.name.as_str()).collect();
        assert_eq!(macro_names, ["CELL1"]);
        // Only the tech file declared DATABASE, so it wins over the
        // macro file's parser-default (undeclared) value.
        assert_eq!(merged.dbu_per_micron, 2000);
        assert_eq!(merged.version.as_deref(), Some("5.8"));
        // Census: technology entries first, then macro entries.
        assert_eq!(merged.skipped, ["MANUFACTURINGGRID", "SYMMETRY"]);
        // Post-merge the writer validation passes and the canonical bytes
        // re-parse to the merged model.
        let text = write_lef(&merged).unwrap();
        assert_eq!(parse_lef(&text).unwrap(), merged);
    }

    #[test]
    fn merge_tech_still_unknown_layer_is_caught_by_the_writer() {
        // A tech file that does not declare metal2: the merge itself is
        // structurally fine, and `write_lef` (the store save path) refuses
        // the still-unknown PIN layer by name.
        let tech_without_metal2 = r#"LAYER metal1
  TYPE ROUTING ;
END metal1
LAYER via_cut
  TYPE CUT ;
END via_cut
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via_cut ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
END LIBRARY
"#;
        let macro_library = LefLibrary::parse_without_layer_validation(MERGE_MACRO_LEF).unwrap();
        let merged = macro_library
            .merge_tech(parse_lef(tech_without_metal2).unwrap())
            .unwrap();
        let error = write_lef(&merged).unwrap_err().to_string();
        assert!(error.contains("unknown layer 'metal2'"), "{error}");
        assert!(error.contains("PIN 'P1'"), "{error}");
    }

    #[test]
    fn merge_tech_refuses_duplicate_layer_and_via_names() {
        let tech = || parse_lef(MERGE_TECH_LEF).unwrap();
        // Duplicate layer name across the two files.
        let macro_duplicate_layer = r#"LAYER metal1
  TYPE ROUTING ;
END metal1
MACRO CELL1
  SIZE 1.0 BY 1.0 ;
END CELL1
END LIBRARY
"#;
        let error = LefLibrary::parse_without_layer_validation(macro_duplicate_layer)
            .unwrap()
            .merge_tech(tech())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "duplicate layer 'metal1' declared in both technology and macro libraries"
            ),
            "{error}"
        );
        // Duplicate via name across the two files.
        let macro_duplicate_via = r#"LAYER extra
  TYPE ROUTING ;
END extra
VIA VIA12
  LAYER extra ;
  RECT 0.0 0.0 1.0 1.0 ;
END VIA12
MACRO CELL1
  SIZE 1.0 BY 1.0 ;
END CELL1
END LIBRARY
"#;
        let error = LefLibrary::parse_without_layer_validation(macro_duplicate_via)
            .unwrap()
            .merge_tech(tech())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("duplicate via 'VIA12' declared in both technology and macro libraries"),
            "{error}"
        );
    }

    #[test]
    fn merge_tech_refuses_conflicting_dbu_and_tech_macros() {
        // Both sides declare DATABASE MICRONS and disagree: named refusal.
        let macro_500 = r#"UNITS
  DATABASE MICRONS 500 ;
END UNITS
MACRO CELL1
  SIZE 1.0 BY 1.0 ;
END CELL1
END LIBRARY
"#;
        let error = LefLibrary::parse_without_layer_validation(macro_500)
            .unwrap()
            .merge_tech(parse_lef(MERGE_TECH_LEF).unwrap())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("conflicting DATABASE MICRONS values"),
            "{error}"
        );
        assert!(error.contains("macro declares 500"), "{error}");
        assert!(error.contains("technology declares 2000"), "{error}");

        // Only the macro side declares: its value wins over the tech
        // file's parser-default (undeclared) value.
        let macro_only = LefLibrary::parse_without_layer_validation(macro_500)
            .unwrap()
            .merge_tech(parse_lef("LAYER t1\n  TYPE ROUTING ;\nEND t1\n").unwrap())
            .unwrap();
        assert_eq!(macro_only.dbu_per_micron, 500);

        // A technology library declaring macros is refused by name (the
        // merge is layers/vias from tech, macros from the base library).
        let tech_with_macro = r#"LAYER t1
  TYPE ROUTING ;
END t1
MACRO TCELL
  SIZE 1.0 BY 1.0 ;
END TCELL
END LIBRARY
"#;
        let error = LefLibrary::parse_without_layer_validation(macro_500)
            .unwrap()
            .merge_tech(parse_lef(tech_with_macro).unwrap())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("technology library declares macro 'TCELL'"),
            "{error}"
        );
    }
}
