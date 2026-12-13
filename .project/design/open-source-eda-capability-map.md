# Open-Source EDA Capability Map

Status: research map for the P1 "Virtuoso-level" bar. Date: 2026-12-08. No code changes accompany this document.
Scope: free and open-source EDA only, mapped onto ICStudio. ICStudio claims are from `.project/capabilities.json` and `.project/truth.json`.

## 1. Method and vocabulary

- Surveyed the Wikipedia "List of free and open-source EDA software" (fetched 2026-12-08) plus the cited projects' public repositories and documentation.
- Licences were read from each project's own LICENSE/COPYING where fetched (see Sources); entries marked `*` come from the Wikipedia table or another public project page rather than a fetched LICENSE file.
- **Inspiration (I):** study behaviour and public documentation - and source only when the licence is permissive - then re-implement clean-room.
- **Oracle (O):** run the tool as a black-box differential reference; never treat its output as truth without triangulation (constitution §15.3).
- **Dependency (D):** link, embed, or redistribute only when the licence is compatible with ICStudio's MIT end product (§5.3, §7).

## 2. ICStudio baseline

`truth.json` reports 82.0/100 with M0-M6 accepted (M6 carries the ADR-0004 deviation) and M7-M8 not started. `AGENTS.md` still describes the earlier post-pivot reset and is stale relative to this ledger.

| Present (accepted) | Missing / planned |
|---|---|
| Project/cell/view DB, revisioned transactions, MCP read/mutate/jobs | OASIS I/O (CAP-IO-OASIS, M3) |
| Schematic editing (CAP-SCH-EDIT) | Symbol editor; general object-model edits |
| Hierarchical layout edit, GDSII round trip, exact integer geometry | Production R-tree / hierarchical layout index |
| SPICE op/DC/AC/transient/noise, FastSPICE partitioning, RF S-parameters | Full BSIM4/CMG, Verilog-A (CAP-VERILOGA), PSS/HB |
| DRC/LVS/RC-PEX, bounded reference decks | ERC/antenna (CAP-ERC), field PEX, 3D EM, EMIR, thermal |
| PDK metadata and structural device packages | PCell execution, rule decks, compact-model evaluation |
| Waveform math and view, exact result store | VCD/FST import, streaming/compression |
| 2.5D planar EM prototype (CAP-EM-PLANAR) | Photonics, 3D EM, thermal, reliability, optimization |
| Experiment orchestration (CAP-EXP) | Qualified open-PDK flow (CAP-FLOW-OPENPDK, M8) |

Discrepancy to resolve: `truth.json` M6 evidence claims parity checks for thermal, photonics, and 3D EM, while `capabilities.json` marks CAP-THERMAL, CAP-PHOTONICS and CAP-EM-3D `planned`, and `truth.json`'s own risk list says they are not implemented. This map treats them as P2 until a checkpoint resolves that.

## 3. Capability map

`has` = ICStudio capability id; `gap` = concrete missing capability; `I/O/D` = inspiration/oracle/dependency; `P0` core custom-IC loop, `P1` professional workbench, `P2` later.

### 3.1 Schematic capture

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| Xschem | GPL-2.0+ | VLSI schematic capture, symbols, SPICE/Verilog/VHDL netlisting | CAP-SCH-EDIT; no symbol editor | Symbol editor, PDK symbol libraries, parameterized instances | I | P0 |
| gEDA/gaf (gschem) | GPL-2.0+* | Schematic capture, attributes, netlisting | CAP-SCH-EDIT | ERC rule model; attribute conventions | I | P1 |
| Electric | GPL-3.0+* | Unified schematic/layout, DRC/LVS, simulation | unified project model | Schematic-layout consistency and extraction ideas | I | P1 |

### 3.2 Layout, PCells, and physical design

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| KLayout | GPL-3.0 | Layout editor, PCells, DRC/LVS, netlist browser | CAP-LAY-EDIT, CAP-IO-GDS, bounded CAP-DRC/CAP-LVS | PCell API, full rule decks, OASIS, hierarchy index | O/I | P0 |
| Magic | BSD-style | Layout, extraction, DRC, interactive router | CAP-LAY-EDIT, CAP-LVS, CAP-PEX-RC | Interactive router; ext2spice; full tech decks | O/I | P0 |
| Netgen | GPL-1.0 | LVS netlist comparison | CAP-LVS (graph matching) | Independent LVS oracle on PDK netlists | O | P1 |
| ALIGN | Apache-2.0 | Analog layout automation | no analog place/route | Analog placement/routing flow | I | P1 |
| BAG | BSD-3-Clause | Analog generator framework | CAP-EXP (experiments only) | Generator/PCell architecture | I | P1 |
| gdsfactory | MIT | Parametric layout, photonics, PDK packaging | no PCell execution | PCell/component/decorator model | I/D | P1 |
| gdstk | BSL-1.0 | GDSII/OASIS geometry library | GDSII in-house; no OASIS | OASIS read/write reference and oracle | O/I | P1 |
| kfactory | MIT | KLayout-based PCells and routing | no PCell execution | PCell + routing API design | I | P1 |
| Laygo2 | BSD-3-Clause | Template-based analog layout | no place/route | Placement/template model | I | P2 |
| MAGICAL | BSD-3-Clause | AMS layout automation | no place/route | AMS placement/routing | I | P2 |
| PHIDL | MIT | Parametric GDS device layout | no device/port abstraction | Port/device abstraction for photonics | I | P2 |
| OpenROAD | BSD-3-Clause | Digital P&R, routing, STA | no digital P&R | Floorplan/CTS/route/STA for AMS blocks | O/I | P2 |
| OpenLane | Apache-2.0* | RTL-to-GDS flow | no RTL flow | Flow orchestration; digital reference flow | O | P2 |
| OpenRAM | BSD-3-Clause | SRAM/memory compiler | none | Memory macro generation | I | P2 |

### 3.3 Analog simulation and device models

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| ngspice | Modified BSD (mixed: LGPL-2, MIT, MPL-2 files) | SPICE3f5/XSPICE/CIDER, `.meas`, OSDI | CAP-SIM-OP/DC/AC/TRAN/NOISE | Model breadth, convergence, sparse solver, Verilog-A | O | P0 |
| Xyce | GPL-3.0 | Parallel SPICE, PSS/HB, device models | native SPICE + optional Xyce adapter | Large-circuit scaling, PSS/HB, model breadth | O | P0 |
| OpenVAF | GPL-3.0 | Verilog-A compiler to OSDI | CAP-VERILOGA planned | Verilog-A front-end; GPL means external process only | O | P0 |
| BSIM4 / BSIM-CMG | BSD-style (UC Berkeley BSIM agreement) | Compact MOSFET models | CAP-MODELS `Bsim4Subset` (non-conformant) | Full BSIM4/CMG implementation | I/D | P0 |
| ADMS | GPL-2.0* | Verilog-A code generation | none | Verilog-A elaboration approach | I | P1 |
| Qucs-S | GPL-2.0 | Schematic front-end for ngspice/Xyce | schematic + native SPICE | Multi-engine netlist conventions, sweep UI | I/O | P1 |
| gnucap | GPL-3.0* | Event-driven mixed-mode SPICE | CAP-DIGITAL + CAP-AMS bridges | Mixed-mode scheduling ideas | I/O | P2 |

### 3.4 Digital, formal, and STA

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| Icarus Verilog | GPL-2.0+ | Verilog simulation | CAP-DIGITAL (four-state events), no Verilog front-end | Full Verilog/AMS testbench; external oracle | O | P1 |
| Verilator | LGPL-3.0 (or Artistic-2.0*) | Fast Verilog simulation | none | Co-simulation oracle; DPI/VPI boundary | O | P1 |
| Yosys | ISC | Synthesis, formal front-end | none | SVA/formal front-end; possible bundled dependency | D/O | P2 |
| GHDL | GPL-2.0 | VHDL simulation | none | VHDL oracle | O | P2 |
| SymbiYosys (sby) | ISC* | Formal verification flow | none | Property checking for digital blocks | O | P2 |
| OpenSTA | GPL-3.0 | Static timing analysis | none | Timing for digital/AMS blocks | O | P2 |
| OpenTimer | MIT* | Parallel/incremental STA | none | Alternative STA oracle | O | P2 |
| cocotb | BSD-3-Clause* | Python testbenches | none | Testbench automation model | I | P2 |

### 3.5 PDKs and physical verification

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| sky130 PDK | Apache-2.0 | 130 nm open PDK | CAP-PDK-BASE (metadata, structural devices) | Full PDK data: PCells, models, decks | D | P0 |
| open_pdks | Apache-2.0 | PDK install/standardization | none | PDK packaging/versioning model | D/I | P0 |
| Magic/Netgen tech files | BSD-style / GPL-1.0 | Extraction and LVS decks | bounded CAP-PEX-RC/CAP-LVS | PDK-correct extraction oracle | O | P0 |
| gf180mcu PDK | Apache-2.0 | 180 nm open PDK | CAP-PDK-BASE | Second PDK for portability | D | P1 |
| IHP sg13g2 | Apache-2.0 | 130 nm BiCMOS open PDK | CAP-PDK-BASE | BiCMOS/HBT coverage | D | P1 |
| ASAP7 | Apache-2.0 | Predictive 7 nm PDK | none | Digital P&R reference | D | P2 |

### 3.6 Waveforms and results

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| GTKWave | GPL-2.0 | VCD/FST/GHW viewer | CAP-WAVE (scalar vectors, no VCD) | VCD/FST import/export; digital UX | O/I | P1 |
| Xschem graph viewer | GPL-2.0+ | Analog waveform frontend | CAP-WAVE + workbench view | Cursor/measure UX (see open-eda-ui-study.md) | I | P1 |
| ngspice nutmeg/wrdata | Modified BSD | Plot and export formats | exact result store | `.raw`/wrdata compatibility | O | P1 |

### 3.7 Photonics, EM, and thermal

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| Meep | GPL-2.0 | FDTD EM/photonics | CAP-EM-PLANAR (2.5D MoM prototype) | FDTD oracle for photonics/EM | O | P2 |
| openEMS | GPL-3.0 | FDTD EM | CAP-EM-PLANAR | Independent EM oracle | O | P2 |
| Elmer FEM | GPL-2.0 | FEM thermal/EM/multiphysics | CAP-THERMAL planned | Thermal solver oracle | O | P2 |
| KLayout photonics | GPL-3.0 | Photonic layout/verification | CAP-LAY-EDIT | Photonic PCells/verification | O | P2 |

### 3.8 PCB and mixed-signal

| Project | Licence | Capability | ICStudio has | Gap | Role | Pri |
|---|---|---|---|---|---|---|
| KiCad | GPL-3.0 | PCB + schematic + ngspice | none (PCB out of scope) | ERC/library UX; board-level mixed signal | I | P2 |
| LibrePCB | GPL-3.0* | PCB schematic/layout | none | Project/library model | I | P2 |
| Horizon EDA | GPL-3.0 | PCB EDA with pool management | CAP-PROJ-DB | Part/library lifecycle | I | P2 |

## 4. Priority ladder toward the P1 bar

| Rank | Gap | Pri | First move |
|---|---|---|---|
| 1 | PCell execution | P0 | Define a deterministic PCell ABI on top of the CAP-MODELS cache; implement sky130 nmos/pmos/resistor and compare GDS against KLayout |
| 2 | Symbol editor + PDK symbols | P0 | Add a Symbol IR and editor to `icstudio-schematic`; netlist the same inverter as Xschem |
| 3 | PDK pack integration | P0 | Load open_pdks/sky130 layers, devices, models, decks into `icstudio-pdk`; run one cell through DRC/LVS/PEX |
| 4 | Full BSIM4/CMG + Verilog-A | P0 | Port BSD-licensed UC Berkeley model code; validate OSDI models against OpenVAF externally |
| 5 | Sparse solver + adaptive transient | P0 | Replace dense LU with sparse LU and LTE step control; diff-test against ngspice/Xyce |
| 6 | ERC + antenna checks | P0 | Add floating-pin, multi-driver, port-mismatch and antenna-ratio rules to CAP-CONNECT/CAP-DRC |
| 7 | OASIS I/O | P1 | OASIS read/write in `icstudio-project`, round-tripped against gdstk and KLayout |
| 8 | Digital HDL front-end + VCD/FST | P1 | Drive Icarus/Verilator as external co-simulators; import VCD/FST into CAP-WAVE |
| 9 | Analog layout automation + router | P1 | Prototype path routing and device generation; study ALIGN/BAG/Laygo2/MAGICAL/Magic |
| 10 | Qualified open-PDK flow | P1 | Wire schematic -> layout -> DRC/LVS/PEX -> back-annotated sim -> waveform on sky130 in CI |

## 5. Licence notes

- ICStudio ships MIT. MIT, BSD, Apache-2.0, ISC, and BSL-1.0 code can be linked or bundled with attribution and notice obligations (Apache-2.0 also carries a patent grant and NOTICE requirements).
- GPL, LGPL, and MPL tools stay external processes or differential-test oracles unless a legal/architecture review approves otherwise (constitution §5.3). This covers KLayout, Netgen (GPL-1.0), ngspice's LGPL/MPL files, OpenVAF, Xyce, OpenSTA, Icarus, Verilator (LGPL), GTKWave, and most PCB tools.
- PDK data is not automatically "just Apache": ship PDKs as separately versioned external data packs with their own notices, never vendored into the MIT repository.
- ngspice is a mixture (Modified BSD plus LGPL-2, MIT, MPL-2 files). As an oracle this is fine; bundling would require a per-file audit.
- A permissive licence is not a clean-room pass: source may be ported only with attribution and only from permissive projects; GPL projects are studied through documentation and black-box behaviour.

## 6. Clean-room notes

- Only public specs, papers, and OSS with compatible licences. No Cadence, Synopsys, or Siemens binaries, docs behind licence walls, leaked material, or proprietary PDK content (constitution §3).
- Proprietary dialects are out of bounds: Spectre netlists and SKILL/OCEAN. Vendor-originated APIs such as OpenAccess are avoided unless a legal review clears them. Use open formats: SPICE3, Verilog-A LRM, GDSII/OASIS, LEF/DEF, Liberty, VCD/FST, SPEF, SDC.
- Treat every oracle as fallible: disagreement is triangulated with analytical solutions, higher precision, or a third implementation (§15.3).
- Record which tool and version produced each oracle artifact, and keep its licence and provenance with the evidence.

## 7. Sources

- Wikipedia, *List of free and open-source EDA software*, <https://en.wikipedia.org/wiki/List_of_free_and_open-source_EDA_software> (accessed 2026-12-08).
- Licences verified from project repositories: KLayout, Magic, Netgen, OpenROAD, Xyce, OpenSTA, OpenVAF, ALIGN, BAG, Laygo2, MAGICAL, gdsfactory, gdstk, kfactory, PHIDL, openEMS, Meep, Elmer, sky130 PDK, gf180mcu PDK, IHP sg13g2, open_pdks, Xschem, ngspice, Qucs-S, GTKWave, Icarus Verilog, Verilator, Yosys, GHDL, OpenRAM, KiCad, Horizon EDA.
- ICStudio: `.project/capabilities.json`, `.project/truth.json`, `docs/CONSTITUTION.md` §3, §5.3, §7, §15.3, `.project/design/open-eda-ui-study.md`.
