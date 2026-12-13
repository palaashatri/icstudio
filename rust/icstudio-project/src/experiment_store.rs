//! Stored experiment setups: `.icstudio/experiments/<name>.json`.
//!
//! Each setup is the document `{"kind":KIND,"spec":{...}}`, where `spec`
//! uses the MCP tool argument names per kind:
//!
//! - corners: `{schematic, param, values:[strings], measure,
//!   temperatureCelsius?, modelPackage?, supplySource?, supplyVolts?,
//!   devicePackage?, pdkRegistry?, pssPeriod?, pssTimeStep?, pssAutoPeriod?, pssAutoTimeStep?, hbPeriod?, hbHarmonics?, dcSource?, dcStart?, dcStop?, dcStep?, tranStop?, tranStep?, acFreq?, noiseFreq?, pacPeriod?, pacHarmonics?, pacStartFrequency?, pacStopFrequency?, pacPoints?, pacInputSource?, pacAutonomous?, pacSteps?, pxfPeriod?, pxfHarmonics?, pxfInputSources?, pxfStartFrequency?, pxfStopFrequency?, pxfPoints?, pxfAutonomous?, pxfSteps?, pnoisePeriod?, pnoiseHarmonics?, pnoiseFreq?, pnoiseInputSource?, pnoiseConversionSideband?, pnoiseAutonomous?, pnoiseSteps?, persist?}`
//! - montecarlo: `{schematic, measure, seed, samples,
//!   variations:[{parameter, uniform:{low,high}} |
//!   {parameter, normal:{mean,stddev}}], temperatureCelsius?, modelPackage?,
//!   supplySource?, supplyVolts?, devicePackage?, pdkRegistry?,
//!   pssPeriod?, pssTimeStep?, pssAutoPeriod?, pssAutoTimeStep?, hbPeriod?, hbHarmonics?, dcSource?, dcStart?, dcStop?, dcStep?, tranStop?, tranStep?, acFreq?, noiseFreq?, pacPeriod?, pacHarmonics?, pacStartFrequency?, pacStopFrequency?, pacPoints?, pacInputSource?, pacAutonomous?, pacSteps?, pxfPeriod?, pxfHarmonics?, pxfInputSources?, pxfStartFrequency?, pxfStopFrequency?, pxfPoints?, pxfAutonomous?, pxfSteps?, pnoisePeriod?, pnoiseHarmonics?, pnoiseFreq?, pnoiseInputSource?, pnoiseConversionSideband?, pnoiseAutonomous?, pnoiseSteps?, persist?}`
//! - optimize: `{schematic, measure, target,
//!   parameters:[{name,low,high,start?}], maxIterations?, tolerance?,
//!   temperatureCelsius?, modelPackage?, supplySource?, supplyVolts?,
//!   devicePackage?, pdkRegistry?, pssPeriod?, pssTimeStep?, pssAutoPeriod?, pssAutoTimeStep?, hbPeriod?, hbHarmonics?, dcSource?, dcStart?, dcStop?, dcStep?, tranStop?, tranStep?, acFreq?, noiseFreq?, pacPeriod?, pacHarmonics?, pacStartFrequency?, pacStopFrequency?, pacPoints?, pacInputSource?, pacAutonomous?, pacSteps?, pxfPeriod?, pxfHarmonics?, pxfInputSources?, pxfStartFrequency?, pxfStopFrequency?, pxfPoints?, pxfAutonomous?, pxfSteps?, pnoisePeriod?, pnoiseHarmonics?, pnoiseFreq?, pnoiseInputSource?, pnoiseConversionSideband?, pnoiseAutonomous?, pnoiseSteps?, persist?}`
//! - sensitivity: `{schematic, measure, parameters:[names], stepScale?,
//!   temperatureCelsius?, modelPackage?, supplySource?, supplyVolts?,
//!   devicePackage?, pdkRegistry?, pssPeriod?, pssTimeStep?, pssAutoPeriod?, pssAutoTimeStep?, hbPeriod?, hbHarmonics?, dcSource?, dcStart?, dcStop?, dcStep?, tranStop?, tranStep?, acFreq?, noiseFreq?, pacPeriod?, pacHarmonics?, pacStartFrequency?, pacStopFrequency?, pacPoints?, pacInputSource?, pacAutonomous?, pacSteps?, pxfPeriod?, pxfHarmonics?, pxfInputSources?, pxfStartFrequency?, pxfStopFrequency?, pxfPoints?, pxfAutonomous?, pxfSteps?, pnoisePeriod?, pnoiseHarmonics?, pnoiseFreq?, pnoiseInputSource?, pnoiseConversionSideband?, pnoiseAutonomous?, pnoiseSteps?, persist?}`
//! - yield: `{schematic, measure, seed, samples, variations:[...],
//!   spec:{low,high}, temperatureCelsius?, modelPackage?,
//!   supplySource?, supplyVolts?, devicePackage?, pdkRegistry?,
//!   pssPeriod?, pssTimeStep?, pssAutoPeriod?, pssAutoTimeStep?, hbPeriod?, hbHarmonics?, dcSource?, dcStart?, dcStop?, dcStep?, tranStop?, tranStep?, acFreq?, noiseFreq?, pacPeriod?, pacHarmonics?, pacStartFrequency?, pacStopFrequency?, pacPoints?, pacInputSource?, pacAutonomous?, pacSteps?, pxfPeriod?, pxfHarmonics?, pxfInputSources?, pxfStartFrequency?, pxfStopFrequency?, pxfPoints?, pxfAutonomous?, pxfSteps?, pnoisePeriod?, pnoiseHarmonics?, pnoiseFreq?, pnoiseInputSource?, pnoiseConversionSideband?, pnoiseAutonomous?, pnoiseSteps?, persist?}`
//!   (variations in the montecarlo shape)
//!
//! Every kind may carry the optional boolean `persist`: when true, a run
//! stores its result through the direct one-shot arm's `--persist` /
//! `persist:true` semantics (corners/montecarlo/yield: one run per
//! successfully measured corner/sample; optimize: the best point only;
//! sensitivity: the nominal point only) and reports their ids. A
//! wrong-typed `persist` is refused at save (and at read) with the named
//! `'persist' must be a boolean` error rather than stored and silently
//! dropped at run time.
//!
//! A spec of any kind may also carry the optional numeric
//! `temperatureCelsius`: when present it must be a finite JSON number
//! greater than -273.15 degrees Celsius (kelvin > 0 after +273.15, the
//! exclusive bound the spice/CLI/MCP surfaces enforce). A wrong-typed or
//! non-finite value is refused at save (and at read) with
//! `'temperatureCelsius' must be a finite number` (the wording of every
//! other numeric field here); an at/below-absolute-zero value is refused
//! with the CLI synthesis wording `'temperatureCelsius' must be greater
//! than -273.15 degrees Celsius (kelvin > 0), found '<text>'`. An absent
//! key stays valid everywhere (byte-identical legacy specs). The check
//! applies on every kind (corners, montecarlo, optimize, sensitivity,
//! and yield), at the same point in each branch's ordering as the
//! neighbouring `persist` check. The CLI/MCP synthesis still
//! defensively refuses a bad stored value by name (defence in depth,
//! unchanged, for a spec that ever reaches synthesis unvalidated),
//! but in integrated flows the store's save/read refusal above fires
//! first.
//!
//! A spec of any kind may also carry the optional string
//! `modelPackage`: when present it must be a string naming exactly
//! `open_demo_level1` or `open_demo_bsim4`. A wrong-typed value
//! (including a present `null`, boolean, or number) is refused at save
//! (and at read) with `'modelPackage' must be a string` (the wording of
//! [`experiment_string_value`], as for every other string field here);
//! any other string is refused with the spice wording
//! `unknown model package '<name>'; expected 'open_demo_level1' or
//! 'open_demo_bsim4'`, kept verbatim because that shape is also this
//! validator's `unknown kind '<name>'; expected ...` voice, so the same
//! refusal reads identically at the store boundary and at
//! synthesis/handler time. An absent key stays valid everywhere
//! (byte-identical legacy specs). An explicit `open_demo_level1` is
//! accepted and, by surface design, is equivalent to absent in run
//! identity and history descriptors (the surfaces fold the default
//! package in only when it differs). The check applies on every kind
//! (corners, montecarlo, optimize, sensitivity, and yield), at the same
//! point in each branch's ordering as the neighbouring
//! `temperatureCelsius` check: temperature, then `modelPackage`, then
//! `persist`. The accepted names are the exact set in
//! [`EXPERIMENT_MODEL_PACKAGES`], mirroring the two names
//! `icstudio_spice::device_model_package` accepts in its `simulate`
//! module: this crate cannot depend on `icstudio-spice` to ask it
//! directly, because `icstudio-spice` already depends on this crate
//! (adding the reverse edge would create a dependency cycle), so spice
//! remains the authority enforced at synthesis/handler time and this
//! mirror is the store-boundary defence in depth in front of it. The
//! CLI/MCP synthesis likewise still defensively refuses a bad stored
//! value by name, but in integrated flows the store's save/read refusal
//! above fires first.
//!
//! A spec of any kind may also carry the paired optional keys
//! `supplySource` and `supplyVolts`: an explicit named-source DC
//! override, threaded into every measure/persist evaluation by the
//! surfaces as a circuit-level spice supply entry. The two keys must
//! be given together: exactly one present is refused at save (and at
//! read) with `'supplySource' requires 'supplyVolts';
//! supplySource and supplyVolts must be given together` (or the mirrored
//! wording naming `supplyVolts` first); that presence pairing is
//! checked before either value, mirroring the `variations`
//! exactly-one check. When both are present, `supplySource` must be a
//! non-empty string (a wrong-typed value is `'supplySource' must be a
//! string`, the wording of [`experiment_string_value`]; `""` is
//! `'supplySource' must be a non-empty string`) and `supplyVolts` must
//! be a finite number of any sign, including 0 and negatives (otherwise
//! `'supplyVolts' must be a finite number`, the wording of
//! [`experiment_number_value`]). Both absent stays valid everywhere
//! (byte-identical legacy specs). The check applies on every kind
//! (corners, montecarlo, optimize, sensitivity, and yield), at the
//! same point in each branch's ordering after `modelPackage` and
//! before `persist`: temperature, then `modelPackage`, then supply,
//! then `persist`.
//!
//! A spec of any kind may also carry the optional string
//! `devicePackage`, together with the optional string `pdkRegistry`:
//! the structural DevicePackage selection mirroring `simulate`'s
//! `--device-package`/`--pdk-registry` (CLI) and
//! `devicePackage`/`pdkRegistry` (MCP) arguments. `devicePackage`
//! alone names a built-in scaffold (`sky130_style`/`gf180_style`);
//! together with `pdkRegistry` it names a pack in that registry.
//! `pdkRegistry` without `devicePackage` is refused at save (and at
//! read) with `'pdkRegistry' requires 'devicePackage'`; that presence
//! pairing is checked before either value. When present,
//! `devicePackage` must be a non-empty string (a wrong-typed value is
//! `'devicePackage' must be a string`, the wording of
//! [`experiment_string_value`]; `""` is
//! `'devicePackage' must be a non-empty string`) and `pdkRegistry`
//! must likewise be a non-empty string. Both absent stays valid
//! everywhere (byte-identical legacy specs, run with the default
//! scaffold). The check applies on every kind (corners, montecarlo,
//! optimize, sensitivity, and yield), at the same point in each
//! branch's ordering after the supply pair and before `persist`:
//! temperature, then `modelPackage`, then supply, then
//! device-package pair, then the PSS pair, then the autonomous PSS pair, then the HB pair, then the DC quad, then the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`. The store
//! checks only the non-empty-string shape and the pairing: whether the
//! name is a
//! known scaffold or a registered pack is the surfaces' business at
//! synthesis/handler time, exactly as `simulate` resolves it there.
//!
//! A spec of any kind may also carry the paired optional keys
//! `pssPeriod` and `pssTimeStep`: a periodic-steady-state (PSS) period
//! and integration step in seconds, threaded into every measure
//! evaluation by the surfaces as a driven shooting PSS run whose
//! measure value is the measure node's trace value at the end of the
//! period. The two keys must be given together: exactly one present
//! is refused at save (and at read) with `'pssPeriod' requires
//! 'pssTimeStep'; pssPeriod and pssTimeStep must be given together`
//! (or the mirrored wording naming `pssTimeStep` first); that presence
//! pairing is checked before either value, mirroring the supply
//! pairing. When both are present, each must be a finite number
//! (otherwise `'pssPeriod' must be a finite number` /
//! `'pssTimeStep' must be a finite number`, the wording of
//! [`experiment_number_value`] -- a present `null`, boolean, or string
//! is wrong-typed, and a number text such as `1e999` is non-finite)
//! and positive (otherwise `'pssPeriod' must be positive, found
//! '<text>'`, naming the stored number text). Both absent stays valid
//! everywhere (byte-identical legacy specs). The check applies on
//! every kind (corners, montecarlo, optimize, sensitivity, and
//! yield), at the same point in each branch's ordering after the
//! device-package pair and before `persist`: temperature, then
//! `modelPackage`, then supply, then device-package pair, then the
//! PSS pair, then the autonomous PSS pair, then the HB pair, then the DC quad, then the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`.
//!
//! A spec of any kind may also carry the paired optional keys
//! `pssAutoPeriod` and `pssAutoTimeStep`: an autonomous (solved-period)
//! periodic-steady-state initial period guess and integration step in
//! seconds, threaded into every measure evaluation by the surfaces as
//! an autonomous shooting PSS run whose measure value is the measure
//! node's trace value at the end of the solved period. The two keys
//! must be given together, with the same pairing-before-values
//! wordings as the driven pair naming the autonomous keys
//! (`'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and
//! pssAutoTimeStep must be given together`, or the mirrored wording),
//! and when both are present each must be a finite, positive number
//! (`'<key>' must be a finite number` / `'<key>' must be positive,
//! found '<text>'`). The autonomous pair is mutually exclusive with
//! the driven pair: after the driven pair above has been validated,
//! a spec carrying a valid driven pair together with any autonomous
//! key is refused at save (and at read) with
//! `'pssPeriod'/'pssAutoPeriod' are mutually exclusive;
//! pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not
//! be given together`, before the autonomous pair's own pairing or
//! values are examined and before `persist`. Both pairs absent stays
//! valid everywhere (byte-identical legacy specs). The check applies
//! on every kind (corners, montecarlo, optimize, sensitivity, and
//! yield), at the same point in each branch's ordering after the
//! driven PSS pair and before `persist`: temperature, then
//! `modelPackage`, then supply, then device-package pair, then the
//! driven PSS pair, then the autonomous PSS pair, then the HB pair, then the DC quad, then the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`.
//!
//! A spec of any kind may also carry the paired optional keys
//! `hbPeriod` and `hbHarmonics`: a harmonic-balance (HB) stimulus
//! period in seconds and retained harmonic count, threaded into every
//! measure evaluation by the surfaces as a harmonic-balance run whose
//! measure value is the measure node's trace value at the end of the
//! period. The two keys must be given together, with the same
//! pairing-before-values wordings as the PSS pairs naming the HB keys
//! (`'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must
//! be given together`, or the mirrored wording naming `hbHarmonics`
//! first); that presence pairing is checked before either HB value.
//! When both are present, `hbPeriod` must be a finite, positive number
//! (`'hbPeriod' must be a finite number` / `'hbPeriod' must be
//! positive, found '<text>'`) and `hbHarmonics` must be an integer in
//! `1..=10` (the [`experiment_integer_value`] mechanism of
//! `seed`/`samples`/`maxIterations`: a present string, `null`,
//! boolean, non-finite number text such as `1e999`, or non-integer
//! number is `'hbHarmonics' must be an unsigned 64-bit integer`; an
//! integral value outside the range is `'hbHarmonics' must be between
//! 1 and 10, found '<text>'`). The HB pair is mutually exclusive with
//! either PSS pair: after the driven and autonomous pairs above have
//! been validated, a spec carrying any of `pssPeriod`, `pssTimeStep`,
//! `pssAutoPeriod`, or `pssAutoTimeStep` together with any of
//! `hbPeriod` or `hbHarmonics` is refused at save (and at read) with
//! `'pssPeriod'/'hbPeriod' are mutually exclusive; pssPeriod/pssTimeStep
//! and hbPeriod/hbHarmonics must not be given together` (or the
//! autonomous analog naming `pssAutoPeriod`/`pssAutoTimeStep`),
//! before the HB pair's own pairing or values are examined and before
//! `persist`. Both HB keys absent (and both PSS pairs absent) stays
//! valid everywhere (byte-identical legacy specs). The check applies
//! on every kind (corners, montecarlo, optimize, sensitivity, and
//! yield), at the same point in each branch's ordering after the
//! autonomous PSS pair and before `persist`: temperature, then
//! `modelPackage`, then supply, then device-package pair, then the
//! driven PSS pair, then the autonomous PSS pair, then the HB pair,
//! then the DC quad, then the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`.
//!
//! A spec of any kind may also carry the all-or-none optional keys
//! `dcSource`, `dcStart`, `dcStop`, and `dcStep`: a DC sweep of the
//! named independent source from `dcStart` to `dcStop` in `dcStep`
//! increments, threaded into every measure evaluation by the surfaces
//! as a DC-sweep run whose measure value is the measure node's trace
//! value at the final sweep sample. The four keys must be given
//! together: any one present without all four is refused at save (and
//! at read) before any DC value is examined with `'dcSource' requires
//! 'dcStart'; dcSource, dcStart, dcStop and dcStep must be given
//! together` -- naming the first present key and the first missing
//! key in `dcSource`, `dcStart`, `dcStop`, `dcStep` order (a present
//! `null` counts as present for the pairing) -- mirroring the PSS/HB
//! pair wordings. The DC quad is mutually exclusive with either PSS
//! pair and with the HB pair: after the HB pair above has been
//! validated, a spec carrying any DC key together with any of
//! `pssPeriod`/`pssTimeStep` (driven wording first), then any of
//! `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, is refused at save (and at read) with
//! `'pssPeriod'/'dcSource' are mutually exclusive;
//! pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not
//! be given together` (or the autonomous / HB analog naming
//! `pssAutoPeriod`/`pssAutoTimeStep` or `hbPeriod`/`hbHarmonics`),
//! before the DC quad's own pairing or values are examined and before
//! `persist`. When all four keys are present and no mutual exclusion
//! fires, `dcSource` must be a string (`'dcSource' must be a string`)
//! and non-empty (`'dcSource' must be a non-empty string`, the
//! `supplySource` precedent: `is_empty`, no trimming); `dcStart` and
//! `dcStop` must be finite numbers (`'<key>' must be a finite number`);
//! and `dcStep` must be finite and positive (`'dcStep' must be
//! positive, found '<text>'`). The progression and point-count bounds
//! mirror the core DC sweep (`Circuit::dc_sweep_with_accuracy` in
//! `icstudio-spice`): with the positive step this validator requires,
//! `dcStop` must not be less than `dcStart` (the core refuses a step
//! that does not progress from start to stop; equal start/stop is the
//! core's single-point sweep and stays valid here, while the core's
//! descending sweeps with a negative step are excluded by the
//! positive-`dcStep` rule), refused with `'dcStop' must be greater
//! than or equal to 'dcStart' for a positive 'dcStep', found
//! dcStart '<text>' and dcStop '<text>'`; and the sweep point count,
//! counted with the core's accumulation-and-clamp loop, must not
//! exceed the core's 10000-point safety limit, refused with
//! `'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000
//! points, found dcStart '<text>', dcStop '<text>', dcStep '<text>'`.
//! All four DC keys absent stays valid everywhere (byte-identical
//! legacy specs). The check applies on every kind (corners,
//! montecarlo, optimize, sensitivity, and yield), at the same point
//! in each branch's ordering after the HB pair and before `persist`:
//! temperature, then `modelPackage`, then supply, then device-package
//! pair, then the driven PSS pair, then the autonomous PSS pair, then
//! the HB pair, then the DC quad, then the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`. Precedence pinned
//! by the ordering: the driven/autonomous mutual exclusion wins over
//! the PSS/HB mutual exclusion, which wins over the DC mutual
//! exclusion, which wins over the DC pairing, which wins over the DC
//! values, which win over the tran mutual exclusion, which wins over
//! the tran pairing, which wins over the tran values, which win over
//! the AC mutual exclusion, which wins over the `acFreq` value, which
//! wins over the noise mutual exclusion, which wins over the
//! `noiseFreq` value, which wins over the PAC mutual exclusion, the
//! PAC grouping, the PAC values, wins over the PXF mutual
//! exclusion, the PXF grouping, the PXF values, the PNoise mutual
//! exclusion, the PNoise grouping, and the PNoise values, and wins
//! over `persist`.
//!
//! A spec of any kind may also carry the paired optional keys
//! `tranStop` and `tranStep`: a fixed-step transient stop time and
//! step in seconds, threaded into every measure evaluation by the
//! surfaces as a transient run whose measure value is the measure
//! node's trace value at the final sample. The two keys must be given
//! together, with the same pairing-before-values wordings as the PSS
//! pairs naming the tran keys (`'tranStop' requires 'tranStep';
//! tranStop and tranStep must be given together`, or the mirrored
//! wording naming `tranStep` first); that presence pairing is checked
//! before either tran value. The tran pair is mutually exclusive
//! with every prior pair: after the DC quad above has been validated,
//! a spec carrying any tran key together with any of
//! `pssPeriod`/`pssTimeStep` (driven wording first), then any of
//! `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, is refused at save (and at read) with
//! `'pssPeriod'/'tranStop' are mutually exclusive;
//! pssPeriod/pssTimeStep and tranStop/tranStep must not be given
//! together` (or the autonomous / HB / DC analog naming
//! `pssAutoPeriod`/`pssAutoTimeStep`, `hbPeriod`/`hbHarmonics`, or
//! `dcSource`/`dcStart`/`dcStop`/`dcStep`), before the tran pair's
//! own pairing or values are examined and before `persist`. When
//! both keys are present, each must be a finite number (otherwise
//! `'tranStop' must be a finite number` / `'tranStep' must be a
//! finite number`, the wording of [`experiment_number_value`] -- a
//! present `null`, boolean, or string is wrong-typed, and a number
//! text such as `1e999` is non-finite) and positive (otherwise
//! `'tranStop' must be positive, found '<text>'` / `'tranStep' must
//! be positive, found '<text>'`). The step-count bound mirrors the
//! core fixed-step transient (`Circuit::transient_waveforms` in
//! `icstudio-spice`) exactly as a pure function of the two values:
//! the core computes `(tranStop / tranStep).round()` as its step
//! count and refuses a count of 0 or above 10000000 with `transient
//! step count is out of range`; this validator refuses the same two
//! cases with `'tranStop'/'tranStep' transient step count is out of
//! range, found tranStop '<text>', tranStep '<text>'`. No
//! `tranStep <= tranStop` rule is imposed beyond that core count, so
//! equal stop/step stays valid and a step larger than the stop stays
//! valid whenever the ratio still rounds to at least one step (the
//! core's single-step case). Both tran keys absent stays valid
//! everywhere (byte-identical legacy specs). The check applies on
//! every kind (corners, montecarlo, optimize, sensitivity, and
//! yield), at the same point in each branch's ordering after the DC
//! quad and before `persist`: temperature, then `modelPackage`, then
//! supply, then device-package pair, then the driven PSS pair, then
//! the autonomous PSS pair, then the HB pair, then the DC quad, then
//! the tran pair, then the AC frequency, then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`.
//!
//! A spec of any kind may also carry the single optional numeric key
//! `acFreq`: a small-signal AC frequency in hertz, threaded into every
//! measure evaluation by the surfaces as a single-frequency AC run
//! whose measure value is the documented invented-but-precise AC
//! measure definition -- the magnitude `|V(measure_node)|` at that one
//! requested frequency, read from the run's `<node>|mag|` magnitude
//! signal (`icstudio_spice::ac_node_magnitude`). The AC arm of the
//! shared runner is a sweep (`Analysis::Ac` start/stop/points through
//! the `ac_results_with_accuracy` sweep API), so the measure surface
//! builds the single-frequency run `start == stop == acFreq` with one
//! point; a multi-point magnitude trace carries no defined measure
//! value (the helper invents no interpolation or point selection) and
//! is refused by name there. `acFreq` is mutually exclusive with every
//! prior pair: after the tran pair above has been validated, a spec
//! carrying `acFreq` together with any of `pssPeriod`/`pssTimeStep`
//! (driven wording first), then any of
//! `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, then any of `tranStop`/`tranStep`, is refused at
//! save (and at read) with `'pssPeriod'/'acFreq' are mutually
//! exclusive; pssPeriod/pssTimeStep and acFreq must not be given
//! together` (or the autonomous / HB / DC / tran analog naming
//! `pssAutoPeriod`/`pssAutoTimeStep`, `hbPeriod`/`hbHarmonics`,
//! `dcSource`/`dcStart`/`dcStop`/`dcStep`, or `tranStop`/`tranStep`),
//! before the `acFreq` value is examined and before `persist`. When
//! present, `acFreq` must be a finite number (otherwise `'acFreq'
//! must be a finite number`, the wording of
//! [`experiment_number_value`] -- a present `null`, boolean, or string
//! is wrong-typed, and a number text such as `1e999` is non-finite)
//! and positive (otherwise `'acFreq' must be positive, found
//! '<text>'`). Those are the only numeric bounds: they mirror the
//! core AC frequency validation exactly (`Circuit::ac` and
//! `ac_frequencies` in `icstudio-spice` require finite frequencies
//! with `0 < start <= stop`, refused there as `AC frequency must be
//! positive`; there is no frequency cap in the core, so none is
//! imposed here, and the single-frequency run's `start == stop ==
//! acFreq` satisfies the ordering bound by construction). An absent
//! `acFreq` stays valid everywhere (byte-identical legacy specs). The
//! check applies on every kind (corners, montecarlo, optimize,
//! sensitivity, and yield), at the same point in each branch's
//! ordering after the tran pair and before `persist`: temperature,
//! then `modelPackage`, then supply, then device-package pair, then
//! the driven PSS pair, then the autonomous PSS pair, then the HB
//! pair, then the DC quad, then the tran pair, then the AC frequency,
//! then the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`. Precedence pinned by
//! the ordering: every earlier check (including all tran errors)
//! wins over the AC mutual exclusion, which wins over the `acFreq`
//! value, which wins over the noise mutual exclusion, the
//! `noiseFreq` value, the PAC mutual exclusion, the PAC grouping,
//! the PAC values, the PXF mutual exclusion, the PXF grouping, the
//! PXF values, the PNoise mutual exclusion, the PNoise grouping,
//! the PNoise values, and `persist`.
//!
//! A spec of any kind may also carry the single optional numeric key
//! `noiseFreq`: a small-signal noise frequency in hertz, threaded
//! into every measure evaluation by the surfaces as a
//! single-frequency noise run whose measure value is the documented
//! invented-but-precise noise measure definition -- the
//! output-referred noise density at the measure node at that one
//! requested frequency, in V/sqrt(Hz). The core noise analysis
//! stores the output density as a one-sided power spectral density
//! (`S_out(f) = sum_i |Z_i(f)|^2 S_i(f)` in V^2/Hz; the run's
//! `outputDensity` signal carries that PSD with unit `V^2/Hz`), so
//! the measure value is the square root of the stored PSD at that
//! frequency (`icstudio_spice::noise_node_density`), not the stored
//! V^2/Hz value itself and never the input-referred density. The
//! noise arm of the shared runner is a sweep (`Analysis::Noise`
//! start/stop/points through the core noise sweep, with the noise
//! block naming the single output node whose density was computed),
//! so the measure surface builds the single-frequency run
//! `start == stop == noiseFreq` with one point; a multi-point
//! density trace carries no defined measure value (the helper
//! invents no interpolation or point selection) and is refused by
//! name there. `noiseFreq` is mutually exclusive with every prior
//! pair and with `acFreq`: after the AC frequency above has been
//! validated, a spec carrying `noiseFreq` together with any of
//! `pssPeriod`/`pssTimeStep` (driven wording first), then any of
//! `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, then any of `tranStop`/`tranStep`, then
//! `acFreq`, is refused at save (and at read) with
//! `'pssPeriod'/'noiseFreq' are mutually exclusive;
//! pssPeriod/pssTimeStep and noiseFreq must not be given together`
//! (or the autonomous / HB / DC / tran / AC analog naming
//! `pssAutoPeriod`/`pssAutoTimeStep`, `hbPeriod`/`hbHarmonics`,
//! `dcSource`/`dcStart`/`dcStop`/`dcStep`, `tranStop`/`tranStep`, or
//! `'acFreq'/'noiseFreq' are mutually exclusive; acFreq and
//! noiseFreq must not be given together`), before the `noiseFreq`
//! value is examined and before `persist`. When present, `noiseFreq`
//! must be a finite number (otherwise `'noiseFreq' must be a finite
//! number`, the wording of [`experiment_number_value`] -- a present
//! `null`, boolean, or string is wrong-typed, and a number text such
//! as `1e999` is non-finite) and positive (otherwise `'noiseFreq'
//! must be positive, found '<text>'`). Those are the only numeric
//! bounds: they mirror the core noise frequency validation exactly
//! (`Circuit::noise`/`noise_with_parameters` in `icstudio-spice`
//! feed the same `ac_frequencies` as the AC analysis, requiring
//! finite frequencies with `0 < start <= stop` and at least one
//! point; there is no frequency cap in the core, so none is imposed
//! here, and the single-frequency run's `start == stop == noiseFreq`
//! with one point satisfies the ordering and point-count bounds by
//! construction). An absent `noiseFreq` stays valid everywhere
//! (byte-identical legacy specs). The check applies on every kind
//! (corners, montecarlo, optimize, sensitivity, and yield), at the
//! same point in each branch's ordering after the AC frequency and
//! before `persist`: temperature, then `modelPackage`, then supply,
//! then device-package pair, then the driven PSS pair, then the
//! autonomous PSS pair, then the HB pair, then the DC quad, then the
//! tran pair, then the AC frequency, then the noise frequency, then
//! the PAC keys, then the PXF keys, then the PNoise keys, then `persist`. Precedence pinned by the ordering:
//! every earlier check (including all tran and AC errors) wins over
//! the noise mutual exclusion, which wins over the `noiseFreq`
//! value, which wins over the PAC mutual exclusion, the PAC grouping,
//! the PAC values, wins over the PXF mutual exclusion, the PXF
//! grouping, the PXF values, the PNoise mutual exclusion, the
//! PNoise grouping, and the PNoise values, and wins over `persist`.
//!
//! A spec of any kind may also carry the required-together keys
//! `pacPeriod`, `pacHarmonics`, `pacStartFrequency`,
//! `pacStopFrequency`, and `pacPoints`, plus the optional string
//! `pacInputSource` and the optional boolean `pacAutonomous` (after
//! `pacInputSource`, before `pacSteps`): a periodic-AC (PAC) stimulus -- LO period in
//! seconds, retained sideband count, and a log-spaced input-frequency
//! sweep from `pacStartFrequency` to `pacStopFrequency` over
//! `pacPoints` points -- threaded into every measure evaluation by
//! the surfaces as a periodic-AC run about the trajectory
//! selected by the optional `pacSteps` key and the optional
//! `pacAutonomous` key (see below; the stored `pacPeriod` is then
//! the autonomous run's period guess and the solved period is the
//! core's) whose measure value is the documented invented-but-precise PAC measure
//! definition: the `k = 0` sideband magnitude at the measure node at
//! the first input frequency, which is `pacStartFrequency` by the
//! core `ac_frequencies` construction, read from the PAC summary
//! sweep's `<node>|mag|` preview first sample
//! (`icstudio_spice::pac_k0_node_magnitude`). The summary preview is
//! multi-point by design (`k = 0` magnitudes under the summary point
//! cap, with both endpoints always kept, so downsampling can never
//! drop the first sample) and the first sample is defined at every
//! point count, so -- unlike the single-frequency AC/noise measures
//! -- there is no multi-point refusal. The PAC keys are mutually
//! exclusive with every prior measure selection: after the noise
//! frequency above has been validated, a spec carrying any PAC key
//! together with any of `pssPeriod`/`pssTimeStep` (driven wording
//! first), then any of `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, then any of `tranStop`/`tranStep`, then
//! `acFreq`, then `noiseFreq`, is refused at save (and at read) with
//! `'pssPeriod'/'pacPeriod' are mutually exclusive;
//! pssPeriod/pssTimeStep and
//! pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource
//! must not be given together` (or the autonomous / HB / DC / tran /
//! AC / noise analog naming the prior selection against the full PAC
//! key list), before the PAC grouping or any PAC value is examined
//! and before `persist`. The five required keys must be given
//! together: any one present without all five -- and
//! `pacInputSource` alone, which counts as PAC presence, and
//! `pacAutonomous` alone, which likewise counts as PAC presence
//! but does not satisfy the group (mirroring that precedent) -- is
//! refused before any PAC value is examined, naming the first
//! present key and the first missing key in `pacPeriod`,
//! `pacHarmonics`, `pacStartFrequency`, `pacStopFrequency`,
//! `pacPoints`, `pacInputSource`, `pacAutonomous`, `pacSteps`
//! order (a present `null` counts as
//! present for the mutual exclusion and the grouping and is then
//! wrong-typed): `'<present>' requires '<missing>'; pacPeriod,
//! pacHarmonics, pacStartFrequency, pacStopFrequency and pacPoints
//! must be given together`, mirroring the DC quad's voice. When all
//! five keys are present, `pacPeriod` must be a finite number
//! (otherwise `'pacPeriod' must be a finite number`, the wording of
//! [`experiment_number_value`] -- a present `null`, boolean, or
//! string is wrong-typed, and a number text such as `1e999` is
//! non-finite) and positive (otherwise `'pacPeriod' must be
//! positive, found '<text>'`); `pacHarmonics` must be an integer in
//! `1..=10` through [`experiment_integer_value`] (otherwise
//! `'pacHarmonics' must be an unsigned 64-bit integer`, with an
//! integral out-of-range value refused as `'pacHarmonics' must be
//! between 1 and 10, found '<text>'`, the `hbHarmonics` wording);
//! `pacStartFrequency` and `pacStopFrequency` must each be finite
//! and positive (`'<key>' must be a finite number` / `'<key>' must be
//! positive, found '<text>'`); and `pacPoints` must be an integer in
//! `1..=64` through [`experiment_integer_value`] (otherwise
//! `'pacPoints' must be an unsigned 64-bit integer`, with an
//! integral out-of-range value refused as `'pacPoints' must be
//! between 1 and 64, found '<text>'`). The progression bound mirrors
//! the core `ac_frequencies` rule `0 < start <= stop` as a pure
//! function of the two stored frequencies (each already proved
//! finite and positive): `pacStopFrequency` must not be less than
//! `pacStartFrequency`, refused with `'pacStopFrequency' must be
//! greater than or equal to 'pacStartFrequency', found
//! pacStartFrequency '<start text>' and pacStopFrequency '<stop
//! text>'`, in the DC progression voice. The optional sixth key
//! `pacInputSource` must, when present, be a string (otherwise
//! `'pacInputSource' must be a string`); any string -- including `""`
//! and whitespace-only text -- is kept verbatim, and an absent,
//! empty, or whitespace-only source is the core `resolve()` default
//! (the first independent source) at run time, so no non-empty rule
//! is imposed here (contrast `dcSource`). The optional
//! `pacAutonomous` key, after `pacInputSource` and before
//! `pacSteps`, selects the core autonomous-PSS trajectory: the
//! stored `pacPeriod` is its period guess, the measure helpers
//! above are unchanged over the autonomous summaries, and the
//! core's solved-period guard (relative period change
//! `rho >= 0.03`), steps floor `4H + 1`, and work cap are
//! runtime/core bounds deferred to the run (below). When present
//! it must be a JSON boolean (`'<key>' must be a boolean`, the
//! `persist` wording style through [`experiment_bool_value`]);
//! explicit `false` is valid legacy, and absent stays valid
//! everywhere (byte-identical legacy specs and mutual spellings).
//! The DC-crossing rejection
//! IS mirrored here (when `pacAutonomous` is absent or `false`),
//! because it is a pure function of the stored
//! values: the swept input frequencies are the core
//! `ac_frequencies` log-spaced vector over
//! `pacStartFrequency..=pacStopFrequency` at `pacPoints` points
//! (endpoints exact; a single point is the start), reconstructed
//! exactly as the core builds it, and each frequency is refused
//! when it lands on a DC crossing `f_in + k*f0 = 0` for some
//! `|k| <= pacHarmonics` within the core's relative tolerance
//! `1e-9` of the larger of the two compared frequencies
//! (`f0 = 1/pacPeriod`) -- refused with
//! `'pacStartFrequency'/'pacStopFrequency' must not cross DC at a
//! sideband, found pacPeriod '<text>', pacStartFrequency '<text>'
//! and pacStopFrequency '<text>': input frequency <freq:e> Hz
//! crosses DC at sideband k = <k> (f_in + k*f0 = 0 within relative
//! tolerance 1e-9, f0 = <f0:e> Hz, harmonics = <H>)`, after the
//! progression bound -- but SKIPPED when `pacAutonomous` is
//! `true`: a guess-period (`f0 = 1/pacPeriod`) crossing is
//! meaningless once the core solves the period, and the core's
//! `rho >= 0.03` guard at the solved period owns the crossing
//! bound at run time. When `pacAutonomous` is absent or `false`
//! every mirror above is unchanged byte-identical. NOT mirrored (core-at-run, needing the
//! circuit): the graded work cap
//! (`pacPoints * ((2*pacHarmonics + 1) * n)^3 <= 2e9`, needing the
//! circuit unknown count `n` -- as does the shared HB block cap
//! `(2H + 1) * n <= 900`); the core's `PacOptions::validate`
//! enforces that bound at run time, named through the simulate arm
//! channels. `pacAutonomous` being `true` requires `pacSteps`
//! present and positive -- absent or `0` is refused (after the PAC
//! values, before the steps values) with `'pacAutonomous'
//! requires 'pacSteps'; pacAutonomous is true while pacSteps is
//! absent or 0, pacSteps must be present and positive when
//! pacAutonomous is true` -- while the steps floor `4H + 1` is
//! deferred to the core for an autonomous run: this validator
//! range-checks the steps integer/`0..=20000` when present, so
//! `pacAutonomous:true` with `pacSteps:3` at `pacHarmonics:5`
//! passes this validator and the core names the floor at run
//! time (absent/`false` keeps the existing floor mirror). The
//! experiments measure is the existing PAC helper over the
//! autonomous summary when `pacAutonomous` is `true`. All PAC
//! keys (the five, `pacInputSource`, `pacAutonomous`, and
//! `pacSteps`) absent stays
//! valid everywhere (byte-identical legacy specs). The check applies
//! on every kind (corners, montecarlo, optimize, sensitivity, and
//! yield), at the same point in each branch's ordering after the
//! noise frequency and before `persist`: temperature, then
//! `modelPackage`, then supply, then device-package pair, then the
//! driven PSS pair, then the autonomous PSS pair, then the HB pair,
//! then the DC quad, then the tran pair, then the AC frequency, then
//! the noise frequency, then the PAC keys, then the PXF keys, then the PNoise keys, then `persist`.
//! Precedence pinned by the ordering: every earlier check (including
//! all tran, AC, and noise errors -- a `noiseFreq` error wins over a
//! PAC/noise mutual-exclusion refusal) wins over the PAC mutual
//! exclusion, which wins over the PAC grouping, which wins over the
//! PAC values (including the progression bound and, unless
//! `pacAutonomous` is `true`, the DC-crossing bound), which win
//! over the PAC autonomous values, which win over the `pacSteps`
//! values, which win over the PXF mutual exclusion, the PXF
//! grouping, the PXF values, the PNoise mutual exclusion, the
//! PNoise grouping, and the PNoise values, which win over
//! `persist`.
//!
//! A spec of any kind may also carry the required-together keys
//! `pxfPeriod`, `pxfHarmonics`, `pxfInputSources`,
//! `pxfStartFrequency`, `pxfStopFrequency`, and `pxfPoints`, plus
//! the optional boolean `pxfAutonomous` (after `pxfPoints`,
//! before `pxfSteps`): a
//! periodic-transfer-function (PXF) stimulus -- LO period in
//! seconds, retained sideband count, the named probe sources
//! driven in turn, and a log-spaced input-frequency sweep from
//! `pxfStartFrequency` to `pxfStopFrequency` over `pxfPoints`
//! points per probe -- threaded into every measure evaluation by
//! the surfaces as a PXF run about the trajectory selected by
//! the optional `pxfSteps` key and the optional
//! `pxfAutonomous` key (see below; the stored `pxfPeriod` is
//! then the autonomous run's period guess) whose measure
//! value is the documented invented-but-precise PXF definition:
//! the FIRST probe's `k = 0` sideband magnitude at the measure
//! node at the first input frequency, which is
//! `pxfStartFrequency` by the core `ac_frequencies` construction,
//! read from the PXF summary sweep's `<node>|mag|` preview first
//! sample (`icstudio_spice::pxf_first_k0_node_magnitude`). The
//! summary preview is the first probe's `k = 0` preview only (the
//! landed `pxf_k0_summary` contract; the persisted result set
//! carries every probe as `{probe}|<node>|sb{k:+d}|mag|`, which
//! the measure never reads), multi-point by design, and the first
//! sample is defined at every point count, so -- like PAC -- there
//! is no multi-point refusal. The PXF keys are mutually exclusive
//! with every prior measure selection: after the PAC keys above
//! have been validated, a spec carrying any PXF key together with
//! any of `pssPeriod`/`pssTimeStep` (driven wording first), then
//! any of `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, then any of `tranStop`/`tranStep`, then
//! `acFreq`, then `noiseFreq`, then any PAC key, is refused at
//! save (and at read) with `'pssPeriod'/'pxfPeriod' are mutually
//! exclusive; pssPeriod/pssTimeStep and
//! pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints
//! must not be given together` (or the autonomous / HB / DC / tran
//! / AC / noise / PAC analog naming the prior selection against
//! the full PXF key list), before the PXF grouping or any PXF
//! value is examined and before `persist`. The six keys must be
//! given together: any one present without all six -- and
//! `pxfAutonomous` alone, which counts as PXF presence but does
//! not satisfy the group -- is refused
//! before any PXF value is examined, naming the first present key
//! and the first missing key in `pxfPeriod`, `pxfHarmonics`,
//! `pxfInputSources`, `pxfStartFrequency`, `pxfStopFrequency`,
//! `pxfPoints`, `pxfAutonomous`, `pxfSteps` order (a present
//! `null` counts as present for the
//! mutual exclusion and the grouping and is then wrong-typed):
//! `'<present>' requires '<missing>'; pxfPeriod, pxfHarmonics,
//! pxfInputSources, pxfStartFrequency, pxfStopFrequency and
//! pxfPoints must be given together`, mirroring the PAC voice.
//! When all six keys are present, `pxfPeriod` must be a finite
//! number (otherwise `'pxfPeriod' must be a finite number`, the
//! wording of [`experiment_number_value`]) and positive
//! (otherwise `'pxfPeriod' must be positive, found '<text>'`);
//! `pxfHarmonics` must be an integer in `1..=10` through
//! [`experiment_integer_value`] (otherwise `'pxfHarmonics' must be
//! an unsigned 64-bit integer`, with an integral out-of-range
//! value refused as `'pxfHarmonics' must be between 1 and 10,
//! found '<text>'`, the `pacHarmonics` wording);
//! `pxfInputSources` must be a JSON array of strings (otherwise
//! `'pxfInputSources' must be an array`, or, for a non-string
//! element, `'pxfInputSources[<i>]' must be a string` -- the
//! [`experiment_array_value`]/[`experiment_string_value`]
//! mechanism the `values`/`parameters` arrays use) with no blank
//! entry (an element that is empty or whitespace-only is refused
//! as `'pxfInputSources[<i>]' must be a non-blank string` -- the
//! core's `trim().is_empty()` rule exactly), between 1 and 8
//! entries (otherwise `'pxfInputSources' must contain between 1
//! and 8 entries, found '<count>'`), and no duplicate probe
//! (otherwise `'pxfInputSources' contains duplicate probe
//! '<name>' at indices <earlier> and <later>` -- verbatim string
//! equality exactly as the core checks it, no trim-folding and no
//! case folding, so `"VPROBE"` and `"VPROBE "` are distinct here
//! and at run time; the core's check order -- blank, count,
//! duplicates -- is mirrored after the element type check);
//! `pxfStartFrequency` and `pxfStopFrequency` must each be finite
//! and positive (`'<key>' must be a finite number` / `'<key>' must
//! be positive, found '<text>'`); and `pxfPoints` must be an
//! integer in `1..=64` through [`experiment_integer_value`]
//! (otherwise `'pxfPoints' must be an unsigned 64-bit integer`,
//! with an integral out-of-range value refused as `'pxfPoints'
//! must be between 1 and 64, found '<text>'`). The progression
//! bound mirrors the core `ac_frequencies` rule `0 < start <=
//! stop` as a pure function of the two stored frequencies (each
//! already proved finite and positive): `pxfStopFrequency` must
//! not be less than `pxfStartFrequency`, refused with
//! `'pxfStopFrequency' must be greater than or equal to
//! 'pxfStartFrequency', found pxfStartFrequency '<start text>'
//! and pxfStopFrequency '<stop text>'`, in the PAC progression
//! voice. The optional `pxfAutonomous` key, after `pxfPoints`
//! and before `pxfSteps`, selects the core autonomous-PSS
//! trajectory: the stored `pxfPeriod` is its period guess, the
//! measure helper above is unchanged over the autonomous
//! summaries, and the core's solved-period guard
//! (`rho >= 0.03`), steps floor `4H + 1`, and work cap are
//! runtime/core bounds deferred to the run. When present it must
//! be a JSON boolean (`'<key>' must be a boolean`, the `persist`
//! wording style through [`experiment_bool_value`]); explicit
//! `false` is valid legacy, and absent stays valid everywhere
//! (byte-identical legacy specs and mutual spellings). The
//! DC-crossing rejection IS mirrored here (when `pxfAutonomous`
//! is absent or `false`), because it
//! is a pure function of the stored values:
//! the swept input frequencies are the core `ac_frequencies`
//! log-spaced vector (endpoints exact; a single point is the
//! start), reconstructed exactly as the core builds it, and each
//! frequency landing on `f_in + k*f0 = 0` for some
//! `|k| <= pxfHarmonics` within the core's relative tolerance
//! `1e-9` (`f0 = 1/pxfPeriod`) is refused, after the progression
//! bound, with `'pxfStartFrequency'/'pxfStopFrequency' must not
//! cross DC at a sideband, found pxfPeriod '<text>',
//! pxfStartFrequency '<text>' and pxfStopFrequency '<text>':
//! input frequency <freq:e> Hz crosses DC at sideband k = <k>
//! (f_in + k*f0 = 0 within relative tolerance 1e-9, f0 = <f0:e>
//! Hz, harmonics = <H>)` -- but SKIPPED when `pxfAutonomous` is
//! `true`: a guess-period (`f0 = 1/pxfPeriod`) crossing is
//! meaningless once the core solves the period, and the core's
//! `rho >= 0.03` guard at the solved period owns the crossing
//! bound at run time. When `pxfAutonomous` is absent or `false`
//! every mirror above is unchanged byte-identical. The remaining PXF bounds are NOT
//! mirrored here: the graded TOTAL work cap
//! (`probes * points * ((2H + 1) * n)^3 <= 2e9`, needing the
//! circuit unknown count `n`, as does the shared HB block cap
//! `(2H + 1) * n <= 900`) and the probe-existence check are
//! enforced at run time by the core's `PxfOptions::validate` and
//! bound-circuit resolution, named through the simulate arm
//! channels. `pxfAutonomous` being `true` requires `pxfSteps`
//! present and positive -- absent or `0` is refused (after the
//! PXF values, before the steps values) with `'pxfAutonomous'
//! requires 'pxfSteps'; pxfAutonomous is true while pxfSteps is
//! absent or 0, pxfSteps must be present and positive when
//! pxfAutonomous is true` -- while the steps floor `4H + 1` is
//! deferred to the core for an autonomous run: this validator
//! range-checks the steps integer/`0..=20000` when present, so
//! `pxfAutonomous:true` with `pxfSteps:3` at `pxfHarmonics:5`
//! passes this validator and the core names the floor at run
//! time (absent/`false` keeps the existing floor mirror). The
//! experiments measure is the existing PXF helper over the
//! autonomous summary when `pxfAutonomous` is `true`. All PXF
//! keys (the six, `pxfAutonomous`, and `pxfSteps`) absent stays valid everywhere
//! (byte-identical legacy specs). The check applies on every kind
//! (corners, montecarlo, optimize, sensitivity, and yield), at
//! the same point in each branch's ordering after the PAC keys
//! and before `persist`: temperature, then `modelPackage`, then
//! supply, then device-package pair, then the driven PSS pair,
//! then the autonomous PSS pair, then the HB pair, then the DC
//! quad, then the tran pair, then the AC frequency, then the
//! noise frequency, then the PAC keys, then the PXF keys, then
//! the PNoise keys, then `persist`. Precedence pinned by the
//! ordering: every earlier
//! check (including all tran, AC, noise, and PAC errors -- a PAC
//! error wins over a PXF/PAC mutual-exclusion refusal) wins over
//! the PXF mutual exclusion, which wins over the PXF grouping,
//! which wins over the PXF values (including, unless
//! `pxfAutonomous` is `true`, the DC-crossing bound), which win
//! over the PXF autonomous values, which win over the `pxfSteps`
//! values, which win over the PNoise
//! mutual exclusion, the PNoise grouping, and the PNoise values,
//! and win over `persist`.
//!
//! A spec of any kind may also carry the required-together keys
//! `pnoisePeriod`, `pnoiseHarmonics`, and `pnoiseFreq`: a
//! periodic-noise (PNoise) stimulus -- LO period in seconds,
//! retained sideband count, and a single output frequency in
//! hertz -- threaded into every measure evaluation by the
//! surfaces as a PNoise run about the trajectory selected by
//! the optional `pnoiseSteps` key and the optional boolean
//! `pnoiseAutonomous` key (after the referral pair, before
//! `pnoiseSteps`; see below and the trajectory-steps paragraph;
//! absent/`0` is the HB trajectory, and with `pnoiseAutonomous`
//! the stored `pnoisePeriod` is the autonomous period guess)
//! whose
//! measure value is the documented invented-but-precise PNoise
//! definition: the output-referred periodic noise density
//! `sqrt(PSD)` in V/sqrt(Hz) at the measure node at `pnoiseFreq`,
//! read from the PNoise run summary's single `outputDensity`
//! signal (V^2/Hz, full mode) -- the surface builds the
//! single-frequency run `start == stop == pnoiseFreq` with one
//! point and sets the run's output node to the measure node per
//! evaluation, exactly as the noise surfaces do (the core helper
//! itself is node-agnostic beyond its gate;
//! `icstudio_spice::pnoise_node_density`). A multi-point density
//! trace carries no defined measure value and is refused by name
//! there. The PNoise keys are mutually exclusive with every prior
//! measure selection: after the PXF keys above have been
//! validated, a spec carrying any PNoise key together with any of
//! `pssPeriod`/`pssTimeStep` (driven wording first), then any of
//! `pssAutoPeriod`/`pssAutoTimeStep`, then any of
//! `hbPeriod`/`hbHarmonics`, then any of `dcSource`/`dcStart`/
//! `dcStop`/`dcStep`, then any of `tranStop`/`tranStep`, then
//! `acFreq`, then `noiseFreq`, then any PAC key, then any PXF
//! key, is refused at save (and at read) with
//! `'pssPeriod'/'pnoisePeriod' are mutually exclusive;
//! pssPeriod/pssTimeStep and
//! pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given
//! together` (or the autonomous / HB / DC / tran / AC / noise /
//! PAC / PXF analog naming the prior selection against the full
//! PNoise key list), before the PNoise grouping or any PNoise
//! value is examined and before `persist`. The three keys must
//! be given together: any one present without all three -- and
//! `pnoiseAutonomous` alone, which counts as PNoise presence but
//! does not satisfy the trio (mirroring the referral-alone
//! precedent) -- is
//! refused before any PNoise value is examined, naming the first
//! present key and the first missing key in `pnoisePeriod`,
//! `pnoiseHarmonics`, `pnoiseFreq`, `pnoiseInputSource`,
//! `pnoiseConversionSideband`, `pnoiseAutonomous`, `pnoiseSteps`
//! order (a present `null` counts
//! as present for the mutual exclusion and the grouping and is
//! then wrong-typed): `'<present>' requires '<missing>';
//! pnoisePeriod, pnoiseHarmonics and pnoiseFreq must be given
//! together`, mirroring the PAC/PXF grouping voice. When all
//! three keys are present, `pnoisePeriod` must be a finite number
//! (otherwise `'pnoisePeriod' must be a finite number`, the
//! wording of [`experiment_number_value`]) and positive
//! (otherwise `'pnoisePeriod' must be positive, found '<text>'`);
//! `pnoiseHarmonics` must be an integer in `1..=10` through
//! [`experiment_integer_value`] (otherwise `'pnoiseHarmonics'
//! must be an unsigned 64-bit integer`, with an integral
//! out-of-range value refused as `'pnoiseHarmonics' must be
//! between 1 and 10, found '<text>'`, the `pacHarmonics`
//! wording); and `pnoiseFreq` must be finite and positive
//! (`'pnoiseFreq' must be a finite number` / `'pnoiseFreq' must
//! be positive, found '<text>'`). The optional
//! `pnoiseAutonomous` key, after `pnoiseConversionSideband` and
//! before `pnoiseSteps`, selects the core autonomous-PSS
//! trajectory: the stored `pnoisePeriod` is its period guess,
//! the measure helpers above are unchanged over the autonomous
//! summaries, and the core's solved-period guard
//! (`rho >= 0.03`), steps floor `4H + 1`, and work cap are
//! runtime/core bounds deferred to the run. When present it must
//! be a JSON boolean (`'<key>' must be a boolean`, the `persist`
//! wording style through [`experiment_bool_value`]); explicit
//! `false` is valid legacy, and absent stays valid everywhere
//! (byte-identical legacy specs and mutual spellings). The
//! DC-crossing rejection IS
//! mirrored here (when `pnoiseAutonomous` is absent or `false`)
//! as a pure function of the stored values, as for
//! PXF: the single output frequency is refused when it lands on
//! `f + k*f0 = 0` for some `|k| <= pnoiseHarmonics` within the
//! core's relative tolerance `1e-9` (`f0 = 1/pnoisePeriod`),
//! after the values above, with `'pnoiseFreq' must not cross DC
//! at a sideband, found pnoisePeriod '<text>' and pnoiseFreq
//! '<text>': output frequency <freq:e> Hz crosses DC at sideband
//! k = <k> (f_in + k*f0 = 0 within relative tolerance 1e-9,
//! f0 = <f0:e> Hz, harmonics = <H>)` -- but SKIPPED when
//! `pnoiseAutonomous` is `true`: a guess-period
//! (`f0 = 1/pnoisePeriod`) crossing is meaningless once the core
//! solves the period, and the core's `rho >= 0.03` guard at the
//! solved period owns the crossing bound at run time. There is
//! no progression
//! bound to mirror for a single frequency. The optional referral
//! keys `pnoiseInputSource` and `pnoiseConversionSideband` are
//! add-ons within the PNoise mode group, after `pnoiseFreq` and
//! before `pnoiseSteps`/`persist`: they count as PNoise presence
//! for the mutual exclusions, do not join the required trio (the
//! trio alone stays the valid output-referred mode, byte-identical
//! legacy when no referral key is present), and are validated
//! after the trio values (including the output DC-crossing bound)
//! and before `pnoiseSteps`. `pnoiseInputSource` must be a string
//! and non-blank (`'pnoiseInputSource' must be a string` /
//! `'pnoiseInputSource' must be a non-blank string` -- blank is
//! refused at save because, unlike `pacInputSource`, referral has
//! no core default probe, so the core would name it only at run
//! time); `pnoiseConversionSideband` must be a signed integer in
//! `-10..=10` with `|sideband| <= pnoiseHarmonics` for the same
//! spec (`'pnoiseConversionSideband' must be a signed 64-bit
//! integer` / `... must be between -10 and 10, found '<text>'` /
//! `... must be between -<H> and <H> (|pnoiseConversionSideband|
//! <= pnoiseHarmonics), found '<text>'`), absent the carrier `0`;
//! a nonzero sideband without a source is the named pair refusal
//! (`'pnoiseConversionSideband' requires 'pnoiseInputSource':
//! ...`, mirroring the core pair rule, so explicit `0` without a
//! source stays the carrier referral-off pair). With referral on,
//! the derived input frequency `f_in = pnoiseFreq - κ*f0`
//! (`f0 = 1/pnoisePeriod`) must be finite and positive and clear
//! of every DC crossing on the derived axis, both mirrored
//! exactly from the core `"PNoise conversion"` check at the
//! `1e-9` relative tolerance with the stored `pnoisePeriod`/
//! `pnoiseFreq`/`pnoiseConversionSideband` texts in the refusals
//! (see [`experiment_validate_optional_pnoise_keys`]) -- with
//! the derived-axis DC-crossing bound SKIPPED when
//! `pnoiseAutonomous` is `true` with referral on (the solved
//! `f0`, not the guess `1/pnoisePeriod`, owns it at run time;
//! the derived positivity bound above is unchanged). When
//! `pnoiseAutonomous` is absent or `false` every referral mirror
//! is unchanged byte-identical. With
//! referral on the measure value is instead the input-referred
//! periodic noise density `sqrt(referred PSD)` at the measure
//! node at `pnoiseFreq`, read via
//! `icstudio_spice::pnoise_referred_density` from the summary's
//! single index-aligned `inputReferred` preview sample -- in
//! V/sqrt(Hz) for a voltage-source probe and A/sqrt(Hz) for a
//! current-source probe (the kind comes from the bound circuit;
//! the summary carries only the probe name, and the persisted
//! signal, normative on the derived axis, is never read by
//! experiments). Referral experiments are bound to the HB
//! trajectory by the surfaces in this slice; `pnoiseSteps`
//! remains the separate existing trajectory key, validated last
//! within the group, and this validator (pure values only) does
//! not refuse a referral+`pnoiseSteps` combination. The remaining
//! PNoise bounds are NOT mirrored here (runtime-only in the
//! core): the graded work cap (`points * ((2H + 1) * n)^3 <= 2e9`,
//! doubled with referral on -- the x2 referral multiplier --
//! needing the circuit unknown count `n`, as does the shared HB
//! block cap `(2H + 1) * n <= 900`), the probe-existence check,
//! and the zero-gain refusal are enforced at run time by the
//! core's `PnoiseOptions::validate` and bound-circuit resolution,
//! named through the simulate arm channels. `pnoiseAutonomous`
//! being `true` requires `pnoiseSteps` present and positive --
//! absent or `0` is refused (after the referral values, before
//! the steps values) with `'pnoiseAutonomous' requires
//! 'pnoiseSteps'; pnoiseAutonomous is true while pnoiseSteps is
//! absent or 0, pnoiseSteps must be present and positive when
//! pnoiseAutonomous is true` -- while the steps floor `4H + 1`
//! is deferred to the core for an autonomous run: this validator
//! range-checks the steps integer/`0..=20000` when present, so
//! `pnoiseAutonomous:true` with `pnoiseSteps:3` at
//! `pnoiseHarmonics:5` passes this validator and the core names
//! the floor at run time (absent/`false` keeps the existing
//! floor mirror). The experiments measures are the existing
//! PNoise helpers over the autonomous summary when
//! `pnoiseAutonomous` is `true`. All PNoise keys
//! (trio, referral add-ons, `pnoiseAutonomous`, and
//! `pnoiseSteps`) absent stays valid everywhere
//! (byte-identical legacy specs). The check applies
//! on every kind (corners, montecarlo, optimize, sensitivity,
//! and yield), at the same point in each branch's ordering after
//! the PXF keys and before `persist`: temperature, then
//! `modelPackage`, then supply, then device-package pair, then
//! the driven PSS pair, then the autonomous PSS pair, then the
//! HB pair, then the DC quad, then the tran pair, then the AC
//! frequency, then the noise frequency, then the PAC keys, then
//! the PXF keys, then the PNoise keys, then `persist`.
//! Precedence pinned by the ordering: every earlier check
//! (including all tran, AC, noise, PAC, and PXF errors -- a PXF
//! error wins over a PNoise/PXF mutual-exclusion refusal) wins
//! over the PNoise mutual exclusion, which wins over the PNoise
//! grouping, which wins over the trio PNoise values (including,
//! unless `pnoiseAutonomous` is `true`, the output DC-crossing
//! bound), which win
//! over the referral values (including, unless autonomous, the
//! derived-axis DC-crossing bound), which win over the PNoise
//! autonomous values, which win over `pnoiseSteps` and
//! `persist`.
//!
//! A spec in a PAC, PXF, or PNoise measure mode may also carry
//! that mode's optional trajectory-steps key -- `pacSteps`,
//! `pxfSteps`, or `pnoiseSteps`, each independent and
//! presence-keyed within its mode, after that mode's existing
//! keys (`pacInputSource` then `pacAutonomous`, `pxfPoints` then
//! `pxfAutonomous`, and -- within PNoise, the trio plus the
//! separate referral keys above then `pnoiseAutonomous` --
//! `pnoiseFreq` respectively) and before the next mode and
//! `persist`. Within
//! PNoise the steps key stays last in the group, after the
//! referral and autonomous values; referral experiments are bound to the HB
//! trajectory by the surfaces in this slice (see above), so the
//! steps key's PSS selection is separate from and unchanged by
//! the referral keys.
//! Absent is `0`: the HB trajectory, byte-identical legacy
//! everywhere (stored bytes, and the legacy mutual-exclusion
//! group spellings, are unchanged when neither the steps key nor
//! that mode's autonomous key is present; present add-on keys
//! gain their segments in group order, autonomous before steps).
//! An explicit `0` is semantically identical to absent (the HB
//! trajectory) but is stored verbatim like every other key; this
//! validator only stores keys, so whether a surface folds an
//! explicit `0` into its run descriptor/identity is the surface
//! layer's decision (the recommended descriptor-fragment
//! position is steps right after the mode's last existing key,
//! mirroring this key order). A positive count selects the
//! driven-PSS shooting trajectory at that many steps per period
//! for that mode's run. When present, the key must be an
//! unsigned integer through [`experiment_integer_value`]
//! (otherwise `'<key>' must be an unsigned 64-bit integer`, for a
//! present string, `null`, boolean, non-finite number text such
//! as `1e999`, negative, or non-integer number) in `0..=20000`
//! (otherwise `'<key>' must be between 0 and 20000, found
//! '<text>'`, the harmonics/points range wording), and the
//! floor mirrors the core's `PacTrajectory::validate` in
//! `icstudio-spice`'s `pac` module exactly (the same validation
//! the PNoise trajectory entry runs): `0` is always floor-valid
//! (the HB trajectory), while a positive count must be at least
//! `4*H + 1` for the same spec's mode harmonics `H` (otherwise
//! `'<key>' must be 0 or at least <minimum> (4*<mode harmonics
//! key> + 1), found '<text>'`, using the same spec's
//! `pacHarmonics`/`pxfHarmonics`/`pnoiseHarmonics` value; the
//! floor check is skipped when that harmonics key is absent
//! from the spec, because the mode grouping refusal fires
//! first, and it is also deferred to the core (skipped here,
//! integer/range still checked) when that mode's autonomous key
//! is `true`, as in each mode paragraph above). The autonomous
//! key alone counts as mode presence without satisfying the
//! group, must be a boolean (`'<key>' must be a boolean`), and
//! when `true` requires the steps key present and positive
//! (see the mode paragraphs for the exact refusal). Ordering within each mode group is mutual exclusion
//! (the steps key alone counts as mode presence, so steps alone
//! with any prior selection in the driven, autonomous, HB, DC,
//! tran, AC, noise, PAC, PXF precedence chain is the named
//! mutual refusal, whose group spelling then gains the steps
//! key), then the existing mode grouping (unchanged: steps does
//! not join the required-together group, so steps alone without
//! the mode group is the grouping refusal naming the first
//! missing required key), then the existing mode values (within
//! PNoise, then the referral values), then the autonomous
//! values (boolean shape, steps-required rule), then
//! the steps value (integer, range, and floor unless autonomous)
//! last within the
//! group -- so, cross-mode, a PAC error (including a `pacSteps`
//! floor error) wins over a PXF mutual exclusion, a PXF error
//! (including `pxfSteps`) wins over a PNoise mutual exclusion,
//! a PAC mutual exclusion wins over PXF grouping, and every
//! steps error wins over `persist`. The remaining bounds stay
//! runtime-only exactly as above: the graded work caps (which
//! need the circuit unknown count `n`, as does the shared HB
//! block cap) are not mirrored here and stay in the core's
//! `PacOptions::validate`/`PxfOptions::validate`/
//! `PnoiseOptions::validate` at run time (the PSS trajectory
//! cost is not in those caps; the steps cap itself is the
//! `20000` bound mirrored above). PSS-trajectory summaries
//! carry the same `PacSummary`/`PxfSummary`/`PnoiseSummary`
//! blocks and sweep previews as HB summaries (the trajectory
//! JSON keys are omitted only on the HB path), so the
//! `pac_k0_node_magnitude`/`pxf_first_k0_node_magnitude`/
//! `pnoise_node_density` measure helpers, whose gates are the
//! block-and-sweep presence, apply unchanged on the PSS path
//! (the referral helper `pnoise_referred_density` likewise gates
//! on block-and-sweep presence plus its referral fields; the
//! surfaces' HB bound for referral experiments above is a
//! surface wiring bound, not a helper gate).
//!
//! This store mirrors the neighbouring [`crate::TechnologyStore`]
//! conventions: names are validated with `ProjectNames::component`
//! (`"experiment"`, 1..=128 bytes of `[A-Za-z0-9_.-]`, never `.` or `..`),
//! saves are create-only and refuse a clobber with
//! `experiment '<name>' already exists` (the stored file left unchanged), a
//! missing setup is the named error `unknown experiment '<name>'`, and
//! publishing writes and syncs a temporary sibling file and hard-links it
//! onto the destination (create-only, so a concurrent same-name save is
//! refused rather than clobbering the winner; the sibling is then
//! unlinked). The CLI and MCP surfaces share this store, so a
//! setup saved through one is listed, shown, run, and deleted through the
//! other identically.
//!
//! Save-time validation is shallow by design ([`experiment_validate_spec`]):
//! the kind must be known, and the required keys must be present with the
//! right JSON types (strings where strings belong, finite numbers where
//! numbers belong, unsigned integers for `seed`/`samples`/`maxIterations`,
//! arrays of the right element type, exactly one of `uniform`/`normal`
//! per variation, an optional boolean `persist` on every kind, an
//! optional finite `temperatureCelsius` above absolute zero on every
//! kind, and an optional string `modelPackage` naming a known model
//! package on every kind, a paired optional
//! `supplySource`/`supplyVolts` on every kind, an optional
//! non-empty `devicePackage` with an optional non-empty
//! `pdkRegistry` requiring it on every kind, a paired optional
//! positive finite `pssPeriod`/`pssTimeStep` on every kind, and a
//! paired optional positive finite
//! `pssAutoPeriod`/`pssAutoTimeStep` on every kind, mutually
//! exclusive with the driven pair, and a paired optional
//! `hbPeriod`/`hbHarmonics` on every kind (finite positive period,
//! integer harmonics in `1..=10`), mutually exclusive with either
//! PSS pair, and an all-or-none optional
//! `dcSource`/`dcStart`/`dcStop`/`dcStep` quad on every kind
//! (non-empty string source, finite start/stop, finite positive step,
//! stop not less than start, at most the core's 10000 sweep points),
//! mutually exclusive with either PSS pair and with the HB pair, and a
//! paired optional positive finite `tranStop`/`tranStep` on every
//! kind (the core's rounded step count, at most 10000000), mutually
//! exclusive with either PSS pair, with the HB pair, and with the DC
//! quad), and a single optional positive finite `acFreq` on every
//! kind, mutually exclusive with either PSS pair, with the HB pair,
//! with the DC quad, and with the tran pair, and a single optional
//! positive finite `noiseFreq` on every kind, mutually exclusive
//! with either PSS pair, with the HB pair, with the DC quad, with
//! the tran pair, and with `acFreq`, and a required-together
//! `pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/
//! `pacPoints` set (finite positive period and frequencies, integer
//! harmonics in `1..=10`, integer points in `1..=64`, stop not less
//! than start, and no DC-crossing input frequency -- the
//! DC-crossing rule is mirrored here as a pure function of the
//! stored values, at the core's `1e-9` relative tolerance) with an
//! optional string `pacInputSource` on every kind, mutually
//! exclusive with every prior measure selection -- the PAC
//! graded-work-cap bound stays runtime-only, in the core's
//! `PacOptions::validate` -- and a required-together
//! `pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/
//! `pxfStopFrequency`/`pxfPoints` set (finite positive period and
//! frequencies, integer harmonics in `1..=10`, an array of 1..=8
//! distinct non-blank probe strings, integer points in `1..=64`,
//! stop not less than start, and no DC-crossing input frequency --
//! the DC-crossing rule is mirrored here as a pure function of the
//! stored values, at the core's `1e-9` relative tolerance) on every
//! kind, mutually exclusive with every prior measure selection
//! including PAC -- the PXF graded total-work cap, block cap, and
//! probe-existence bounds stay runtime-only, in the core's
//! `PxfOptions::validate` and bound-circuit resolution -- and a
//! required-together `pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq`
//! set (finite positive period and frequency, integer harmonics
//! in `1..=10`, and no DC-crossing output frequency -- the
//! DC-crossing rule is mirrored here as a pure function of the
//! stored values, at the core's `1e-9` relative tolerance) with the
//! optional referral add-ons `pnoiseInputSource` (a non-blank
//! string; blank refused at save, there being no default probe)
//! and `pnoiseConversionSideband` (a signed integer in `-10..=10`
//! with `|sideband| <= pnoiseHarmonics`, absent the carrier `0`,
//! nonzero without a source refused; with referral on the derived
//! `f_in = pnoiseFreq - κ*f0` positivity and derived-axis
//! DC-crossing bounds are mirrored at the same `1e-9` tolerance)
//! on every kind, mutually exclusive with every prior measure
//! selection including PXF -- the PNoise graded work cap (x2 with
//! referral on), block cap, probe-existence, and zero-gain bounds
//! stay runtime-only, in the core's `PnoiseOptions::validate` and
//! bound-circuit resolution), and an optional per-mode
//! autonomous key (`pacAutonomous`/`pxfAutonomous`/
//! `pnoiseAutonomous` within its mode, after that mode's existing
//! and referral keys and before its steps key: a boolean, with
//! `true` requiring the steps key present and positive, the
//! guess-period DC-crossing mirrors skipped and the steps floor
//! deferred to the core at the solved period) and an optional
//! per-mode trajectory-steps key (`pacSteps`/`pxfSteps`/
//! `pnoiseSteps` within its mode, after the autonomous key: an
//! unsigned integer in `0..=20000`, with a positive count at
//! least `4*<mode harmonics> + 1` unless autonomous) on every
//! kind, a yield `spec` whose
//! bounds satisfy `low <= high`, and an optimize spec whose
//! `parameters` are non-empty, duplicate-free, and ordered
//! `low < high` per parameter, with a positive `maxIterations` and a
//! positive finite `tolerance` when present. Full
//! semantic validation (declared parameters, sample ranges, finite
//! targets, and the bounds ordering / duplicates of the distribution
//! and variation shapes, which stay runtime-only like every other
//! bound needing the bound circuit) happens at run
//! time through the per-kind execution paths, exactly as a direct
//! invocation would. One encoding constraint is checked at save (and again
//! at CLI argv conversion): a corners `values` entry must not contain `,`,
//! because the CLI `--values` grammar is comma-joined.
//!
//! The stored bytes are a canonical re-emission of the parsed spec: the
//! platform JSON reader preserves number source text and member order, and
//! [`experiment_canonical_json`] re-emits compact JSON with object keys
//! sorted recursively and number text preserved exactly (full precision, no
//! rounding). Extra keys in the spec are preserved in the stored document
//! and ignored at run time, except the validated `persist`,
//! `temperatureCelsius`, and `modelPackage` handling above (all on
//! every kind), the validated paired `supplySource`/`supplyVolts`
//! handling (also on every kind), the validated
//! `devicePackage`/`pdkRegistry` selection (also on every kind), and
//! the validated paired `pssPeriod`/`pssTimeStep` handling (also on
//! every kind), and the validated paired
//! `pssAutoPeriod`/`pssAutoTimeStep` handling (also on every kind,
//! mutually exclusive with the driven pair), and the validated paired
//! `hbPeriod`/`hbHarmonics` handling (also on every kind, mutually
//! exclusive with either PSS pair), and the validated all-or-none
//! `dcSource`/`dcStart`/`dcStop`/`dcStep` handling (also on every
//! kind, mutually exclusive with either PSS pair and with the HB
//! pair), and the validated paired `tranStop`/`tranStep` handling
//! (also on every kind, mutually exclusive with either PSS pair,
//! with the HB pair, and with the DC quad), and the validated single
//! optional `acFreq` handling (also on every kind, mutually exclusive
//! with either PSS pair, with the HB pair, with the DC quad, and with
//! the tran pair), and the validated single optional `noiseFreq`
//! handling (also on every kind, mutually exclusive with either PSS
//! pair, with the HB pair, with the DC quad, with the tran pair, and
//! with `acFreq`), and the validated required-together
//! `pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/
//! `pacPoints` handling with the optional `pacInputSource` (also on
//! every kind, mutually exclusive with every prior measure
//! selection), and the validated required-together
//! `pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/
//! `pxfStopFrequency`/`pxfPoints` handling (also on every kind,
//! mutually exclusive with every prior measure selection including
//! PAC), and the validated required-together
//! `pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq` handling with the
//! optional referral keys `pnoiseInputSource`/
//! `pnoiseConversionSideband` (also on
//! every kind, mutually exclusive with every prior measure
//! selection including PXF), and the validated optional per-mode
//! autonomous handling (`pacAutonomous` within PAC,
//! `pxfAutonomous` within PXF, `pnoiseAutonomous` within PNoise
//! after the referral pair; see below), and the validated
//! optional per-mode trajectory-steps handling (`pacSteps`
//! within PAC, `pxfSteps` within PXF, `pnoiseSteps` within
//! PNoise; see below).
//!
//! Both the canonical stored document at save time and the stored file at
//! read time are capped at [`MAX_EXPERIMENT_SETUP_BYTES`]; an oversized
//! document is a named error naming it and its size. (Callers that read a
//! spec from a file apply the same cap to the input file as well.)
//!
//! Corrupt stored files are never silently skipped: `list`, `open`
//! (`show`), and `run` all validate every file they read and fail with
//! `invalid experiment '<name>': ...` naming the offending setup (a
//! malformed JSON document, an unknown kind, a missing/non-object `spec`,
//! or a spec that fails the same shallow validation as a save). `list`
//! therefore returns nothing when any stored file is corrupt. `delete`,
//! by contrast, does not validate the document: it removes the named file.
//!
//! The same store owns the append-only run-history log
//! (`.icstudio/experiments/history.jsonl`, deliberately not `.json` so a
//! listing never mistakes it for a setup): one compact JSON object per
//! completed experiment arm, `{"seq":N,"kind":..,"schematic":..,
//! "measure":..,"setup":..|null,"summary":{..},"inputHash":".."}` with no
//! wall-clock timestamps. [`ExperimentStore::append_history`] allocates
//! `seq` as `max(non-empty line count, last line's seq) + 1` and
//! [`ExperimentStore::read_history`] validates every line the CLI history
//! listing has always validated (parseable object with a positive-integer
//! `seq` and string `kind`/`schematic`), failing with a named line error.
//! The per-kind `summary` value and the canonical input descriptor behind
//! `inputHash` are built by the callers (CLI and MCP share the descriptor
//! builders below, so both surfaces hash identical inputs identically);
//! the store only appends and reads raw records.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::names::ProjectNames;
use crate::store::STATE_DIRECTORY;

/// Directory under `.icstudio` holding saved experiment setups.
pub const EXPERIMENTS_DIRECTORY: &str = "experiments";
/// File extension of a stored experiment setup.
pub const EXPERIMENT_EXTENSION: &str = "json";
/// File name of the experiment run-history log inside the saved-setups
/// directory. The `.jsonl` extension is deliberately not `.json`, so
/// [`ExperimentStore::list`] never mistakes the log for a saved setup.
pub const EXPERIMENT_HISTORY_FILE: &str = "history.jsonl";

/// Maximum bytes of a saved experiment setup: the canonical stored
/// document at save time and the stored file at read time. Specs are small
/// by construction (the one-shot experiment commands are themselves
/// bounded), so 64 KiB is generous headroom, not a tight bound.
pub const MAX_EXPERIMENT_SETUP_BYTES: usize = 64 * 1024;

/// The experiment kinds a saved setup may name: exactly the one-shot
/// `experiment` subcommands it can be re-run as.
pub const EXPERIMENT_SETUP_KINDS: [&str; 5] =
    ["corners", "montecarlo", "optimize", "sensitivity", "yield"];

/// The compact device-model package names an optional saved-spec
/// `modelPackage` may name: exactly the two names
/// `icstudio_spice::device_model_package` accepts (`open_demo_level1`,
/// the default, then `open_demo_bsim4`).
///
/// This is a deliberate mirror, not a lookup: `icstudio-project`
/// depends only on `icstudio-platform`, while `icstudio-spice` already
/// depends on `icstudio-project`, so depending back on spice to call
/// `device_model_package(name).is_some()` would create a dependency
/// cycle. Spice therefore remains the authority, enforced at
/// synthesis/handler time; this set is the store-boundary check in
/// front of it and must be kept in step with spice's two names.
pub const EXPERIMENT_MODEL_PACKAGES: [&str; 2] = ["open_demo_level1", "open_demo_bsim4"];

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error opening, validating, listing, or writing a stored experiment.
///
/// This follows the neighbouring [`crate::TechnologyStoreError`]
/// conventions: io failures, invalid names, and validation failures are
/// kept distinct, with named variants for a refused clobber and a missing
/// setup. The `Display` wordings are exactly the ones the CLI surfaces, so
/// both front ends can map the error through `to_string()` unchanged.
#[derive(Debug)]
pub enum ExperimentStoreError {
    /// A plain io failure with no experiment context (for example a
    /// directory-entry type failure while listing).
    Io(io::Error),
    /// The experiment name is not a valid single file-name component; the
    /// message is the `ProjectNames` wording verbatim.
    InvalidName(String),
    /// An experiment with this name is already stored; storing is
    /// create-only.
    AlreadyExists(String),
    /// No experiment is stored under this name.
    NotFound(String),
    /// The stored document is oversized: `stored experiment '<name>'
    /// exceeds 65536 bytes (got N bytes)`. At save time the size is the
    /// canonical document that would have been stored.
    Oversized { name: String, size: usize },
    /// The stored document `name` is corrupt; the reason follows the
    /// `invalid experiment '<name>': ` prefix.
    Invalid { name: String, reason: String },
    /// The spec failed shallow validation ([`experiment_validate_spec`]);
    /// the bare validation reason, which callers wrap with their own
    /// context (a spec file path, for example).
    InvalidSpec(String),
    /// Reading the stored experiment failed for a non-missing reason.
    Read { name: String, source: io::Error },
    /// Writing the staged temporary experiment file failed.
    Write { name: String, source: io::Error },
    /// Creating the experiments directory failed.
    CreateDirectory { path: PathBuf, source: io::Error },
    /// Reading the experiments directory (or one of its entries) failed.
    ReadDirectory { path: PathBuf, source: io::Error },
    /// Renaming the staged temporary file onto the destination failed.
    Store { name: String, source: io::Error },
    /// Removing the stored experiment failed.
    Delete { name: String, source: io::Error },
    /// Creating the experiment-history directory failed.
    CreateHistoryDirectory { path: PathBuf, source: io::Error },
    /// Reading the experiment-history log failed for a non-missing reason.
    ReadHistory { path: PathBuf, source: io::Error },
    /// Opening the experiment-history log for appending failed.
    OpenHistory { path: PathBuf, source: io::Error },
    /// Writing (or flushing/syncing) the experiment-history log failed.
    WriteHistory { path: PathBuf, source: io::Error },
    /// One history line is corrupt; `line` is the 1-based physical line
    /// number in the log at `path`.
    InvalidHistoryLine {
        line: usize,
        path: PathBuf,
        reason: String,
    },
}

impl std::fmt::Display for ExperimentStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExperimentStoreError::Io(error) => write!(f, "{error}"),
            ExperimentStoreError::InvalidName(message) => f.write_str(message),
            ExperimentStoreError::AlreadyExists(name) => {
                write!(f, "experiment '{name}' already exists")
            }
            ExperimentStoreError::NotFound(name) => {
                write!(f, "unknown experiment '{name}'")
            }
            ExperimentStoreError::Oversized { name, size } => write!(
                f,
                "stored experiment '{name}' exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes (got {size} bytes)"
            ),
            ExperimentStoreError::Invalid { name, reason } => {
                write!(f, "invalid experiment '{name}': {reason}")
            }
            ExperimentStoreError::InvalidSpec(reason) => f.write_str(reason),
            ExperimentStoreError::Read { name, source } => {
                write!(f, "cannot read experiment '{name}': {source}")
            }
            ExperimentStoreError::Write { name, source } => {
                write!(f, "cannot write experiment '{name}': {source}")
            }
            ExperimentStoreError::CreateDirectory { path, source } => {
                write!(
                    f,
                    "cannot create experiment directory '{}': {source}",
                    path.display()
                )
            }
            ExperimentStoreError::ReadDirectory { path, source } => {
                write!(
                    f,
                    "cannot read experiment directory '{}': {source}",
                    path.display()
                )
            }
            ExperimentStoreError::Store { name, source } => {
                write!(f, "cannot store experiment '{name}': {source}")
            }
            ExperimentStoreError::Delete { name, source } => {
                write!(f, "cannot delete experiment '{name}': {source}")
            }
            ExperimentStoreError::CreateHistoryDirectory { path, source } => write!(
                f,
                "cannot create experiment history directory '{}': {source}",
                path.display()
            ),
            ExperimentStoreError::ReadHistory { path, source } => write!(
                f,
                "cannot read experiment history '{}': {source}",
                path.display()
            ),
            ExperimentStoreError::OpenHistory { path, source } => write!(
                f,
                "cannot open experiment history '{}' for appending: {source}",
                path.display()
            ),
            ExperimentStoreError::WriteHistory { path, source } => write!(
                f,
                "cannot write experiment history '{}': {source}",
                path.display()
            ),
            ExperimentStoreError::InvalidHistoryLine { line, path, reason } => write!(
                f,
                "invalid experiment history line {line} in '{}': {reason}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ExperimentStoreError {}

impl From<io::Error> for ExperimentStoreError {
    fn from(error: io::Error) -> Self {
        ExperimentStoreError::Io(error)
    }
}

/// One stored experiment setup: its validated name, its kind, the parsed
/// per-kind `spec` value, and the whole stored document value
/// (`{"kind":..,"spec":..}`) as read from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredExperiment {
    pub name: String,
    pub kind: String,
    pub spec: JsonValue,
    pub document: JsonValue,
}

/// One run-history record without its allocated `seq`: everything
/// [`ExperimentStore::append_history`] writes besides `seq`. `summary` is
/// the kind-specific outcome object copied from the arm's printed output
/// (corners/montecarlo: `{"failed":N,"summary":{...}|null}`; optimize:
/// `{"objective":number|null,"iterations":N,"converged":bool}`;
/// sensitivity: `{"nominal":NUMBER}`; yield:
/// `{"passing":N,"samples":N,"yield":FRACTION,"failedMeasures":N}`), and
/// `input_hash` is [`experiment_history_input_hash`] of the arm's
/// canonical input descriptor (see the descriptor builders below).
/// `setup` is the saved setup's name for a run through `experiment run`
/// and `None` (recorded as `null`) for a direct one-shot arm.
#[derive(Debug, Clone, PartialEq)]
pub struct ExperimentHistoryRecord {
    pub kind: String,
    pub schematic: String,
    pub measure: String,
    pub setup: Option<String>,
    pub summary: JsonValue,
    pub input_hash: String,
}

/// Durable store of saved experiment setups under a project root.
pub struct ExperimentStore;

impl ExperimentStore {
    /// `<project>/.icstudio/experiments`.
    pub fn root(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY).join(EXPERIMENTS_DIRECTORY)
    }

    /// Validated saved-experiment name, mirroring the technology store's
    /// `checked_name`: `ProjectNames` component rules plus the `.`/`..`
    /// file-name refusal, with the same message wordings.
    pub fn checked_name(name: &str) -> Result<String, ExperimentStoreError> {
        let checked = ProjectNames::component("experiment", name.to_string())
            .map_err(|error| ExperimentStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(ExperimentStoreError::InvalidName(format!(
                "experiment name '{checked}' is not a file name"
            )));
        }
        Ok(checked)
    }

    /// Path of the stored setup `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{EXPERIMENT_EXTENSION}")))
    }

    /// Stores `spec` as a new setup `name` of `kind`; returns the stored
    /// setup (with the canonical document parsed back).
    ///
    /// The name is validated and the spec shallow-validated
    /// ([`experiment_validate_spec`]) before anything is written, and the
    /// canonical document (`{"kind":..,"spec":..}` with sorted keys and
    /// preserved number text) is capped at [`MAX_EXPERIMENT_SETUP_BYTES`].
    /// If a setup with this name already exists, the save is refused with
    /// `experiment '<name>' already exists` and the stored file is left
    /// unchanged. Publishing writes and syncs a temporary sibling file and
    /// hard-links it onto the destination (create-only: the link fails
    /// atomically when the destination already exists, so a concurrent
    /// same-name save is refused by name rather than renamed over the
    /// winner), then unlinks the sibling name.
    pub fn save_new(
        project: &Path,
        name: &str,
        kind: &str,
        spec: &JsonValue,
    ) -> Result<StoredExperiment, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        experiment_validate_spec(kind, spec).map_err(ExperimentStoreError::InvalidSpec)?;
        // Canonical re-emission: `kind` sorts before `spec`, and the spec
        // is re-emitted by `experiment_canonical_json` (sorted keys, exact
        // number text).
        let document_text = format!(
            "{{\"kind\":{},\"spec\":{}}}",
            json_string(kind),
            experiment_canonical_json(spec)
        );
        if document_text.len() > MAX_EXPERIMENT_SETUP_BYTES {
            return Err(ExperimentStoreError::Oversized {
                name: checked,
                size: document_text.len(),
            });
        }
        let document = parse(&document_text).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: error.to_string(),
        })?;
        let destination = Self::path(project, &checked)?;
        if destination.exists() {
            return Err(ExperimentStoreError::AlreadyExists(checked));
        }
        let directory = Self::root(project);
        std::fs::create_dir_all(&directory).map_err(|error| {
            ExperimentStoreError::CreateDirectory {
                path: directory.clone(),
                source: error,
            }
        })?;
        let temporary = temporary_sibling(&destination);
        let staged = (|| -> Result<(), ExperimentStoreError> {
            write_synced(&temporary, document_text.as_bytes(), &checked)?;
            // Publish create-only: hard-linking the synced sibling onto
            // the destination fails atomically when the destination
            // already exists, so a concurrent same-name save loses by
            // name instead of being silently renamed over (a plain
            // rename would replace the winner unconditionally). The
            // sibling shares the destination directory, hence its
            // filesystem, so the link cannot cross devices.
            match std::fs::hard_link(&temporary, &destination) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    Err(ExperimentStoreError::AlreadyExists(checked.clone()))
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    // A filesystem without hard links: fall back to the
                    // existence re-check plus rename.
                    if destination.exists() {
                        return Err(ExperimentStoreError::AlreadyExists(checked.clone()));
                    }
                    std::fs::rename(&temporary, &destination).map_err(|error| {
                        ExperimentStoreError::Store {
                            name: checked.clone(),
                            source: error,
                        }
                    })
                }
                Err(error) => Err(ExperimentStoreError::Store {
                    name: checked.clone(),
                    source: error,
                }),
            }
        })();
        // The sibling is either published (as a second link name, on the
        // hard-link path) or never published; remove its name either way.
        let _ = std::fs::remove_file(&temporary);
        staged?;
        Ok(StoredExperiment {
            name: checked,
            kind: kind.to_string(),
            spec: spec.clone(),
            document,
        })
    }

    /// Reads, caps, parses, and shallow-validates the stored setup `name`.
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown experiment '<name>'`; an oversized file and every corrupt
    /// shape (not UTF-8, malformed JSON, a non-object document, a
    /// missing/non-string/unknown `kind`, a missing `spec`, or a spec
    /// failing shallow validation) are named errors as documented at the
    /// module level.
    pub fn open(project: &Path, name: &str) -> Result<StoredExperiment, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        let bytes = match std::fs::read(&destination) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ExperimentStoreError::NotFound(checked));
            }
            Err(error) => {
                return Err(ExperimentStoreError::Read {
                    name: checked,
                    source: error,
                });
            }
        };
        if bytes.len() > MAX_EXPERIMENT_SETUP_BYTES {
            return Err(ExperimentStoreError::Oversized {
                name: checked,
                size: bytes.len(),
            });
        }
        let text = String::from_utf8(bytes).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: format!("stored file is not valid UTF-8: {error}"),
        })?;
        let document = parse(&text).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: error.to_string(),
        })?;
        let invalid = |reason: String| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason,
        };
        if !matches!(document, JsonValue::Object(_)) {
            return Err(invalid(
                "expected a JSON object with 'kind' and 'spec'".to_string(),
            ));
        }
        let kind_value = document
            .get("kind")
            .ok_or_else(|| invalid("missing required field 'kind'".to_string()))?;
        let kind = kind_value
            .as_str()
            .ok_or_else(|| invalid("'kind' must be a string".to_string()))?;
        if !EXPERIMENT_SETUP_KINDS.contains(&kind) {
            return Err(invalid(format!(
                "unknown kind '{kind}'; expected 'corners', 'montecarlo', 'optimize', 'sensitivity', or 'yield'"
            )));
        }
        let spec = document
            .get("spec")
            .ok_or_else(|| invalid("missing required field 'spec'".to_string()))?;
        experiment_validate_spec(kind, spec)
            .map_err(|reason| invalid(format!("invalid spec for kind '{kind}': {reason}")))?;
        Ok(StoredExperiment {
            name: checked,
            kind: kind.to_string(),
            spec: spec.clone(),
            document,
        })
    }

    /// Every stored setup, sorted by name (each read and validated exactly
    /// as [`ExperimentStore::open`]); a missing directory is empty. A
    /// corrupt stored file fails the whole list with its named error.
    ///
    /// Only regular files with the `.json` suffix count (its suffix
    /// stripped); entries with any other suffix, and directories, are
    /// ignored.
    pub fn list(project: &Path) -> Result<Vec<StoredExperiment>, ExperimentStoreError> {
        let directory = Self::root(project);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(ExperimentStoreError::ReadDirectory {
                    path: directory,
                    source: error,
                });
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| ExperimentStoreError::ReadDirectory {
                path: directory.clone(),
                source: error,
            })?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let entry_path = entry.path();
            if entry_path
                .extension()
                .and_then(|extension| extension.to_str())
                != Some(EXPERIMENT_EXTENSION)
            {
                continue;
            }
            if let Some(stem) = entry_path.file_stem().and_then(|stem| stem.to_str()) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        let mut stored = Vec::with_capacity(names.len());
        for name in &names {
            stored.push(Self::open(project, name)?);
        }
        Ok(stored)
    }

    /// Removes the stored setup `name` and returns its validated name.
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown experiment '<name>'`. The stored document is not read or
    /// validated, so a corrupt setup can still be deleted.
    pub fn delete(project: &Path, name: &str) -> Result<String, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        if !destination.exists() {
            return Err(ExperimentStoreError::NotFound(checked));
        }
        std::fs::remove_file(&destination).map_err(|error| ExperimentStoreError::Delete {
            name: checked.clone(),
            source: error,
        })?;
        Ok(checked)
    }

    /// Path of the run-history log under `project`:
    /// `<project>/.icstudio/experiments/history.jsonl`.
    pub fn history_path(project: &Path) -> PathBuf {
        Self::root(project).join(EXPERIMENT_HISTORY_FILE)
    }

    /// Appends exactly one run-history line for `record`, allocating its
    /// `seq` from the existing log, and returns the allocated `seq`.
    ///
    /// `seq` allocation reads the existing log and takes
    /// `max(non-empty line count, the last non-empty line's seq when it
    /// parses) + 1` (1 for a missing or empty log). Under the append-only
    /// writer invariant the lines are numbered 1, 2, ... contiguously, so
    /// the line count and the last seq agree and the next seq is exactly
    /// last + 1; taking the max of the two also stays ahead of a log whose
    /// lines were renumbered by hand, and a corrupt last line falls back
    /// to the line count. A pre-existing log without a trailing newline
    /// (never produced by this writer, but possible by hand) gets a
    /// separator newline first, or the new record would merge into the
    /// last line. The appended line is flushed and synced.
    ///
    /// Honest race bound: the count/read and the append are not atomic
    /// and no locking is taken — the surfaces are single-writer by
    /// convention, and two writers appending concurrently may read the
    /// same count and duplicate a `seq` (the lines themselves still land
    /// intact via one append-mode write each). Building locking for that
    /// case is deliberately out of scope.
    pub fn append_history(
        project: &Path,
        record: &ExperimentHistoryRecord,
    ) -> Result<u64, ExperimentStoreError> {
        let directory = Self::root(project);
        std::fs::create_dir_all(&directory).map_err(|error| {
            ExperimentStoreError::CreateHistoryDirectory {
                path: directory.clone(),
                source: error,
            }
        })?;
        let path = Self::history_path(project);
        let mut line_count: u64 = 0;
        let mut last_seq: u64 = 0;
        // A pre-existing log without a trailing newline (never produced
        // by this writer, but possible by hand) needs one before the
        // append, or the new record would merge into the last line.
        let mut needs_separator_newline = false;
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                needs_separator_newline = !content.is_empty() && !content.ends_with('\n');
                let mut last_nonempty: Option<&str> = None;
                for line in content.lines() {
                    if !line.trim().is_empty() {
                        line_count += 1;
                        last_nonempty = Some(line);
                    }
                }
                if let Some(line) = last_nonempty
                    && let Ok(value) = parse(line.trim())
                    && let Some(seq) = experiment_history_seq(&value)
                {
                    last_seq = seq;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ExperimentStoreError::ReadHistory {
                    path: path.clone(),
                    source: error,
                });
            }
        }
        let seq = line_count.max(last_seq) + 1;
        let setup_json = match &record.setup {
            Some(name) => json_string(name),
            None => "null".to_string(),
        };
        let line = format!(
            "{{\"seq\":{seq},\"kind\":{},\"schematic\":{},\"measure\":{},\"setup\":{setup_json},\"summary\":{},\"inputHash\":{}}}",
            json_string(&record.kind),
            json_string(&record.schematic),
            json_string(&record.measure),
            experiment_ordered_json(&record.summary),
            json_string(&record.input_hash)
        );
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| ExperimentStoreError::OpenHistory {
                path: path.clone(),
                source: error,
            })?;
        let write_failed = |error: io::Error| ExperimentStoreError::WriteHistory {
            path: path.clone(),
            source: error,
        };
        if needs_separator_newline {
            file.write_all(b"\n").map_err(write_failed)?;
        }
        file.write_all(line.as_bytes()).map_err(write_failed)?;
        file.write_all(b"\n").map_err(write_failed)?;
        file.flush().map_err(write_failed)?;
        file.sync_all().map_err(write_failed)?;
        Ok(seq)
    }

    /// Every record of the run-history log under `project`, in log order;
    /// a missing log is an empty history, not an error. Blank lines are
    /// ignored. Any other line that is not a valid history record
    /// (unparseable JSON, a non-object, a missing/invalid `seq`, or a
    /// missing/non-string `kind`/`schematic`) is corrupt: the whole read
    /// fails with `invalid experiment history line <n> in '<path>': ...`
    /// naming the physical line number. A log path that exists but
    /// cannot be read (for example it is a directory) is likewise a
    /// named failure. Filtering (schematic/kind/limit) is the caller's.
    pub fn read_history(project: &Path) -> Result<Vec<JsonValue>, ExperimentStoreError> {
        let path = Self::history_path(project);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(ExperimentStoreError::ReadHistory {
                    path,
                    source: error,
                });
            }
        };
        let mut records = Vec::new();
        for (index, line) in content.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let corrupt = |reason: String| ExperimentStoreError::InvalidHistoryLine {
                line: line_number,
                path: path.clone(),
                reason,
            };
            let record = parse(line).map_err(|error| corrupt(error.to_string()))?;
            if !matches!(record, JsonValue::Object(_)) {
                return Err(corrupt("expected a JSON object".to_string()));
            }
            if experiment_history_seq(&record).is_none() {
                return Err(corrupt("'seq' must be a positive integer".to_string()));
            }
            if record.get("kind").and_then(JsonValue::as_str).is_none() {
                return Err(corrupt("'kind' must be a string".to_string()));
            }
            if record
                .get("schematic")
                .and_then(JsonValue::as_str)
                .is_none()
            {
                return Err(corrupt("'schematic' must be a string".to_string()));
            }
            records.push(record);
        }
        Ok(records)
    }
}

/// JSON string literal for `value` (the canonical writer's string form).
fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

/// Compact canonical JSON: object keys sorted recursively, number source
/// text preserved exactly as parsed.
pub fn experiment_canonical_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(raw) => raw.clone(),
        JsonValue::String(text) => json_string(text),
        JsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(experiment_canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        JsonValue::Object(object) => {
            let mut members: Vec<(&str, &JsonValue)> = object.iter().collect();
            members.sort_by(|left, right| left.0.cmp(right.0));
            format!(
                "{{{}}}",
                members
                    .iter()
                    .map(|(key, member)| format!(
                        "{}:{}",
                        json_string(key),
                        experiment_canonical_json(member)
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

/// Compact JSON in stored member order, number source text preserved
/// exactly as parsed. Unlike [`experiment_canonical_json`] (which sorts
/// keys for stored setups), this is the run-history fidelity form: a
/// history record read back with [`ExperimentStore::read_history`]
/// re-emits to its log line, and a caller-built summary object keeps the
/// member order it was built in.
pub fn experiment_ordered_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(raw) => raw.clone(),
        JsonValue::String(text) => json_string(text),
        JsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(experiment_ordered_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        JsonValue::Object(object) => format!(
            "{{{}}}",
            object
                .iter()
                .map(|(key, member)| format!(
                    "{}:{}",
                    json_string(key),
                    experiment_ordered_json(member)
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// The positive integer `seq` of a parsed history record, if it carries a
/// valid one (`seq` must be a positive integer number).
fn experiment_history_seq(value: &JsonValue) -> Option<u64> {
    match value.get("seq") {
        Some(JsonValue::Number(raw)) => {
            raw.parse::<u64>().ok().filter(|seq| *seq > 0).or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|number| {
                        number.is_finite()
                            && number.fract() == 0.0
                            && *number >= 1.0
                            && *number <= u64::MAX as f64
                    })
                    .map(|number| number as u64)
            })
        }
        _ => None,
    }
}

/// A finite `f64` in the shared history-descriptor number spelling: `0`
/// for zero, otherwise the full `Display` text — exactly the spelling
/// the CLI and MCP experiment outputs use for their numbers, so a
/// descriptor depends on the parsed values rather than on input text.
pub fn experiment_history_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// The `inputHash` of a history record: the platform FNV-1a 64-bit hash
/// (16 lowercase hex digits, as
/// [`icstudio_platform::evidence::fnv1a64`]) of the arm's canonical input
/// descriptor (see the `experiment_history_*_descriptor` builders).
pub fn experiment_history_input_hash(descriptor: &str) -> String {
    icstudio_platform::evidence::fnv1a64(descriptor.as_bytes())
}

/// One montecarlo/yield variation in the primitive form the history
/// descriptor builders consume, so the CLI and MCP surfaces (which parse
/// their inputs into `icstudio_experiment::Variation`) share one
/// descriptor spelling without this store depending on that crate.
#[derive(Debug, Clone, PartialEq)]
pub enum ExperimentHistoryVariation {
    /// `{parameter, normal:{mean,stddev}}` in absolute base units.
    Normal {
        parameter: String,
        mean: f64,
        stddev: f64,
    },
    /// `{parameter, uniform:{low,high}}` in absolute base units.
    Uniform {
        parameter: String,
        low: f64,
        high: f64,
    },
}

/// The variations array of a montecarlo/yield history descriptor as
/// comma-joined JSON entries: each variation in input order, its
/// distribution numbers in [`experiment_history_number`] spelling.
pub fn experiment_history_variations_json(variations: &[ExperimentHistoryVariation]) -> String {
    variations
        .iter()
        .map(|variation| match variation {
            ExperimentHistoryVariation::Normal {
                parameter,
                mean,
                stddev,
            } => format!(
                "{{\"parameter\":{},\"normal\":{{\"mean\":{},\"stddev\":{}}}}}",
                json_string(parameter),
                experiment_history_number(*mean),
                experiment_history_number(*stddev)
            ),
            ExperimentHistoryVariation::Uniform {
                parameter,
                low,
                high,
            } => format!(
                "{{\"parameter\":{},\"uniform\":{{\"low\":{},\"high\":{}}}}}",
                json_string(parameter),
                experiment_history_number(*low),
                experiment_history_number(*high)
            ),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Canonical input descriptor of an `experiment corners` run, for
/// [`experiment_history_input_hash`]: a compact JSON object in fixed
/// field order naming every input the arm ran with.
pub fn experiment_history_corners_descriptor(
    schematic: &str,
    param: &str,
    values: &[String],
    measure: &str,
) -> String {
    let values_json = values
        .iter()
        .map(|value| json_string(value))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"kind\":\"corners\",\"schematic\":{},\"param\":{},\"values\":[{values_json}],\"measure\":{}}}",
        json_string(schematic),
        json_string(param),
        json_string(measure)
    )
}

/// Canonical input descriptor of an `experiment montecarlo` run.
pub fn experiment_history_montecarlo_descriptor(
    schematic: &str,
    measure: &str,
    seed: u64,
    samples: usize,
    variations: &[ExperimentHistoryVariation],
) -> String {
    format!(
        "{{\"kind\":\"montecarlo\",\"schematic\":{},\"measure\":{},\"seed\":{seed},\"samples\":{samples},\"variations\":[{}]}}",
        json_string(schematic),
        json_string(measure),
        experiment_history_variations_json(variations)
    )
}

/// Canonical input descriptor of an `experiment yield` run.
pub fn experiment_history_yield_descriptor(
    schematic: &str,
    measure: &str,
    seed: u64,
    samples: usize,
    variations: &[ExperimentHistoryVariation],
    spec_low: f64,
    spec_high: f64,
) -> String {
    format!(
        "{{\"kind\":\"yield\",\"schematic\":{},\"measure\":{},\"seed\":{seed},\"samples\":{samples},\"variations\":[{}],\"spec\":{{\"low\":{},\"high\":{}}}}}",
        json_string(schematic),
        json_string(measure),
        experiment_history_variations_json(variations),
        experiment_history_number(spec_low),
        experiment_history_number(spec_high)
    )
}

/// Canonical input descriptor of an `experiment optimize` run: the
/// parameter specs in sorted order (the run itself is order-independent
/// over the bounded parameters), plus the target and tuning values
/// actually run. The specs are the caller's own spellings — the CLI's
/// `--param` texts, the MCP parameters' number texts — exactly as the
/// CLI has always hashed them.
pub fn experiment_history_optimize_descriptor(
    schematic: &str,
    measure: &str,
    target: f64,
    parameter_specs: &[String],
    max_iterations: usize,
    tolerance: f64,
) -> String {
    let mut sorted = parameter_specs.to_vec();
    sorted.sort();
    format!(
        "{{\"kind\":\"optimize\",\"schematic\":{},\"measure\":{},\"target\":{},\"parameters\":[{}],\"maxIterations\":{max_iterations},\"tolerance\":{}}}",
        json_string(schematic),
        json_string(measure),
        experiment_history_number(target),
        sorted
            .iter()
            .map(|spec| json_string(spec))
            .collect::<Vec<_>>()
            .join(","),
        experiment_history_number(tolerance)
    )
}

/// Canonical input descriptor of an `experiment sensitivity` run: the
/// measured parameters (in sorted order) at their nominal values, plus
/// the step scale actually run.
pub fn experiment_history_sensitivity_descriptor(
    schematic: &str,
    measure: &str,
    nominal_parameters: &BTreeMap<String, f64>,
    step_scale: f64,
) -> String {
    format!(
        "{{\"kind\":\"sensitivity\",\"schematic\":{},\"measure\":{},\"parameters\":[{}],\"stepScale\":{}}}",
        json_string(schematic),
        json_string(measure),
        nominal_parameters
            .iter()
            .map(|(name, value)| format!(
                "{{\"parameter\":{},\"nominal\":{}}}",
                json_string(name),
                experiment_history_number(*value)
            ))
            .collect::<Vec<_>>()
            .join(","),
        experiment_history_number(step_scale)
    )
}

/// Required object field, in saved-spec shallow-validation messages.
pub fn experiment_required<'a>(
    object: &'a JsonValue,
    field: &str,
    label: &str,
) -> Result<&'a JsonValue, String> {
    object
        .get(field)
        .ok_or_else(|| format!("missing required field '{label}'"))
}

pub fn experiment_string_value<'a>(value: &'a JsonValue, label: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("'{label}' must be a string"))
}

pub fn experiment_bool_value(value: &JsonValue, label: &str) -> Result<bool, String> {
    match value {
        JsonValue::Bool(flag) => Ok(*flag),
        _ => Err(format!("'{label}' must be a boolean")),
    }
}

/// Optional boolean spec field (`persist`, accepted on every kind): absent
/// is `None`, a boolean is its value, and any other JSON type is the named
/// `'persist' must be a boolean` error (mirroring the other spec fields'
/// wording in this validator).
pub fn experiment_optional_bool(spec: &JsonValue, field: &str) -> Result<Option<bool>, String> {
    match spec.get(field) {
        Some(value) => experiment_bool_value(value, field).map(Some),
        None => Ok(None),
    }
}

/// Optional `temperatureCelsius` on every kind: absent is valid (the
/// legacy default temperature); a present value must be a finite JSON
/// number ([`experiment_number_value`]'s `'temperatureCelsius' must be
/// a finite number`, the wording of every other numeric field here --
/// a present `null`, boolean, or string is wrong-typed, and a number
/// text such as `1e999` is non-finite) greater than -273.15 degrees
/// Celsius (kelvin > 0 after +273.15, the exclusive bound the
/// spice/CLI/MCP discipline enforces), refused with the CLI synthesis
/// wording naming the stored text. Every kind branch calls this, at
/// the same point in its ordering as the neighbouring `persist` check
/// (just before it, as on corners).
fn experiment_validate_optional_temperature_celsius(spec: &JsonValue) -> Result<(), String> {
    if let Some(value) = spec.get("temperatureCelsius") {
        let text = experiment_number_value(value, "temperatureCelsius")?;
        // `experiment_number_value` already proved the text is a finite
        // number; the kelvin bound is the same one the CLI synthesis
        // (`experiment_setup_argv`) and the direct
        // `--temperature-celsius` parser enforce.
        let celsius = text.parse::<f64>().unwrap_or(f64::NAN);
        if !celsius.is_finite() || celsius + 273.15 <= 0.0 {
            return Err(format!(
                "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                 (kelvin > 0), found '{text}'"
            ));
        }
    }
    Ok(())
}

/// Optional `modelPackage` on every kind: absent is valid (the legacy
/// default package, also the meaning of an explicit
/// `open_demo_level1` in run identity and history descriptors by
/// surface design); a present value must be a string
/// ([`experiment_string_value`]'s `'modelPackage' must be a string`,
/// the wording of every other string field here -- a present `null`,
/// boolean, or number is wrong-typed) naming exactly one of
/// [`EXPERIMENT_MODEL_PACKAGES`]. An unknown name is refused with the
/// spice wording `unknown model package '<name>'; expected
/// 'open_demo_level1' or 'open_demo_bsim4'` verbatim: that shape is
/// also this validator's `unknown kind ...; expected ...` voice, so
/// the refusal reads identically here and at synthesis/handler time.
/// [`EXPERIMENT_MODEL_PACKAGES`] mirrors the names
/// `icstudio_spice::device_model_package` accepts; this crate cannot
/// depend on spice to ask directly because spice already depends on
/// this crate (the reverse edge would cycle), so spice remains the
/// authority enforced at synthesis/handler time. Every kind branch
/// calls this, at the same point in its ordering as the neighbouring
/// `temperatureCelsius` and `persist` checks: temperature, then
/// `modelPackage`, then `persist`.
fn experiment_validate_optional_model_package(spec: &JsonValue) -> Result<(), String> {
    if let Some(value) = spec.get("modelPackage") {
        let name = experiment_string_value(value, "modelPackage")?;
        if !EXPERIMENT_MODEL_PACKAGES.contains(&name) {
            return Err(format!(
                "unknown model package '{name}'; expected '{}' or '{}'",
                EXPERIMENT_MODEL_PACKAGES[0], EXPERIMENT_MODEL_PACKAGES[1]
            ));
        }
    }
    Ok(())
}

/// Paired optional `supplySource`/`supplyVolts` on every kind: both
/// absent is valid (the legacy default supply, byte-identical specs);
/// exactly one present is refused by name before either value is
/// examined -- `'supplySource' requires 'supplyVolts'; supplySource and
/// supplyVolts must be given together`, or the mirrored wording --
/// mirroring the structural exactly-one presence check `variations`
/// makes before its inner fields. When both are present,
/// `supplySource` must be a string ([`experiment_string_value`]'s
/// `'supplySource' must be a string`) and non-empty
/// (`'supplySource' must be a non-empty string`), and `supplyVolts`
/// must be a finite number of any sign, including 0 and negatives
/// ([`experiment_number_value`]'s `'supplyVolts' must be a finite
/// number`). A present `null` counts as present for the pairing and is
/// then wrong-typed. Every kind branch calls this after
/// `modelPackage` and before `persist`.
fn experiment_validate_optional_supply_pair(spec: &JsonValue) -> Result<(), String> {
    match (spec.get("supplySource"), spec.get("supplyVolts")) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        ),
        (Some(source), Some(volts)) => {
            let name = experiment_string_value(source, "supplySource")?;
            if name.is_empty() {
                return Err("'supplySource' must be a non-empty string".to_string());
            }
            experiment_number_value(volts, "supplyVolts")?;
            Ok(())
        }
    }
}

/// Optional structural `devicePackage`/`pdkRegistry` selection on
/// every kind: both absent is valid (the legacy default scaffold,
/// byte-identical specs); `devicePackage` alone is valid (a built-in
/// scaffold name); `pdkRegistry` without `devicePackage` is refused
/// by name before either value is examined --
/// `'pdkRegistry' requires 'devicePackage'`, mirroring `simulate`'s
/// selection wording. When present, each must be a non-empty string
/// ([`experiment_string_value`]'s `'<key>' must be a string` for a
/// wrong-typed value, `'<key>' must be a non-empty string` for `""`).
/// A present `null` counts as present for the pairing and is then
/// wrong-typed. Every kind branch calls this after the supply pair
/// and before `persist`.
fn experiment_validate_optional_device_package_pair(spec: &JsonValue) -> Result<(), String> {
    match (spec.get("devicePackage"), spec.get("pdkRegistry")) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err("'pdkRegistry' requires 'devicePackage'".to_string()),
        (Some(package), registry) => {
            let name = experiment_string_value(package, "devicePackage")?;
            if name.is_empty() {
                return Err("'devicePackage' must be a non-empty string".to_string());
            }
            if let Some(registry) = registry {
                let registry = experiment_string_value(registry, "pdkRegistry")?;
                if registry.is_empty() {
                    return Err("'pdkRegistry' must be a non-empty string".to_string());
                }
            }
            Ok(())
        }
    }
}

/// Paired optional `pssPeriod`/`pssTimeStep` on every kind: both
/// absent is valid (the legacy non-PSS measure, byte-identical specs);
/// exactly one present is refused by name before either value is
/// examined -- `'pssPeriod' requires 'pssTimeStep'; pssPeriod and
/// pssTimeStep must be given together`, or the mirrored wording --
/// mirroring [`experiment_validate_optional_supply_pair`]'s pairing.
/// When both are present, each must be a finite number
/// ([`experiment_number_value`]'s `'<key>' must be a finite number`;
/// a present `null`, boolean, or string is wrong-typed, as is a
/// non-finite number text such as `1e999`) and positive
/// (`'<key>' must be positive, found '<text>'`, naming the stored
/// number text). A present `null` counts as present for the pairing
/// and is then wrong-typed. Every kind branch calls this after the
/// device-package pair and before `persist`: temperature, then
/// `modelPackage`, then supply, then device-package pair, then the
/// PSS pair, then the autonomous PSS pair, then `persist`.
fn experiment_validate_optional_pss_pair(spec: &JsonValue) -> Result<(), String> {
    match (spec.get("pssPeriod"), spec.get("pssTimeStep")) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(
            "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
             given together"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
             given together"
                .to_string(),
        ),
        (Some(period), Some(time_step)) => {
            for (value, label) in [(period, "pssPeriod"), (time_step, "pssTimeStep")] {
                let text = experiment_number_value(value, label)?;
                // `experiment_number_value` already proved the text is a
                // finite number; the positivity bound is this pair's own.
                let seconds = text.parse::<f64>().unwrap_or(f64::NAN);
                if !seconds.is_finite() || seconds <= 0.0 {
                    return Err(format!("'{label}' must be positive, found '{text}'"));
                }
            }
            Ok(())
        }
    }
}

/// Paired optional `pssAutoPeriod`/`pssAutoTimeStep` on every kind,
/// mutually exclusive with the driven pair: both absent is valid (the
/// legacy non-PSS measure, byte-identical specs when the driven pair
/// is also absent); any autonomous key present alongside a driven
/// key is refused by name before the autonomous pair's own pairing
/// or values are examined -- `'pssPeriod'/'pssAutoPeriod' are mutually
/// exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep
/// must not be given together`. Every kind branch calls this
/// immediately after [`experiment_validate_optional_pss_pair`], so the
/// driven pair's pairing and value errors win over the mutual
/// exclusion, and the mutual exclusion wins over the autonomous
/// pair's pairing/value errors and over `persist`. Exactly one
/// autonomous key present (with no driven key) is refused by name
/// before either autonomous value is examined --
/// `'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and
/// pssAutoTimeStep must be given together`, or the mirrored wording --
/// mirroring [`experiment_validate_optional_pss_pair`]'s pairing.
/// When both autonomous keys are present, each must be a finite
/// number ([`experiment_number_value`]'s `'<key>' must be a finite
/// number`) and positive (`'<key>' must be positive, found '<text>'`,
/// naming the stored number text). A present `null` counts as present
/// for the pairing and the mutual exclusion and is then wrong-typed.
fn experiment_validate_optional_pss_auto_pair(spec: &JsonValue) -> Result<(), String> {
    let driven_present = spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some();
    let auto_period = spec.get("pssAutoPeriod");
    let auto_time_step = spec.get("pssAutoTimeStep");
    if driven_present && (auto_period.is_some() || auto_time_step.is_some()) {
        return Err("'pssPeriod'/'pssAutoPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together"
            .to_string());
    }
    match (auto_period, auto_time_step) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(
            "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
             pssAutoTimeStep must be given together"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "'pssAutoTimeStep' requires 'pssAutoPeriod'; pssAutoPeriod and \
             pssAutoTimeStep must be given together"
                .to_string(),
        ),
        (Some(period), Some(time_step)) => {
            for (value, label) in [(period, "pssAutoPeriod"), (time_step, "pssAutoTimeStep")] {
                let text = experiment_number_value(value, label)?;
                let seconds = text.parse::<f64>().unwrap_or(f64::NAN);
                if !seconds.is_finite() || seconds <= 0.0 {
                    return Err(format!("'{label}' must be positive, found '{text}'"));
                }
            }
            Ok(())
        }
    }
}

/// Paired optional `hbPeriod`/`hbHarmonics` on every kind, mutually
/// exclusive with either PSS pair: both absent is valid (the legacy
/// non-HB measure, byte-identical specs when both PSS pairs are also
/// absent); any HB key present alongside any driven or autonomous PSS
/// key is refused by name before the HB pair's own pairing or values
/// are examined -- `'pssPeriod'/'hbPeriod' are mutually exclusive;
/// pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be given
/// together` when a driven key is present, or the autonomous analog
/// `'pssAutoPeriod'/'hbPeriod' are mutually exclusive;
/// pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be
/// given together` when only an autonomous key is present. Every kind
/// branch calls this immediately after
/// [`experiment_validate_optional_pss_auto_pair`], so the driven pair,
/// the driven/autonomous mutual exclusion, and the autonomous pair
/// (pairing and values) all win over the PSS/HB mutual exclusion, and
/// the PSS/HB mutual exclusion wins over the HB pair's pairing/value
/// errors and over `persist`. Exactly one HB key present (with no PSS
/// key) is refused by name before either HB value is examined --
/// `'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must
/// be given together`, or the mirrored wording -- mirroring
/// [`experiment_validate_optional_pss_pair`]'s pairing. When both HB
/// keys are present, `hbPeriod` must be a finite number
/// ([`experiment_number_value`]'s `'hbPeriod' must be a finite
/// number`) and positive (`'hbPeriod' must be positive, found
/// '<text>'`, naming the stored number text), and `hbHarmonics` must
/// be an integer in `1..=10` through [`experiment_integer_value`]
/// (`'hbHarmonics' must be an unsigned 64-bit integer` for a present
/// string, `null`, boolean, non-finite number text such as `1e999`, or
/// non-integer number), with an integral out-of-range value refused
/// as `'hbHarmonics' must be between 1 and 10, found '<text>'`. A
/// present `null` counts as present for the pairing and the mutual
/// exclusion and is then wrong-typed.
fn experiment_validate_optional_hb_pair(spec: &JsonValue) -> Result<(), String> {
    let hb_period = spec.get("hbPeriod");
    let hb_harmonics = spec.get("hbHarmonics");
    if hb_period.is_some() || hb_harmonics.is_some() {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err("'pssPeriod'/'hbPeriod' are mutually exclusive; \
                 pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be \
                 given together"
                .to_string());
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err("'pssAutoPeriod'/'hbPeriod' are mutually exclusive; \
                 pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be \
                 given together"
                .to_string());
        }
    }
    match (hb_period, hb_harmonics) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(
            "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
             given together"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
             given together"
                .to_string(),
        ),
        (Some(period), Some(harmonics)) => {
            let text = experiment_number_value(period, "hbPeriod")?;
            // `experiment_number_value` already proved the text is a
            // finite number; the positivity bound is this pair's own.
            let seconds = text.parse::<f64>().unwrap_or(f64::NAN);
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err(format!("'hbPeriod' must be positive, found '{text}'"));
            }
            let harmonics_value = experiment_integer_value(harmonics, "hbHarmonics")?;
            if !(1..=10).contains(&harmonics_value) {
                // `experiment_integer_value` already proved the value
                // is a JSON number, so its stored text is available
                // for the named range refusal.
                let found = match harmonics {
                    JsonValue::Number(raw) => raw.as_str(),
                    _ => return Err("'hbHarmonics' must be an unsigned 64-bit integer".to_string()),
                };
                return Err(format!(
                    "'hbHarmonics' must be between 1 and 10, found '{found}'"
                ));
            }
            Ok(())
        }
    }
}

/// All-or-none optional `dcSource`/`dcStart`/`dcStop`/`dcStep` quad on
/// every kind, mutually exclusive with either PSS pair and with the HB
/// pair: all four absent is valid (the legacy non-DC measure,
/// byte-identical specs when both PSS pairs and the HB pair are also
/// absent); any DC key present alongside any driven key, then any
/// autonomous key, then any HB key is refused by name before the DC
/// quad's own pairing or values are examined --
/// `'pssPeriod'/'dcSource' are mutually exclusive;
/// pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not
/// be given together` (or the autonomous / HB analog). Every kind
/// branch calls this immediately after
/// [`experiment_validate_optional_hb_pair`], so the driven pair, the
/// driven/autonomous mutual exclusion, the autonomous pair, the
/// PSS/HB mutual exclusion, and the HB pair (pairing and values) all
/// win over the DC mutual exclusion, and the DC mutual exclusion wins
/// over the DC quad's pairing/value errors and over `persist`.
/// Any DC key present without all four is refused by name before any
/// DC value is examined, naming the first present key and the first
/// missing key in `dcSource`, `dcStart`, `dcStop`, `dcStep` order --
/// `'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and
/// dcStep must be given together`, mirroring
/// [`experiment_validate_optional_pss_pair`]'s pairing. When all four
/// keys are present, `dcSource` must be a string
/// ([`experiment_string_value`]'s `'dcSource' must be a string`) and
/// non-empty (`'dcSource' must be a non-empty string`, the
/// [`experiment_validate_optional_supply_pair`] precedent: `is_empty`
/// only, no trimming); `dcStart` and `dcStop` must be finite numbers
/// ([`experiment_number_value`]'s `'<key>' must be a finite number`);
/// and `dcStep` must be finite and positive (`'dcStep' must be
/// positive, found '<text>'`). The progression and point-count bounds
/// mirror the core DC sweep (`Circuit::dc_sweep_with_accuracy` in
/// `icstudio-spice`) as pure functions of the four values: with the
/// positive step required here, the core's
/// step-progresses-from-start-to-stop rule is `dcStop >= dcStart`
/// (equal start/stop is the core's single-point sweep and stays
/// valid; the core's descending sweeps with a negative step are
/// excluded by the positive-`dcStep` rule), refused with
/// `'dcStop' must be greater than or equal to 'dcStart' for a
/// positive 'dcStep', found dcStart '<text>' and dcStop '<text>'`,
/// naming the stored number texts; and the sweep point count,
/// counted with the core's own accumulation-and-clamp loop so
/// floating-point accumulation matches the core exactly, must not
/// exceed the core's 10000-point safety limit, refused with
/// `'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000
/// points, found dcStart '<text>', dcStop '<text>', dcStep '<text>'`.
/// A present `null` counts as present for the mutual exclusion and
/// the pairing and is then wrong-typed.
fn experiment_validate_optional_dc_quad(spec: &JsonValue) -> Result<(), String> {
    let source = spec.get("dcSource");
    let start = spec.get("dcStart");
    let stop = spec.get("dcStop");
    let step = spec.get("dcStep");
    let dc_present = source.is_some() || start.is_some() || stop.is_some() || step.is_some();
    if dc_present {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err("'pssPeriod'/'dcSource' are mutually exclusive; \
                 pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not be \
                 given together"
                .to_string());
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err("'pssAutoPeriod'/'dcSource' are mutually exclusive; \
                 pssAutoPeriod/pssAutoTimeStep and dcSource/dcStart/dcStop/dcStep must \
                 not be given together"
                .to_string());
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err("'hbPeriod'/'dcSource' are mutually exclusive; \
                 hbPeriod/hbHarmonics and dcSource/dcStart/dcStop/dcStep must not be \
                 given together"
                .to_string());
        }
    }
    let keys = [
        ("dcSource", source),
        ("dcStart", start),
        ("dcStop", stop),
        ("dcStep", step),
    ];
    if !dc_present {
        return Ok(());
    }
    if keys.iter().any(|(_, value)| value.is_none()) {
        let present = keys
            .iter()
            .find(|(_, value)| value.is_some())
            .map(|(name, _)| *name)
            .expect("a DC key is present");
        let missing = keys
            .iter()
            .find(|(_, value)| value.is_none())
            .map(|(name, _)| *name)
            .expect("a DC key is missing");
        return Err(format!(
            "'{present}' requires '{missing}'; dcSource, dcStart, dcStop and dcStep must be \
             given together"
        ));
    }
    let (source, start, stop, step) = (
        source.expect("all DC keys present"),
        start.expect("all DC keys present"),
        stop.expect("all DC keys present"),
        step.expect("all DC keys present"),
    );
    let name = experiment_string_value(source, "dcSource")?;
    if name.is_empty() {
        return Err("'dcSource' must be a non-empty string".to_string());
    }
    let start_text = experiment_number_value(start, "dcStart")?;
    let stop_text = experiment_number_value(stop, "dcStop")?;
    let step_text = experiment_number_value(step, "dcStep")?;
    // `experiment_number_value` already proved each text is a finite
    // number; the progression, positivity, and point-count bounds are
    // this quad's own (mirroring the core DC sweep, see above).
    let parsed = |text: &str| text.parse::<f64>().unwrap_or(f64::NAN);
    let (start_value, stop_value, step_value) =
        (parsed(start_text), parsed(stop_text), parsed(step_text));
    if !step_value.is_finite() || step_value <= 0.0 {
        return Err(format!("'dcStep' must be positive, found '{step_text}'"));
    }
    if !start_value.is_finite() || !stop_value.is_finite() || stop_value < start_value {
        return Err(format!(
            "'dcStop' must be greater than or equal to 'dcStart' for a positive \
             'dcStep', found dcStart '{start_text}' and dcStop '{stop_text}'"
        ));
    }
    // Count points with the core sweep's own accumulation-and-clamp
    // loop (`Circuit::dc_sweep_with_accuracy`), stopping at the core
    // safety limit, so the count matches the core exactly.
    let mut points = 0usize;
    let mut value = start_value;
    loop {
        points += 1;
        if points > 10_000 {
            return Err(format!(
                "'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000 points, \
                 found dcStart '{start_text}', dcStop '{stop_text}', dcStep '{step_text}'"
            ));
        }
        if value >= stop_value {
            break;
        }
        value += step_value;
        if value > stop_value {
            value = stop_value;
        }
    }
    Ok(())
}

/// Paired optional `tranStop`/`tranStep` on every kind, mutually
/// exclusive with either PSS pair, with the HB pair, and with the DC
/// quad: both absent is valid (the legacy non-tran measure,
/// byte-identical specs when every prior pair and quad is also
/// absent); any tran key present alongside any driven key, then any
/// autonomous key, then any HB key, then any DC key is refused by
/// name before the tran pair's own pairing or values are examined --
/// `'pssPeriod'/'tranStop' are mutually exclusive;
/// pssPeriod/pssTimeStep and tranStop/tranStep must not be given
/// together` (or the autonomous / HB / DC analog). Every kind branch
/// calls this immediately after
/// [`experiment_validate_optional_dc_quad`], so the driven pair, the
/// driven/autonomous mutual exclusion, the autonomous pair, the
/// PSS/HB mutual exclusion, the HB pair, the DC mutual exclusions,
/// and the DC quad (pairing and values) all win over the tran mutual
/// exclusion, and the tran mutual exclusion wins over the tran
/// pair's pairing/value errors and over `persist`. Exactly one tran
/// key present (with no prior-pair key) is refused by name before
/// either tran value is examined -- `'tranStop' requires 'tranStep';
/// tranStop and tranStep must be given together`, or the mirrored
/// wording -- mirroring [`experiment_validate_optional_pss_pair`]'s
/// pairing. When both keys are present, each must be a finite number
/// ([`experiment_number_value`]'s `'<key>' must be a finite number`)
/// and positive (`'<key>' must be positive, found '<text>'`, naming
/// the stored number text). The step-count bound then mirrors the
/// core fixed-step transient (`Circuit::transient_waveforms` in
/// `icstudio-spice`) exactly as a pure function of the two values:
/// the core's step count is `(stop / step).round()` and it refuses a
/// count of 0 or above 10000000 (`transient step count is out of
/// range`); the same two cases are refused here with
/// `'tranStop'/'tranStep' transient step count is out of range,
/// found tranStop '<text>', tranStep '<text>'`. No
/// `tranStep <= tranStop` rule beyond that core count is imposed, so
/// equal stop/step is valid and a step larger than the stop is valid
/// whenever the ratio still rounds to at least one step. A present
/// `null` counts as present for the mutual exclusion and the pairing
/// and is then wrong-typed.
fn experiment_validate_optional_tran_pair(spec: &JsonValue) -> Result<(), String> {
    let stop = spec.get("tranStop");
    let step = spec.get("tranStep");
    if stop.is_some() || step.is_some() {
        if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
            return Err("'pssPeriod'/'tranStop' are mutually exclusive; \
                 pssPeriod/pssTimeStep and tranStop/tranStep must not be \
                 given together"
                .to_string());
        }
        if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
            return Err("'pssAutoPeriod'/'tranStop' are mutually exclusive; \
                 pssAutoPeriod/pssAutoTimeStep and tranStop/tranStep must not be \
                 given together"
                .to_string());
        }
        if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
            return Err("'hbPeriod'/'tranStop' are mutually exclusive; \
                 hbPeriod/hbHarmonics and tranStop/tranStep must not be \
                 given together"
                .to_string());
        }
        if spec.get("dcSource").is_some()
            || spec.get("dcStart").is_some()
            || spec.get("dcStop").is_some()
            || spec.get("dcStep").is_some()
        {
            return Err("'dcSource'/'tranStop' are mutually exclusive; \
                 dcSource/dcStart/dcStop/dcStep and tranStop/tranStep must not be \
                 given together"
                .to_string());
        }
    }
    let (stop, step) = match (stop, step) {
        (None, None) => return Ok(()),
        (Some(_), None) => {
            return Err(
                "'tranStop' requires 'tranStep'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            );
        }
        (None, Some(_)) => {
            return Err(
                "'tranStep' requires 'tranStop'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            );
        }
        (Some(stop), Some(step)) => (stop, step),
    };
    let stop_text = experiment_number_value(stop, "tranStop")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is this pair's own.
    let stop_value = stop_text.parse::<f64>().unwrap_or(f64::NAN);
    if !stop_value.is_finite() || stop_value <= 0.0 {
        return Err(format!("'tranStop' must be positive, found '{stop_text}'"));
    }
    let step_text = experiment_number_value(step, "tranStep")?;
    let step_value = step_text.parse::<f64>().unwrap_or(f64::NAN);
    if !step_value.is_finite() || step_value <= 0.0 {
        return Err(format!("'tranStep' must be positive, found '{step_text}'"));
    }
    // The core fixed-step transient's own step count and bound
    // (`Circuit::transient_waveforms` in `icstudio-spice`): a rounded
    // count of 0 or above 10000000 is out of range there, and only
    // there -- a step larger than the stop (down to a rounded count
    // of 1) and equal stop/step are core-legal and stay valid here.
    let steps = (stop_value / step_value).round() as usize;
    if steps == 0 || steps > 10_000_000 {
        return Err(format!(
            "'tranStop'/'tranStep' transient step count is out of range, \
             found tranStop '{stop_text}', tranStep '{step_text}'"
        ));
    }
    Ok(())
}

/// Single optional `acFreq` on every kind, mutually exclusive with
/// either PSS pair, with the HB pair, with the DC quad, and with the
/// tran pair: absent is valid (the legacy non-AC measure,
/// byte-identical specs when every prior pair and quad is also
/// absent); any `acFreq` present alongside any driven key, then any
/// autonomous key, then any HB key, then any DC key, then any tran
/// key is refused by name before the `acFreq` value is examined --
/// `'pssPeriod'/'acFreq' are mutually exclusive;
/// pssPeriod/pssTimeStep and acFreq must not be given together` (or
/// the autonomous / HB / DC / tran analog). Every kind branch calls
/// this immediately after [`experiment_validate_optional_tran_pair`],
/// so the driven pair, the driven/autonomous mutual exclusion, the
/// autonomous pair, the PSS/HB mutual exclusion, the HB pair, the DC
/// mutual exclusions, the DC quad, the tran mutual exclusion, and the
/// tran pair (pairing, values, and step-count bound) all win over the
/// AC mutual exclusion, and the AC mutual exclusion wins over the
/// `acFreq` value, which wins over the noise mutual exclusion, the
/// `noiseFreq` value, and `persist`. When present, `acFreq` must be
/// a finite number ([`experiment_number_value`]'s `'acFreq' must be a
/// finite number` -- a present `null`, boolean, or string is
/// wrong-typed, and a number text such as `1e999` is non-finite) and
/// positive (`'acFreq' must be positive, found '<text>'`, naming the
/// stored number text). Those are the only numeric bounds: they
/// mirror the core AC frequency validation exactly
/// (`Circuit::ac`/`ac_at` and `ac_frequencies` in `icstudio-spice`
/// require a finite frequency with `0 < start <= stop` and refuse
/// non-finite or non-positive frequencies with `AC frequency must be
/// positive`; there is no frequency cap in the core, so none is
/// imposed here -- a single-frequency measure run built as
/// `start == stop == acFreq` satisfies the core's ordering bound by
/// construction). A present `null` counts as present for the mutual
/// exclusion and is then wrong-typed.
fn experiment_validate_optional_ac_freq(spec: &JsonValue) -> Result<(), String> {
    let Some(freq) = spec.get("acFreq") else {
        return Ok(());
    };
    if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
        return Err("'pssPeriod'/'acFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and acFreq must not be given together"
            .to_string());
    }
    if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
        return Err("'pssAutoPeriod'/'acFreq' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and acFreq must not be given together"
            .to_string());
    }
    if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
        return Err("'hbPeriod'/'acFreq' are mutually exclusive; \
             hbPeriod/hbHarmonics and acFreq must not be given together"
            .to_string());
    }
    if spec.get("dcSource").is_some()
        || spec.get("dcStart").is_some()
        || spec.get("dcStop").is_some()
        || spec.get("dcStep").is_some()
    {
        return Err("'dcSource'/'acFreq' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and acFreq must not be given together"
            .to_string());
    }
    if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
        return Err("'tranStop'/'acFreq' are mutually exclusive; \
             tranStop/tranStep and acFreq must not be given together"
            .to_string());
    }
    let text = experiment_number_value(freq, "acFreq")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is the core AC frequency bound (see
    // above).
    let frequency = text.parse::<f64>().unwrap_or(f64::NAN);
    if !frequency.is_finite() || frequency <= 0.0 {
        return Err(format!("'acFreq' must be positive, found '{text}'"));
    }
    Ok(())
}

/// Single optional `noiseFreq` on every kind, mutually exclusive with
/// either PSS pair, with the HB pair, with the DC quad, with the tran
/// pair, and with the AC frequency: absent is valid (the legacy
/// non-noise measure, byte-identical specs when every prior pair,
/// quad, and frequency is also absent); any `noiseFreq` present
/// alongside any driven key, then any autonomous key, then any HB
/// key, then any DC key, then any tran key, then `acFreq` is refused
/// by name before the `noiseFreq` value is examined --
/// `'pssPeriod'/'noiseFreq' are mutually exclusive;
/// pssPeriod/pssTimeStep and noiseFreq must not be given together`
/// (or the autonomous / HB / DC / tran / AC analog, the last naming
/// `'acFreq'/'noiseFreq'`). Every kind branch calls this immediately
/// after [`experiment_validate_optional_ac_freq`], so every earlier
/// check (including all tran and AC errors) wins over the noise
/// mutual exclusion, and the noise mutual exclusion wins over the
/// `noiseFreq` value and over `persist`. When present, `noiseFreq`
/// must be a finite number ([`experiment_number_value`]'s
/// `'noiseFreq' must be a finite number` -- a present `null`,
/// boolean, or string is wrong-typed, and a number text such as
/// `1e999` is non-finite) and positive (`'noiseFreq' must be
/// positive, found '<text>'`, naming the stored number text). Those
/// are the only numeric bounds: they mirror the core noise frequency
/// validation exactly (`Circuit::noise`/`noise_with_parameters` in
/// `icstudio-spice` feed the same `ac_frequencies` the AC analysis
/// uses, which requires finite frequencies with `0 < start <= stop`
/// and at least one point, and refuses non-finite or non-positive
/// frequencies; there is no frequency cap in the core, so none is
/// imposed here -- a single-frequency measure run built as
/// `start == stop == noiseFreq` with one point satisfies the core's
/// ordering and point-count bounds by construction). The measure
/// value is the documented invented-but-precise noise definition:
/// the output-referred noise density at the measure node at that one
/// frequency, `sqrt(psd)` in V/sqrt(Hz) of the stored `outputDensity`
/// PSD in V^2/Hz (`icstudio_spice::noise_node_density`); a
/// multi-point density trace carries no defined measure value (the
/// helper invents no interpolation or point selection) and is
/// refused by name there. A present `null` counts as present for the
/// mutual exclusion and is then wrong-typed.
fn experiment_validate_optional_noise_freq(spec: &JsonValue) -> Result<(), String> {
    let Some(freq) = spec.get("noiseFreq") else {
        return Ok(());
    };
    if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
        return Err("'pssPeriod'/'noiseFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and noiseFreq must not be given together"
            .to_string());
    }
    if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
        return Err("'pssAutoPeriod'/'noiseFreq' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and noiseFreq must not be given together"
            .to_string());
    }
    if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
        return Err("'hbPeriod'/'noiseFreq' are mutually exclusive; \
             hbPeriod/hbHarmonics and noiseFreq must not be given together"
            .to_string());
    }
    if spec.get("dcSource").is_some()
        || spec.get("dcStart").is_some()
        || spec.get("dcStop").is_some()
        || spec.get("dcStep").is_some()
    {
        return Err("'dcSource'/'noiseFreq' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and noiseFreq must not be given together"
            .to_string());
    }
    if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
        return Err("'tranStop'/'noiseFreq' are mutually exclusive; \
             tranStop/tranStep and noiseFreq must not be given together"
            .to_string());
    }
    if spec.get("acFreq").is_some() {
        return Err("'acFreq'/'noiseFreq' are mutually exclusive; \
             acFreq and noiseFreq must not be given together"
            .to_string());
    }
    let text = experiment_number_value(freq, "noiseFreq")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is the core noise frequency bound
    // (see above).
    let frequency = text.parse::<f64>().unwrap_or(f64::NAN);
    if !frequency.is_finite() || frequency <= 0.0 {
        return Err(format!("'noiseFreq' must be positive, found '{text}'"));
    }
    Ok(())
}

/// Optional per-mode trajectory-steps key (`pacSteps`/`pxfSteps`/
/// `pnoiseSteps`): an unsigned integer in `0..=20000` through
/// [`experiment_integer_value`] (`'<label>' must be an unsigned
/// 64-bit integer` for a present string, `null`, boolean,
/// non-finite number text such as `1e999`, negative, or
/// non-integer number), with an integral out-of-range value refused
/// as `'<label>' must be between 0 and 20000, found '<text>'` (the
/// harmonics/points range wording), and with the floor mirrored
/// from the core's `PacTrajectory::validate` in `icstudio-spice`'s
/// `pac` module (also the `Pnoise` trajectory validation): `0`
/// selects the HB trajectory and is always floor-valid, while a
/// positive count must be at least `4*H + 1` for the same spec's
/// mode harmonics `H` -- refused as `'<label>' must be 0 or at
/// least <minimum> (4*<harmonics label> + 1), found '<text>'`.
/// Callers invoke this only after their mode grouping and existing
/// values (including that mode's harmonics, already proved in
/// `1..=10`) have passed, so the floor check is skipped whenever
/// the mode harmonics are absent (the grouping refusal fires
/// first). When the mode's autonomous key is `true` the caller
/// passes `enforce_floor: false`: the integer/range checks above
/// still run, but the `4*H + 1` floor is deferred to the core at
/// the solved period (core-owned), so an autonomous spec with a
/// positive steps count below the floor passes this validator.
fn experiment_validate_trajectory_steps(
    steps: &JsonValue,
    label: &str,
    harmonics_label: &str,
    harmonics: u64,
    enforce_floor: bool,
) -> Result<(), String> {
    let steps_value = experiment_integer_value(steps, label)?;
    // `experiment_integer_value` already proved the value is a
    // JSON number, so its stored text is available for the named
    // range/floor refusals (the harmonics/points precedent).
    let found = match steps {
        JsonValue::Number(raw) => raw.as_str(),
        _ => return Err(format!("'{label}' must be an unsigned 64-bit integer")),
    };
    if steps_value > 20_000 {
        return Err(format!(
            "'{label}' must be between 0 and 20000, found '{found}'"
        ));
    }
    if enforce_floor && steps_value > 0 {
        let minimum = 4 * harmonics + 1;
        if steps_value < minimum {
            return Err(format!(
                "'{label}' must be 0 or at least {minimum} \
                 (4*{harmonics_label} + 1), found '{found}'"
            ));
        }
    }
    Ok(())
}

/// Optional per-mode autonomous key (`pacAutonomous`/`pxfAutonomous`/
/// `pnoiseAutonomous`), validated after its mode's values (within
/// PNoise, after the referral values) and before its steps values:
/// absent and explicit `false` are valid legacy; a present value
/// must be a JSON boolean through [`experiment_bool_value`]
/// (`'<autonomous label>' must be a boolean`, the `persist`
/// wording style -- a present `1`, `"true"`, `null`, array, or
/// object is wrong-typed). `true` requires the mode's steps key
/// present and positive: absent or `0` is refused with
/// `'<autonomous label>' requires '<steps label>';
/// <autonomous label> is true while <steps label> is absent or
/// 0, <steps label> must be present and positive when
/// <autonomous label> is true`. The steps-required rule reads
/// the steps integer through [`experiment_integer_value`], so a
/// wrong-typed steps value names the usual unsigned-integer
/// refusal here (identical wording to the steps stage); a
/// positive count below the `4*H + 1` floor passes this stage
/// and, for autonomous runs, the floor itself is deferred to
/// the core (see [`experiment_validate_trajectory_steps`]).
fn experiment_validate_autonomous_steps_required(
    autonomous: Option<&JsonValue>,
    autonomous_label: &str,
    steps: Option<&JsonValue>,
    steps_label: &str,
) -> Result<(), String> {
    let Some(value) = autonomous else {
        return Ok(());
    };
    if !experiment_bool_value(value, autonomous_label)? {
        return Ok(());
    }
    let required = || {
        format!(
            "'{autonomous_label}' requires '{steps_label}'; \
             {autonomous_label} is true while {steps_label} is absent or 0, \
             {steps_label} must be present and positive when {autonomous_label} is true"
        )
    };
    let Some(steps) = steps else {
        return Err(required());
    };
    if experiment_integer_value(steps, steps_label)? == 0 {
        return Err(required());
    }
    Ok(())
}

/// Relative tolerance of the mirrored PAC DC-crossing rejection:
/// the core's `PAC_DC_CROSSING_REL_TOL` in `icstudio-spice`'s `pac`
/// module, copied exactly (the validator cannot depend on spice,
/// which already depends on this crate; the PXF precedent).
const PAC_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// Required-together PAC keys (plus the optional input-source key) on
/// every kind, mutually exclusive with every prior measure selection:
/// all PAC keys (including `pacSteps`) absent is valid (the legacy
/// non-PAC measure, byte-identical
/// specs when every prior selection is also absent); any PAC key
/// present alongside any driven key, then any autonomous key, then
/// any HB key, then any DC key, then any tran key, then `acFreq`,
/// then `noiseFreq` is refused by name before the PAC grouping or any
/// PAC value is examined (`'pssPeriod'/'pacPeriod' are mutually
/// exclusive; pssPeriod/pssTimeStep and
/// pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource
/// must not be given together`, or the autonomous / HB / DC / tran /
/// AC / noise analog, the last two naming `acFreq` / `noiseFreq`
/// against the full PAC key list). Every kind branch calls this
/// immediately after [`experiment_validate_optional_noise_freq`], so
/// every earlier check (including all tran, AC, and noise errors)
/// wins over the PAC mutual exclusion -- in particular a `noiseFreq`
/// error wins over a PAC/noise mutual-exclusion refusal -- the PAC
/// mutual exclusion wins over the PAC grouping, the PAC values, the
/// PXF and PNoise checks, and `persist`, and the PAC values win
/// over `persist`. The five keys
/// `pacPeriod`, `pacHarmonics`, `pacStartFrequency`,
/// `pacStopFrequency`, and `pacPoints` must be given together: any
/// of them present without all five -- and `pacInputSource` alone,
/// which counts as PAC presence, and `pacAutonomous` alone, which
/// likewise counts as PAC presence without satisfying the group --
/// is refused by name before any PAC
/// value is examined, naming the first present key and the first
/// missing key in `pacPeriod`, `pacHarmonics`, `pacStartFrequency`,
/// `pacStopFrequency`, `pacPoints`, `pacInputSource`,
/// `pacAutonomous`, `pacSteps` order (a
/// present `null` counts as present for the mutual exclusion and the
/// grouping and is then wrong-typed) -- `'<present>' requires
/// '<missing>'; pacPeriod, pacHarmonics, pacStartFrequency,
/// pacStopFrequency and pacPoints must be given together`, mirroring
/// [`experiment_validate_optional_dc_quad`]'s voice. When all five
/// keys are present, `pacPeriod` must be a finite number
/// ([`experiment_number_value`]'s `'pacPeriod' must be a finite
/// number`) and positive (`'pacPeriod' must be positive, found
/// '<text>'`, naming the stored number text); `pacHarmonics` must be
/// an integer in `1..=10` through [`experiment_integer_value`]
/// (`'pacHarmonics' must be an unsigned 64-bit integer` for a present
/// string, `null`, boolean, non-finite number text such as `1e999`,
/// or non-integer number), with an integral out-of-range value
/// refused as `'pacHarmonics' must be between 1 and 10, found
/// '<text>'` (the `hbHarmonics` range wording); `pacStartFrequency`
/// and `pacStopFrequency` must each be finite (`'<key>' must be a
/// finite number`) and positive (`'<key>' must be positive, found
/// '<text>'`); and `pacPoints` must be an integer in `1..=64`
/// (`'pacPoints' must be an unsigned 64-bit integer`), with an
/// integral out-of-range value refused as `'pacPoints' must be
/// between 1 and 64, found '<text>'`. The optional sixth key
/// `pacInputSource` must, when present, be a string
/// (`'pacInputSource' must be a string`); any string -- including
/// `""` and whitespace-only text, kept verbatim -- is stored
/// untouched, and an absent, empty, or whitespace-only source is the
/// core's `resolve()` default (the first independent source) at run
/// time, so no non-empty rule is imposed here. The progression bound
/// mirrors the core's `ac_frequencies` (`0 < start <= stop`) as a pure
/// function of the two stored frequencies (each already proved
/// finite and positive above): `pacStopFrequency` must not be less
/// than `pacStartFrequency`, refused with `'pacStopFrequency' must
/// be greater than or equal to 'pacStartFrequency', found
/// pacStartFrequency '<start text>' and pacStopFrequency '<stop
/// text>'` in the DC progression voice. The optional
/// `pacAutonomous` key (after `pacInputSource`, before
/// `pacSteps`) must, when present, be a boolean
/// (`'pacAutonomous' must be a boolean`, the `persist` wording
/// style); explicit `false` is valid legacy. It is validated
/// after the PAC values below and before `pacSteps` (see
/// [`experiment_validate_autonomous_steps_required`]): `true`
/// requires `pacSteps` present and positive. The DC-crossing
/// rejection IS mirrored here (absent/`false` autonomous),
/// because it is a pure function of the stored
/// values: the swept input frequencies are the core
/// `ac_frequencies` log-spaced vector over
/// `pacStartFrequency..=pacStopFrequency` at `pacPoints` points
/// (endpoints exact; a single point is the start), reconstructed
/// exactly as the core builds it, and each frequency is refused
/// when it lands on a DC crossing `f_in + k*f0 = 0` for some
/// `|k| <= pacHarmonics` within the core's relative tolerance
/// [`PAC_DC_CROSSING_REL_TOL`] (`1e-9` of the larger of the two
/// compared frequencies, `f0 = 1/pacPeriod`) -- refused with
/// `'pacStartFrequency'/'pacStopFrequency' must not cross DC at a
/// sideband, found pacPeriod '<text>', pacStartFrequency '<text>'
/// and pacStopFrequency '<text>': input frequency <freq:e> Hz
/// crosses DC at sideband k = <k> (f_in + k*f0 = 0 within relative
/// tolerance 1e-9, f0 = <f0:e> Hz, harmonics = <H>)`, after the
/// progression bound -- but SKIPPED when `pacAutonomous` is
/// `true` (the stored `pacPeriod` is then only the autonomous
/// period guess; the core's `rho >= 0.03` guard at the solved
/// period owns the crossing bound, and its steps floor
/// `4H + 1` and work cap likewise stay core-at-run: this
/// validator range-checks steps when present, so autonomous
/// `pacSteps:3` at `pacHarmonics:5` passes here and the core
/// names the floor at run time). NOT mirrored (core-at-run, needing the
/// circuit): the graded work cap
/// (`points * ((2H + 1) * n)^3 <= 2e9`, which needs the circuit
/// unknown count `n`, as does the shared HB block cap); the core's
/// `PacOptions::validate` enforces that bound at run time, named
/// through the simulate arm channels.
/// The measure value is the documented invented-but-precise PAC
/// definition: the `k = 0` sideband magnitude at the measure node at
/// the first input frequency -- `start_frequency` by the
/// `ac_frequencies` construction -- read from the PAC summary
/// sweep's `<node>|mag|` preview first sample
/// (`icstudio_spice::pac_k0_node_magnitude`); the preview is
/// multi-point by design and the first sample is defined at every
/// point count, so no single-point bound applies. The optional
/// `pacAutonomous` key counts as PAC presence for the mutual
/// exclusion, does not satisfy the required group, and with
/// `true` selects the autonomous trajectory (stored `pacPeriod`
/// the guess; the existing measure helper then reads the
/// autonomous summary). The optional
/// `pacSteps` key counts as PAC presence for the mutual exclusion,
/// does not join the required-together group, and is validated
/// last within the group (see
/// [`experiment_validate_trajectory_steps`]): absent/`0` is the HB
/// trajectory (byte-identical legacy when absent), a positive
/// count is the driven-PSS trajectory at that many steps.
fn experiment_validate_optional_pac_keys(spec: &JsonValue) -> Result<(), String> {
    /// Stored-spec spelling of the optional PAC key group as it
    /// appears in the mutual-exclusion refusals. The legacy
    /// spelling is kept byte-identical when no add-on key is
    /// present; a present `pacAutonomous` gains `/pacAutonomous`
    /// after `pacInputSource`, and a present `pacSteps` gains
    /// `/pacSteps` last (both present gain both segments in that
    /// order).
    const PAC_KEYS: &str = "pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
                            pacPoints/pacInputSource";
    let mut pac_keys = PAC_KEYS.to_string();
    if spec.get("pacAutonomous").is_some() {
        pac_keys.push_str("/pacAutonomous");
    }
    if spec.get("pacSteps").is_some() {
        pac_keys.push_str("/pacSteps");
    }
    let keys = [
        ("pacPeriod", spec.get("pacPeriod")),
        ("pacHarmonics", spec.get("pacHarmonics")),
        ("pacStartFrequency", spec.get("pacStartFrequency")),
        ("pacStopFrequency", spec.get("pacStopFrequency")),
        ("pacPoints", spec.get("pacPoints")),
        ("pacInputSource", spec.get("pacInputSource")),
        ("pacAutonomous", spec.get("pacAutonomous")),
        ("pacSteps", spec.get("pacSteps")),
    ];
    if keys.iter().all(|(_, value)| value.is_none()) {
        return Ok(());
    }
    if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
        return Err(format!(
            "'pssPeriod'/'pacPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and {pac_keys} must not be given together"
        ));
    }
    if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
        return Err(format!(
            "'pssAutoPeriod'/'pacPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and {pac_keys} must not be given together"
        ));
    }
    if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
        return Err(format!(
            "'hbPeriod'/'pacPeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and {pac_keys} must not be given together"
        ));
    }
    if spec.get("dcSource").is_some()
        || spec.get("dcStart").is_some()
        || spec.get("dcStop").is_some()
        || spec.get("dcStep").is_some()
    {
        return Err(format!(
            "'dcSource'/'pacPeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and {pac_keys} must not be given together"
        ));
    }
    if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
        return Err(format!(
            "'tranStop'/'pacPeriod' are mutually exclusive; \
             tranStop/tranStep and {pac_keys} must not be given together"
        ));
    }
    if spec.get("acFreq").is_some() {
        return Err(format!(
            "'acFreq'/'pacPeriod' are mutually exclusive; \
             acFreq and {pac_keys} must not be given together"
        ));
    }
    if spec.get("noiseFreq").is_some() {
        return Err(format!(
            "'noiseFreq'/'pacPeriod' are mutually exclusive; \
             noiseFreq and {pac_keys} must not be given together"
        ));
    }
    // The five required keys are all-or-none; `pacInputSource` alone
    // still counts as present (it is the last entry of `keys`), so it
    // names itself against the first missing required key.
    let required = &keys[..5];
    if required.iter().any(|(_, value)| value.is_none()) {
        let present = keys
            .iter()
            .find(|(_, value)| value.is_some())
            .map(|(name, _)| *name)
            .expect("a PAC key is present");
        let missing = required
            .iter()
            .find(|(_, value)| value.is_none())
            .map(|(name, _)| *name)
            .expect("a required PAC key is missing");
        return Err(format!(
            "'{present}' requires '{missing}'; pacPeriod, pacHarmonics, \
             pacStartFrequency, pacStopFrequency and pacPoints must be given together"
        ));
    }
    let period = keys[0].1.expect("all required PAC keys present");
    let harmonics = keys[1].1.expect("all required PAC keys present");
    let start = keys[2].1.expect("all required PAC keys present");
    let stop = keys[3].1.expect("all required PAC keys present");
    let points = keys[4].1.expect("all required PAC keys present");
    let period_text = experiment_number_value(period, "pacPeriod")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is the core PAC period bound.
    let period_value = period_text.parse::<f64>().unwrap_or(f64::NAN);
    if !period_value.is_finite() || period_value <= 0.0 {
        return Err(format!(
            "'pacPeriod' must be positive, found '{period_text}'"
        ));
    }
    let harmonics_value = experiment_integer_value(harmonics, "pacHarmonics")?;
    if !(1..=10).contains(&harmonics_value) {
        // `experiment_integer_value` already proved the value is a
        // JSON number, so its stored text is available for the named
        // range refusal (the `hbHarmonics` precedent).
        let found = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => return Err("'pacHarmonics' must be an unsigned 64-bit integer".to_string()),
        };
        return Err(format!(
            "'pacHarmonics' must be between 1 and 10, found '{found}'"
        ));
    }
    let start_text = experiment_number_value(start, "pacStartFrequency")?;
    let start_value = start_text.parse::<f64>().unwrap_or(f64::NAN);
    if !start_value.is_finite() || start_value <= 0.0 {
        return Err(format!(
            "'pacStartFrequency' must be positive, found '{start_text}'"
        ));
    }
    let stop_text = experiment_number_value(stop, "pacStopFrequency")?;
    let stop_value = stop_text.parse::<f64>().unwrap_or(f64::NAN);
    if !stop_value.is_finite() || stop_value <= 0.0 {
        return Err(format!(
            "'pacStopFrequency' must be positive, found '{stop_text}'"
        ));
    }
    let points_value = experiment_integer_value(points, "pacPoints")?;
    if !(1..=64).contains(&points_value) {
        let found = match points {
            JsonValue::Number(raw) => raw.as_str(),
            _ => return Err("'pacPoints' must be an unsigned 64-bit integer".to_string()),
        };
        return Err(format!(
            "'pacPoints' must be between 1 and 64, found '{found}'"
        ));
    }
    // The optional sixth key: a string when present (any string,
    // kept verbatim -- absent/empty/whitespace resolves to the
    // core default at run time; see the doc comment above).
    if let Some(source) = keys[5].1 {
        experiment_string_value(source, "pacInputSource")?;
    }
    // The `ac_frequencies` progression bound (each bound already
    // proved finite and positive above), in the DC progression voice.
    if stop_value < start_value {
        return Err(format!(
            "'pacStopFrequency' must be greater than or equal to \
             'pacStartFrequency', found pacStartFrequency '{start_text}' \
             and pacStopFrequency '{stop_text}'"
        ));
    }
    // Provisional pure-value read for the DC skip below: only an
    // actual boolean `true` skips the guess-period mirror. The
    // autonomous key's boolean shape is validated at its own
    // stage after the mode values (see below), so a wrong-typed
    // value still runs this mirror first.
    let autonomous_is_true = matches!(keys[6].1, Some(JsonValue::Bool(true)));
    // The DC-crossing rejection, mirrored exactly (see the doc
    // comment; skipped when autonomous, the solved period owning
    // it): reconstruct the core's log-spaced input-frequency
    // vector (endpoints exact; a single point is the start), then
    // refuse any frequency landing on `f_in + k*f0 = 0` within the
    // core's relative tolerance.
    if !autonomous_is_true {
        let points_count = points_value as usize;
        let frequencies: Vec<f64> = if points_count == 1 {
            vec![start_value]
        } else {
            let ratio = stop_value / start_value;
            (0..points_count)
                .map(|index| {
                    if index == 0 {
                        start_value
                    } else if index == points_count - 1 {
                        stop_value
                    } else {
                        start_value * ratio.powf(index as f64 / (points_count - 1) as f64)
                    }
                })
                .collect()
        };
        let f0 = 1.0 / period_value;
        for frequency in &frequencies {
            for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                let crossing = -(k as f64) * f0;
                let tolerance = PAC_DC_CROSSING_REL_TOL * frequency.abs().max(crossing.abs());
                if (frequency - crossing).abs() <= tolerance {
                    return Err(format!(
                        "'pacStartFrequency'/'pacStopFrequency' must not cross DC at a \
                     sideband, found pacPeriod '{period_text}', pacStartFrequency \
                     '{start_text}' and pacStopFrequency '{stop_text}': input \
                     frequency {frequency:e} Hz crosses DC at sideband k = {k} \
                     (f_in + k*f0 = 0 within relative tolerance \
                     {PAC_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, harmonics = \
                     {harmonics_value})"
                    ));
                }
            }
        }
    }
    // The optional autonomous values, after the PAC values
    // (including the DC mirror above when not autonomous) and
    // before the steps values.
    experiment_validate_autonomous_steps_required(
        keys[6].1,
        "pacAutonomous",
        keys[7].1,
        "pacSteps",
    )?;
    // The optional trajectory-steps key, last within the PAC group
    // (its floor is deferred to the core when autonomous).
    if let Some(steps) = keys[7].1 {
        experiment_validate_trajectory_steps(
            steps,
            "pacSteps",
            "pacHarmonics",
            harmonics_value,
            !autonomous_is_true,
        )?;
    }
    Ok(())
}

/// Relative tolerance of the mirrored PXF DC-crossing rejection:
/// the core's `PAC_DC_CROSSING_REL_TOL` in `icstudio-spice`'s `pac`
/// module, copied exactly (the validator cannot depend on spice,
/// which already depends on this crate).
const PXF_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// Required-together PXF keys on every kind, mutually exclusive with
/// every prior measure selection: all PXF keys (including
/// `pxfSteps`) absent is valid (the
/// legacy non-PXF measure, byte-identical specs when every prior
/// selection is also absent); any PXF key present alongside any
/// driven key, then any autonomous key, then any HB key, then any
/// DC key, then any tran key, then `acFreq`, then `noiseFreq`, then
/// any PAC key is refused by name before the PXF grouping or any
/// PXF value is examined (`'pssPeriod'/'pxfPeriod' are mutually
/// exclusive; pssPeriod/pssTimeStep and
/// pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints
/// must not be given together`, or the autonomous / HB / DC / tran /
/// AC / noise / PAC analog, the last naming `pacPeriod` against the
/// full PXF key list). Every kind branch calls this immediately
/// after [`experiment_validate_optional_pac_keys`], so every earlier
/// check (including all tran, AC, noise, and PAC errors -- a PAC
/// error wins over a PXF/PAC mutual-exclusion refusal) wins over
/// the PXF mutual exclusion, the PXF mutual exclusion wins over the
/// PXF grouping, the PXF values, the PNoise checks, and `persist`,
/// and the PXF values win over `persist`. The six keys `pxfPeriod`, `pxfHarmonics`,
/// `pxfInputSources`, `pxfStartFrequency`, `pxfStopFrequency`, and
/// `pxfPoints` must be given together: any of them present without
/// all six -- and `pxfAutonomous` alone, which counts as PXF
/// presence without satisfying the group -- is refused by name
/// before any PXF value is examined,
/// naming the first present key and the first missing key in that
/// order (`pxfPeriod` ... `pxfPoints`, `pxfAutonomous`, `pxfSteps`)
/// (a present `null` counts as present for the mutual
/// exclusion and the grouping and is then wrong-typed) --
/// `'<present>' requires '<missing>'; pxfPeriod, pxfHarmonics,
/// pxfInputSources, pxfStartFrequency, pxfStopFrequency and
/// pxfPoints must be given together`, mirroring
/// [`experiment_validate_optional_pac_keys`]'s and the DC quad's
/// voice. When all six keys are present, `pxfPeriod` must be a
/// finite number ([`experiment_number_value`]'s `'pxfPeriod' must
/// be a finite number`) and positive (`'pxfPeriod' must be
/// positive, found '<text>'`, naming the stored number text);
/// `pxfHarmonics` must be an integer in `1..=10` through
/// [`experiment_integer_value`] (`'pxfHarmonics' must be an
/// unsigned 64-bit integer` for a present string, `null`, boolean,
/// non-finite number text such as `1e999`, or non-integer number),
/// with an integral out-of-range value refused as
/// `'pxfHarmonics' must be between 1 and 10, found '<text>'` (the
/// `pacHarmonics` range wording); `pxfInputSources` must be a JSON
/// array ([`experiment_array_value`]'s `'pxfInputSources' must be
/// an array`) of strings (each element through
/// [`experiment_string_value`] with its index label,
/// `'pxfInputSources[<i>]' must be a string`), with no blank entry
/// (`'<i>' must be a non-blank string` with the indexed label --
/// the core's blank rule exactly: `trim().is_empty()`, so `""` and
/// whitespace-only entries are refused while any other string is
/// kept verbatim, matching `PxfOptions::validate` in
/// `icstudio-spice`'s `pac` module), between 1 and 8 entries
/// (`'pxfInputSources' must contain between 1 and 8 entries, found
/// '<count>'`), and no duplicate probe (`'pxfInputSources'
/// contains duplicate probe '<name>' at indices <earlier> and
/// <later>` -- the core's duplicate rule exactly: verbatim string
/// equality, no trimming and no case folding, so `"VPROBE"` and
/// `"VPROBE "` are distinct here and at run time, and the core's
/// check order -- blank entries, then count, then duplicates -- is
/// mirrored after the element type check); `pxfStartFrequency`
/// and `pxfStopFrequency` must each be finite (`'<key>' must be a
/// finite number`) and positive (`'<key>' must be positive, found
/// '<text>'`); and `pxfPoints` must be an integer in `1..=64`
/// (`'pxfPoints' must be an unsigned 64-bit integer`), with an
/// integral out-of-range value refused as `'pxfPoints' must be
/// between 1 and 64, found '<text>'` (the `pacPoints` wording).
/// The progression bound mirrors the core `ac_frequencies` rule
/// `0 < start <= stop` as a pure function of the two stored
/// frequencies (each already proved finite and positive above):
/// `pxfStopFrequency` must not be less than `pxfStartFrequency`,
/// refused with `'pxfStopFrequency' must be greater than or equal
/// to 'pxfStartFrequency', found pxfStartFrequency '<start text>'
/// and pxfStopFrequency '<stop text>'` in the PAC progression
/// voice. The optional `pxfAutonomous` key (after `pxfPoints`,
/// before `pxfSteps`) must, when present, be a boolean
/// (`'pxfAutonomous' must be a boolean`, the `persist` wording
/// style); explicit `false` is valid legacy, and `true` requires
/// `pxfSteps` present and positive (validated after the PXF
/// values, before the steps values; see
/// [`experiment_validate_autonomous_steps_required`]). The
/// DC-crossing rejection IS mirrored here (absent/`false`
/// autonomous), because it
/// is a pure function of the stored values: the swept input
/// frequencies are the core `ac_frequencies` log-spaced vector over
/// `pxfStartFrequency..=pxfStopFrequency` at `pxfPoints` points
/// (endpoints exact; a single point is the start), reconstructed
/// exactly as the core builds it, and each frequency is refused
/// when it lands on a DC crossing `f_in + k*f0 = 0` for some
/// `|k| <= pxfHarmonics` within the core's relative tolerance
/// [`PXF_DC_CROSSING_REL_TOL`] (`1e-9` of the larger of the two
/// compared frequencies, `f0 = 1/pxfPeriod`) -- refused with
/// `'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a
/// sideband, found pxfPeriod '<text>', pxfStartFrequency '<text>'
/// and pxfStopFrequency '<text>': input frequency <freq:e> Hz
/// crosses DC at sideband k = <k> (f_in + k*f0 = 0 within relative
/// tolerance 1e-9, f0 = <f0:e> Hz, harmonics = <H>)`, after the
/// progression bound -- but SKIPPED when `pxfAutonomous` is
/// `true` (stored `pxfPeriod` then only the autonomous period
/// guess; the core's `rho >= 0.03` guard at the solved period
/// owns the crossing bound, and its steps floor `4H + 1` and
/// work cap likewise stay core-at-run: this validator
/// range-checks steps when present, so autonomous `pxfSteps:3`
/// at `pxfHarmonics:5` passes here and the core names the floor
/// at run time). NOT mirrored (core-at-run, needing the
/// circuit): the graded TOTAL work cap
/// (`probes * points * ((2H + 1) * n)^3 <= 2e9`, needing the
/// circuit unknown count `n`, as does the shared HB block cap
/// `(2H + 1) * n <= 900`) and the probe-existence check (each
/// named probe must be an independent source of the bound
/// circuit); `PxfOptions::validate` and bound-circuit resolution
/// enforce those at run time, named through the simulate arm
/// channels. The measure value is the documented
/// invented-but-precise PXF definition: the FIRST probe's `k = 0`
/// sideband magnitude at the measure node at the first input
/// frequency -- `pxfStartFrequency` by the `ac_frequencies`
/// construction -- read from the PXF summary sweep's
/// `<node>|mag|` preview first sample
/// (`icstudio_spice::pxf_first_k0_node_magnitude`); the preview is
/// the first probe's `k = 0` preview only by the landed contract
/// and is multi-point by design, so the first sample is defined at
/// every point count and no single-point bound applies. The
/// optional `pxfAutonomous` key counts as PXF presence for the
/// mutual exclusion (and `pacAutonomous`/`pacSteps` as PAC
/// presence in the PAC-cross refusal), does not satisfy the
/// required group, and with `true` selects the autonomous
/// trajectory (stored `pxfPeriod` the guess; the existing
/// measure helper then reads the autonomous summary). The
/// optional `pxfSteps` key counts as PXF presence for the mutual
/// exclusion, does not join the required-together group, and is
/// validated last within the group (see
/// [`experiment_validate_trajectory_steps`]): absent/`0` is the HB
/// trajectory (byte-identical legacy when absent), a positive
/// count is the driven-PSS trajectory at that many steps.
fn experiment_validate_optional_pxf_keys(spec: &JsonValue) -> Result<(), String> {
    /// Stored-spec spelling of the PXF key group as it appears in
    /// the mutual-exclusion refusals. The legacy spelling is kept
    /// byte-identical when no add-on key is present; a present
    /// `pxfAutonomous` gains `/pxfAutonomous` after `pxfPoints`,
    /// and a present `pxfSteps` gains `/pxfSteps` last. The PAC
    /// group spelling in the PAC-cross refusal follows the same
    /// rule for `pacAutonomous`/`pacSteps`.
    const PXF_KEYS: &str = "pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/\
                            pxfStopFrequency/pxfPoints";
    const PAC_KEYS: &str = "pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
                            pacPoints/pacInputSource";
    let mut pxf_keys = PXF_KEYS.to_string();
    if spec.get("pxfAutonomous").is_some() {
        pxf_keys.push_str("/pxfAutonomous");
    }
    if spec.get("pxfSteps").is_some() {
        pxf_keys.push_str("/pxfSteps");
    }
    let mut pac_keys = PAC_KEYS.to_string();
    if spec.get("pacAutonomous").is_some() {
        pac_keys.push_str("/pacAutonomous");
    }
    if spec.get("pacSteps").is_some() {
        pac_keys.push_str("/pacSteps");
    }
    let keys = [
        ("pxfPeriod", spec.get("pxfPeriod")),
        ("pxfHarmonics", spec.get("pxfHarmonics")),
        ("pxfInputSources", spec.get("pxfInputSources")),
        ("pxfStartFrequency", spec.get("pxfStartFrequency")),
        ("pxfStopFrequency", spec.get("pxfStopFrequency")),
        ("pxfPoints", spec.get("pxfPoints")),
        ("pxfAutonomous", spec.get("pxfAutonomous")),
        ("pxfSteps", spec.get("pxfSteps")),
    ];
    if keys.iter().all(|(_, value)| value.is_none()) {
        return Ok(());
    }
    if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
        return Err(format!(
            "'pssPeriod'/'pxfPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
        return Err(format!(
            "'pssAutoPeriod'/'pxfPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
        return Err(format!(
            "'hbPeriod'/'pxfPeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("dcSource").is_some()
        || spec.get("dcStart").is_some()
        || spec.get("dcStop").is_some()
        || spec.get("dcStep").is_some()
    {
        return Err(format!(
            "'dcSource'/'pxfPeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
        return Err(format!(
            "'tranStop'/'pxfPeriod' are mutually exclusive; \
             tranStop/tranStep and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("acFreq").is_some() {
        return Err(format!(
            "'acFreq'/'pxfPeriod' are mutually exclusive; \
             acFreq and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("noiseFreq").is_some() {
        return Err(format!(
            "'noiseFreq'/'pxfPeriod' are mutually exclusive; \
             noiseFreq and {pxf_keys} must not be given together"
        ));
    }
    if spec.get("pacPeriod").is_some()
        || spec.get("pacHarmonics").is_some()
        || spec.get("pacStartFrequency").is_some()
        || spec.get("pacStopFrequency").is_some()
        || spec.get("pacPoints").is_some()
        || spec.get("pacInputSource").is_some()
        || spec.get("pacAutonomous").is_some()
        || spec.get("pacSteps").is_some()
    {
        return Err(format!(
            "'pacPeriod'/'pxfPeriod' are mutually exclusive; \
             {pac_keys} and {pxf_keys} must not be given together"
        ));
    }
    // The six required keys are required-together (all-or-none);
    // `pxfSteps` is optional within the mode and does not join the
    // required group (it still counts as PXF presence above).
    let required = &keys[..6];
    if required.iter().any(|(_, value)| value.is_none()) {
        let present = keys
            .iter()
            .find(|(_, value)| value.is_some())
            .map(|(name, _)| *name)
            .expect("a PXF key is present");
        let missing = required
            .iter()
            .find(|(_, value)| value.is_none())
            .map(|(name, _)| *name)
            .expect("a required PXF key is missing");
        return Err(format!(
            "'{present}' requires '{missing}'; pxfPeriod, pxfHarmonics, \
             pxfInputSources, pxfStartFrequency, pxfStopFrequency and pxfPoints \
             must be given together"
        ));
    }
    let period = keys[0].1.expect("all PXF keys present");
    let harmonics = keys[1].1.expect("all PXF keys present");
    let sources = keys[2].1.expect("all PXF keys present");
    let start = keys[3].1.expect("all PXF keys present");
    let stop = keys[4].1.expect("all PXF keys present");
    let points = keys[5].1.expect("all PXF keys present");
    let period_text = experiment_number_value(period, "pxfPeriod")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is the core PXF period bound.
    let period_value = period_text.parse::<f64>().unwrap_or(f64::NAN);
    if !period_value.is_finite() || period_value <= 0.0 {
        return Err(format!(
            "'pxfPeriod' must be positive, found '{period_text}'"
        ));
    }
    let harmonics_value = experiment_integer_value(harmonics, "pxfHarmonics")?;
    if !(1..=10).contains(&harmonics_value) {
        // `experiment_integer_value` already proved the value is a
        // JSON number, so its stored text is available for the named
        // range refusal (the `pacHarmonics` precedent).
        let found = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => return Err("'pxfHarmonics' must be an unsigned 64-bit integer".to_string()),
        };
        return Err(format!(
            "'pxfHarmonics' must be between 1 and 10, found '{found}'"
        ));
    }
    // The probe list: an array of non-blank, distinct strings. The
    // blank, count, and duplicate rules mirror the core PXF
    // validation exactly (see the doc comment): blank is the
    // core's `trim().is_empty()`, duplicate is verbatim string
    // equality with no trimming or case folding, and the core's
    // check order (blank, count, duplicates) is kept after the
    // element type check.
    let entries = experiment_array_value(sources, "pxfInputSources")?;
    let mut probes: Vec<&str> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let label = format!("pxfInputSources[{index}]");
        let text = experiment_string_value(entry, &label)?;
        if text.trim().is_empty() {
            return Err(format!("'{label}' must be a non-blank string"));
        }
        probes.push(text);
    }
    if !(1..=8).contains(&probes.len()) {
        return Err(format!(
            "'pxfInputSources' must contain between 1 and 8 entries, found '{}'",
            probes.len()
        ));
    }
    for later in 0..probes.len() {
        for earlier in 0..later {
            if probes[earlier] == probes[later] {
                return Err(format!(
                    "'pxfInputSources' contains duplicate probe '{}' at indices \
                     {earlier} and {later}",
                    probes[later]
                ));
            }
        }
    }
    let start_text = experiment_number_value(start, "pxfStartFrequency")?;
    let start_value = start_text.parse::<f64>().unwrap_or(f64::NAN);
    if !start_value.is_finite() || start_value <= 0.0 {
        return Err(format!(
            "'pxfStartFrequency' must be positive, found '{start_text}'"
        ));
    }
    let stop_text = experiment_number_value(stop, "pxfStopFrequency")?;
    let stop_value = stop_text.parse::<f64>().unwrap_or(f64::NAN);
    if !stop_value.is_finite() || stop_value <= 0.0 {
        return Err(format!(
            "'pxfStopFrequency' must be positive, found '{stop_text}'"
        ));
    }
    let points_value = experiment_integer_value(points, "pxfPoints")?;
    if !(1..=64).contains(&points_value) {
        let found = match points {
            JsonValue::Number(raw) => raw.as_str(),
            _ => return Err("'pxfPoints' must be an unsigned 64-bit integer".to_string()),
        };
        return Err(format!(
            "'pxfPoints' must be between 1 and 64, found '{found}'"
        ));
    }
    // The `ac_frequencies` progression bound (each bound already
    // proved finite and positive above), in the PAC progression
    // voice.
    if stop_value < start_value {
        return Err(format!(
            "'pxfStopFrequency' must be greater than or equal to \
             'pxfStartFrequency', found pxfStartFrequency '{start_text}' \
             and pxfStopFrequency '{stop_text}'"
        ));
    }
    // Provisional pure-value read for the DC skip below: only an
    // actual boolean `true` skips the guess-period mirror. The
    // autonomous key's boolean shape is validated at its own
    // stage after the mode values (see below), so a wrong-typed
    // value still runs this mirror first.
    let autonomous_is_true = matches!(keys[6].1, Some(JsonValue::Bool(true)));
    // The DC-crossing rejection, mirrored exactly (see the doc
    // comment; skipped when autonomous, the solved period owning
    // it): reconstruct the core's log-spaced input-frequency
    // vector (endpoints exact; a single point is the start), then
    // refuse any frequency landing on `f_in + k*f0 = 0` within the
    // core's relative tolerance.
    if !autonomous_is_true {
        let points_count = points_value as usize;
        let frequencies: Vec<f64> = if points_count == 1 {
            vec![start_value]
        } else {
            let ratio = stop_value / start_value;
            (0..points_count)
                .map(|index| {
                    if index == 0 {
                        start_value
                    } else if index == points_count - 1 {
                        stop_value
                    } else {
                        start_value * ratio.powf(index as f64 / (points_count - 1) as f64)
                    }
                })
                .collect()
        };
        let f0 = 1.0 / period_value;
        for frequency in &frequencies {
            for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                let crossing = -(k as f64) * f0;
                let tolerance = PXF_DC_CROSSING_REL_TOL * frequency.abs().max(crossing.abs());
                if (frequency - crossing).abs() <= tolerance {
                    return Err(format!(
                        "'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a \
                     sideband, found pxfPeriod '{period_text}', pxfStartFrequency \
                     '{start_text}' and pxfStopFrequency '{stop_text}': input \
                     frequency {frequency:e} Hz crosses DC at sideband k = {k} \
                     (f_in + k*f0 = 0 within relative tolerance \
                     {PXF_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, harmonics = \
                     {harmonics_value})"
                    ));
                }
            }
        }
    }
    // The optional autonomous values, after the PXF values
    // (including the DC mirror above when not autonomous) and
    // before the steps values.
    experiment_validate_autonomous_steps_required(
        keys[6].1,
        "pxfAutonomous",
        keys[7].1,
        "pxfSteps",
    )?;
    // The optional trajectory-steps key, last within the PXF group
    // (its floor is deferred to the core when autonomous).
    if let Some(steps) = keys[7].1 {
        experiment_validate_trajectory_steps(
            steps,
            "pxfSteps",
            "pxfHarmonics",
            harmonics_value,
            !autonomous_is_true,
        )?;
    }
    Ok(())
}

/// Relative tolerance of the mirrored PNoise DC-crossing rejection:
/// the core's `PAC_DC_CROSSING_REL_TOL` in `icstudio-spice`'s `pac`
/// module, copied exactly (the validator cannot depend on spice,
/// which already depends on this crate; the PXF precedent).
const PNOISE_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// Required-together PNoise keys (plus the optional referral keys
/// and `pnoiseSteps`) on every kind, mutually exclusive
/// with every prior measure selection: all PNoise keys (including
/// `pnoiseInputSource`, `pnoiseConversionSideband`, and
/// `pnoiseSteps`) absent is valid
/// (the legacy non-PNoise measure, byte-identical specs when every
/// prior selection is also absent); any PNoise key present
/// alongside any driven key, then any autonomous key, then any HB
/// key, then any DC key, then any tran key, then `acFreq`, then
/// `noiseFreq`, then any PAC key, then any PXF key is refused by
/// name before the PNoise grouping or any PNoise value is examined
/// (`'pssPeriod'/'pnoisePeriod' are mutually exclusive;
/// pssPeriod/pssTimeStep and
/// pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given
/// together`, driven wording first, or the autonomous / HB / DC /
/// tran / AC / noise / PAC / PXF analog, the last naming
/// `pxfPeriod` against the full PNoise key list present in the
/// spec -- the trio spelling, gaining each present referral key
/// and then `pnoiseSteps` in group order). Every kind
/// branch calls this immediately after
/// [`experiment_validate_optional_pxf_keys`], so every earlier
/// check (including all tran, AC, noise, PAC, and PXF errors -- a
/// PXF error wins over a PNoise/PXF mutual-exclusion refusal) wins
/// over the PNoise mutual exclusion, the PNoise mutual exclusion
/// wins over the PNoise grouping, the PNoise values, and
/// `persist`, and the PNoise values win over `persist`. The three
/// keys `pnoisePeriod`, `pnoiseHarmonics`, and `pnoiseFreq` must
/// be given together: any of them present without all three --
/// and `pnoiseAutonomous` alone, which counts as PNoise presence
/// without satisfying the trio -- is
/// refused by name before any PNoise value is examined, naming
/// the first present key and the first missing key in that order
/// (trio, referral keys, `pnoiseAutonomous`, `pnoiseSteps`)
/// (a present `null` counts as present for the mutual exclusion
/// and the grouping and is then wrong-typed) --
/// `'<present>' requires '<missing>'; pnoisePeriod,
/// pnoiseHarmonics and pnoiseFreq must be given together`,
/// mirroring [`experiment_validate_optional_pxf_keys`]'s voice.
/// When all three keys are present, `pnoisePeriod` must be a
/// finite number ([`experiment_number_value`]'s `'pnoisePeriod'
/// must be a finite number`) and positive (`'pnoisePeriod' must
/// be positive, found '<text>'`, naming the stored number text);
/// `pnoiseHarmonics` must be an integer in `1..=10` through
/// [`experiment_integer_value`] (`'pnoiseHarmonics' must be an
/// unsigned 64-bit integer` for a present string, `null`, boolean,
/// non-finite number text such as `1e999`, or non-integer number),
/// with an integral out-of-range value refused as
/// `'pnoiseHarmonics' must be between 1 and 10, found '<text>'`
/// (the `pacHarmonics` range wording); and `pnoiseFreq` must be
/// finite (`'pnoiseFreq' must be a finite number`) and positive
/// (`'pnoiseFreq' must be positive, found '<text>'`). The optional
/// `pnoiseAutonomous` key (after `pnoiseConversionSideband`,
/// before `pnoiseSteps`) must, when present, be a boolean
/// (`'pnoiseAutonomous' must be a boolean`, the `persist`
/// wording style); explicit `false` is valid legacy, and `true`
/// requires `pnoiseSteps` present and positive (validated after
/// the referral values, before the steps values; see
/// [`experiment_validate_autonomous_steps_required`]). The
/// DC-crossing rejection IS mirrored here (absent/`false`
/// autonomous), because it is a pure
/// function of the stored values: the single output frequency is
/// refused when it lands on a DC crossing `f + k*f0 = 0` for some
/// `|k| <= pnoiseHarmonics` within the core's relative tolerance
/// [`PNOISE_DC_CROSSING_REL_TOL`] (`1e-9` of the larger of the two
/// compared frequencies, `f0 = 1/pnoisePeriod`), with the core's
/// formula (`crossing = -k*f0`, `tolerance = 1e-9 * max(|f|,
/// |crossing|)`, refuse when `|f - crossing| <= tolerance`) --
/// refused with `'pnoiseFreq' must not cross DC at a sideband,
/// found pnoisePeriod '<text>' and pnoiseFreq '<text>': output
/// frequency <freq:e> Hz crosses DC at sideband k = <k> (f_in +
/// k*f0 = 0 within relative tolerance 1e-9, f0 = <f0:e> Hz,
/// harmonics = <H>)`, after the values above -- but SKIPPED
/// when `pnoiseAutonomous` is `true` (stored `pnoisePeriod`
/// then only the autonomous period guess; the core's
/// `rho >= 0.03` guard at the solved period owns the crossing
/// bound, and its steps floor `4H + 1` and work cap likewise
/// stay core-at-run: this validator range-checks steps when
/// present, so autonomous `pnoiseSteps:3` at
/// `pnoiseHarmonics:5` passes here and the core names the
/// floor at run time); there is no
/// progression bound for a single frequency. The optional
/// referral keys `pnoiseInputSource` and
/// `pnoiseConversionSideband` are add-ons within the PNoise mode
/// group, after `pnoiseFreq` and before `pnoiseSteps`: they count
/// as PNoise presence for the mutual exclusion (against every
/// prior mode, PXF included) and, alone or without the trio, name
/// themselves in the trio grouping refusal against the first
/// missing trio key in `pnoisePeriod`, `pnoiseHarmonics`,
/// `pnoiseFreq` order extended by the group order -- but they do
/// NOT join the required trio, so the trio alone stays a valid
/// output-referred (HB-output) mode spec, byte-identical legacy
/// when no referral key is present. Their values are validated
/// after the trio values (including the output DC-crossing bound
/// above) and before `pnoiseSteps`: `pnoiseInputSource` must be a
/// string (`'pnoiseInputSource' must be a string`) and non-blank
/// (`'pnoiseInputSource' must be a non-blank string`, the core's
/// `trim().is_empty()` rule -- blank is refused at save here
/// because referral has no default probe, unlike `pacInputSource`
/// whose blank the core `resolve()` defaults; the core names a
/// blank probe at run time and this mirror refuses it as a pure
/// value, in the `pxfInputSources[<i>]` non-blank voice);
/// `pnoiseConversionSideband` must be a signed integer through
/// [`experiment_signed_integer_value`] (`'pnoiseConversionSideband'
/// must be a signed 64-bit integer` for a present string, `null`,
/// boolean, non-finite number text such as `1e999`, or non-integer
/// number) in `-10..=10` (`'pnoiseConversionSideband' must be
/// between -10 and 10, found '<text>'`), with
/// `|pnoiseConversionSideband| <= pnoiseHarmonics` for the same
/// spec (`'pnoiseConversionSideband' must be between -<H> and <H>
/// (|pnoiseConversionSideband| <= pnoiseHarmonics), found
/// '<text>'`, the core harmonic cap as a pure-value mirror);
/// absent is the carrier `0`. A nonzero sideband without
/// `pnoiseInputSource` is the named pair refusal
/// (`'pnoiseConversionSideband' requires 'pnoiseInputSource':
/// pnoiseConversionSideband '<text>' is nonzero while
/// pnoiseInputSource is absent; name the independent source
/// element to drive with a unit phasor for the referral
/// (pnoiseInputSource), or set pnoiseConversionSideband to 0 or
/// absent with pnoiseInputSource absent for referral off`),
/// mirroring the core pair rule exactly, so an explicit `0`
/// without a source is the carrier referral-off pair and stays
/// valid. With referral on (a present, non-blank source), the
/// derived input frequency `f_in = pnoiseFreq - κ*f0`
/// (`κ = pnoiseConversionSideband` absent/`0` the carrier,
/// `f0 = 1/pnoisePeriod`) must be finite and positive -- refused
/// with `'pnoiseConversionSideband' must give a positive derived
/// input frequency, found pnoisePeriod '<text>', pnoiseFreq
/// '<text>' and pnoiseConversionSideband '<text>': derived input
/// frequency f_in = <derived:e> Hz (f_in = pnoiseFreq - κ*f0 with
/// κ = <κ> and f0 = <f0:e> Hz) must be finite and positive (Hz);
/// choose a pnoiseConversionSideband/pnoiseFreq pair whose
/// derived f_in is positive` -- and clear of every DC crossing
/// on the derived axis, mirrored exactly from the core's
/// `"PNoise conversion"` check (`|k| <= pnoiseHarmonics`,
/// [`PNOISE_DC_CROSSING_REL_TOL`], the core formula on the
/// derived frequency) -- refused with
/// `'pnoiseConversionSideband' derived input frequency must not
/// cross DC at a sideband, found pnoisePeriod '<text>',
/// pnoiseFreq '<text>' and pnoiseConversionSideband '<text>':
/// derived input frequency <derived:e> Hz crosses DC at sideband
/// k = <k> (f_in + k*f0 = 0 within relative tolerance 1e-9,
/// f0 = <f0:e> Hz, harmonics = <H>)`, after the positivity bound
/// -- but that derived-axis DC bound is SKIPPED when
/// `pnoiseAutonomous` is `true` with referral on (the solved
/// `f0` owns it; the derived positivity bound above is
/// unchanged).
/// NOT mirrored (runtime-only in the core, needing the circuit):
/// the graded work cap (points * ((2H + 1) * n)^3, doubled with
/// referral on -- the x2 referral multiplier -- here a single
/// point, needing the circuit unknown count `n`, as do the
/// referral forward solve and the shared HB block cap
/// `(2H + 1) * n <= 900`), the probe-existence check (the named
/// source must be an independent source of the bound circuit),
/// and the zero-gain refusal; `PnoiseOptions::validate` and the
/// bound-circuit resolution in `icstudio-spice` enforce those at
/// run time, named through the simulate arm channels. The
/// measure values are the documented invented-but-precise PNoise
/// definitions: with no referral keys, the output-referred
/// periodic noise density `sqrt(PSD)` in V/sqrt(Hz) at the
/// measure node at `pnoiseFreq`, from a single-frequency PNoise
/// run (`start == stop == pnoiseFreq`, one point, output node set
/// to the measure node per evaluation by the surfaces; the helper
/// itself is node-agnostic beyond its gate) about the selected
/// trajectory (`pnoiseSteps` absent/`0` is the HB trajectory, a
/// positive count the driven-PSS trajectory) -- read via
/// `icstudio_spice::pnoise_node_density`; with referral on, the
/// input-referred periodic noise density `sqrt(referred PSD)` at
/// the measure node at `pnoiseFreq` -- in V/sqrt(Hz) for a
/// voltage-source probe and A/sqrt(Hz) for a current-source probe
/// (the probe kind comes from the bound circuit; the summary
/// carries only the probe name) -- from the same single-frequency
/// run built with `input_source = Some(pnoiseInputSource)` and
/// `conversion_sideband = κ`, read via
/// `icstudio_spice::pnoise_referred_density` from the summary's
/// single index-aligned `inputReferred` preview sample (the
/// persisted signal is normative on the derived axis; experiments
/// read summaries only). Referral experiments are bound to the
/// HB trajectory by the surfaces in this slice (a PSS-trajectory
/// referred run is not wired); `pnoiseSteps` remains the separate
/// existing trajectory key and is validated last within the
/// group, unchanged for trio-only specs -- this validator mirrors
/// pure values only and does not refuse a referral+`pnoiseSteps`
/// combination, which the surfaces' HB bound governs at run time
/// (the runtime-only split above). A multi-point density trace
/// is refused by name in both helpers. The optional
/// `pnoiseAutonomous` key counts as PNoise presence for the
/// mutual exclusion (and `pacAutonomous`/`pxfAutonomous` as
/// PAC/PXF presence in the cross refusals), does not satisfy
/// the trio, and with `true` selects the autonomous trajectory
/// (stored `pnoisePeriod` the guess; the existing measure
/// helpers then read the autonomous summary). The optional
/// `pnoiseSteps` key counts as PNoise presence for the mutual
/// exclusion (and `pacSteps`/`pxfSteps` as PAC/PXF presence in
/// the cross refusals), does not join the required-together
/// group, and is validated last within the group (see
/// [`experiment_validate_trajectory_steps`]). Ordering within
/// the group is therefore: mutual exclusion (any PNoise key,
/// referral and autonomous keys included, against every prior
/// mode), then the
/// trio grouping, then the trio values (including, unless
/// autonomous, the output
/// DC-crossing bound), then the referral values (source, sideband
/// integer/range/harmonic-cap/pair, derived positivity, derived
/// DC-crossing unless autonomous), then the autonomous values,
/// then `pnoiseSteps`, then `persist` -- so every
/// PXF error wins over a PNoise mutual refusal, a PNoise mutual
/// refusal wins over the trio grouping, the trio values win over
/// referral values, and a referral DC-crossing refusal wins over
/// `persist`.
fn experiment_validate_optional_pnoise_keys(spec: &JsonValue) -> Result<(), String> {
    /// Stored-spec spelling of the PNoise key group as it appears
    /// in the mutual-exclusion refusals (built dynamically in the
    /// body below): the legacy spelling is kept byte-identical
    /// when no add-on key is present; present referral keys gain
    /// `/pnoiseInputSource` and/or `/pnoiseConversionSideband`
    /// after `pnoiseFreq`, a present `pnoiseAutonomous` gains
    /// `/pnoiseAutonomous` after them, and a present `pnoiseSteps`
    /// gains `/pnoiseSteps` last. The PAC/PXF group spellings in
    /// the cross refusals follow the same rule for their
    /// autonomous/steps keys.
    const PNOISE_KEYS: &str = "pnoisePeriod/pnoiseHarmonics/pnoiseFreq";
    const PAC_KEYS: &str = "pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
                            pacPoints/pacInputSource";
    const PXF_KEYS: &str = "pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/\
                            pxfStopFrequency/pxfPoints";
    // The PNoise group spelling gains each present add-on key in
    // group order (referral keys after `pnoiseFreq`, then
    // `pnoiseAutonomous`, then the trajectory-steps key last):
    // no add-on present is the legacy spelling byte-identical,
    // steps alone gains only `/pnoiseSteps` (the landed
    // trajectory spelling), and referral keys alone (or with
    // autonomous/steps) gain their segments in that order.
    let mut pnoise_keys = PNOISE_KEYS.to_string();
    if spec.get("pnoiseInputSource").is_some() {
        pnoise_keys.push_str("/pnoiseInputSource");
    }
    if spec.get("pnoiseConversionSideband").is_some() {
        pnoise_keys.push_str("/pnoiseConversionSideband");
    }
    if spec.get("pnoiseAutonomous").is_some() {
        pnoise_keys.push_str("/pnoiseAutonomous");
    }
    if spec.get("pnoiseSteps").is_some() {
        pnoise_keys.push_str("/pnoiseSteps");
    }
    let mut pac_keys = PAC_KEYS.to_string();
    if spec.get("pacAutonomous").is_some() {
        pac_keys.push_str("/pacAutonomous");
    }
    if spec.get("pacSteps").is_some() {
        pac_keys.push_str("/pacSteps");
    }
    let mut pxf_keys = PXF_KEYS.to_string();
    if spec.get("pxfAutonomous").is_some() {
        pxf_keys.push_str("/pxfAutonomous");
    }
    if spec.get("pxfSteps").is_some() {
        pxf_keys.push_str("/pxfSteps");
    }
    let keys = [
        ("pnoisePeriod", spec.get("pnoisePeriod")),
        ("pnoiseHarmonics", spec.get("pnoiseHarmonics")),
        ("pnoiseFreq", spec.get("pnoiseFreq")),
        ("pnoiseInputSource", spec.get("pnoiseInputSource")),
        (
            "pnoiseConversionSideband",
            spec.get("pnoiseConversionSideband"),
        ),
        ("pnoiseAutonomous", spec.get("pnoiseAutonomous")),
        ("pnoiseSteps", spec.get("pnoiseSteps")),
    ];
    if keys.iter().all(|(_, value)| value.is_none()) {
        return Ok(());
    }
    if spec.get("pssPeriod").is_some() || spec.get("pssTimeStep").is_some() {
        return Err(format!(
            "'pssPeriod'/'pnoisePeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("pssAutoPeriod").is_some() || spec.get("pssAutoTimeStep").is_some() {
        return Err(format!(
            "'pssAutoPeriod'/'pnoisePeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("hbPeriod").is_some() || spec.get("hbHarmonics").is_some() {
        return Err(format!(
            "'hbPeriod'/'pnoisePeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("dcSource").is_some()
        || spec.get("dcStart").is_some()
        || spec.get("dcStop").is_some()
        || spec.get("dcStep").is_some()
    {
        return Err(format!(
            "'dcSource'/'pnoisePeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and {pnoise_keys} must not be \
             given together"
        ));
    }
    if spec.get("tranStop").is_some() || spec.get("tranStep").is_some() {
        return Err(format!(
            "'tranStop'/'pnoisePeriod' are mutually exclusive; \
             tranStop/tranStep and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("acFreq").is_some() {
        return Err(format!(
            "'acFreq'/'pnoisePeriod' are mutually exclusive; \
             acFreq and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("noiseFreq").is_some() {
        return Err(format!(
            "'noiseFreq'/'pnoisePeriod' are mutually exclusive; \
             noiseFreq and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("pacPeriod").is_some()
        || spec.get("pacHarmonics").is_some()
        || spec.get("pacStartFrequency").is_some()
        || spec.get("pacStopFrequency").is_some()
        || spec.get("pacPoints").is_some()
        || spec.get("pacInputSource").is_some()
        || spec.get("pacAutonomous").is_some()
        || spec.get("pacSteps").is_some()
    {
        return Err(format!(
            "'pacPeriod'/'pnoisePeriod' are mutually exclusive; \
             {pac_keys} and {pnoise_keys} must not be given together"
        ));
    }
    if spec.get("pxfPeriod").is_some()
        || spec.get("pxfHarmonics").is_some()
        || spec.get("pxfInputSources").is_some()
        || spec.get("pxfStartFrequency").is_some()
        || spec.get("pxfStopFrequency").is_some()
        || spec.get("pxfPoints").is_some()
        || spec.get("pxfAutonomous").is_some()
        || spec.get("pxfSteps").is_some()
    {
        return Err(format!(
            "'pxfPeriod'/'pnoisePeriod' are mutually exclusive; \
             {pxf_keys} and {pnoise_keys} must not be \
             given together"
        ));
    }
    // The three required keys are required-together (all-or-none);
    // the referral keys and `pnoiseSteps` are optional within the
    // mode and do not join the required group (they still count as
    // PNoise presence above, so e.g. `pnoiseInputSource` alone names
    // itself against the first missing required key here).
    let required = &keys[..3];
    if required.iter().any(|(_, value)| value.is_none()) {
        let present = keys
            .iter()
            .find(|(_, value)| value.is_some())
            .map(|(name, _)| *name)
            .expect("a PNoise key is present");
        let missing = required
            .iter()
            .find(|(_, value)| value.is_none())
            .map(|(name, _)| *name)
            .expect("a required PNoise key is missing");
        return Err(format!(
            "'{present}' requires '{missing}'; pnoisePeriod, pnoiseHarmonics \
             and pnoiseFreq must be given together"
        ));
    }
    let period = keys[0].1.expect("all PNoise keys present");
    let harmonics = keys[1].1.expect("all PNoise keys present");
    let freq = keys[2].1.expect("all PNoise keys present");
    let period_text = experiment_number_value(period, "pnoisePeriod")?;
    // `experiment_number_value` already proved the text is a finite
    // number; the positivity bound is the core PNoise period bound.
    let period_value = period_text.parse::<f64>().unwrap_or(f64::NAN);
    if !period_value.is_finite() || period_value <= 0.0 {
        return Err(format!(
            "'pnoisePeriod' must be positive, found '{period_text}'"
        ));
    }
    let harmonics_value = experiment_integer_value(harmonics, "pnoiseHarmonics")?;
    if !(1..=10).contains(&harmonics_value) {
        // `experiment_integer_value` already proved the value is a
        // JSON number, so its stored text is available for the named
        // range refusal (the `pacHarmonics` precedent).
        let found = match harmonics {
            JsonValue::Number(raw) => raw.as_str(),
            _ => return Err("'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string()),
        };
        return Err(format!(
            "'pnoiseHarmonics' must be between 1 and 10, found '{found}'"
        ));
    }
    let freq_text = experiment_number_value(freq, "pnoiseFreq")?;
    let freq_value = freq_text.parse::<f64>().unwrap_or(f64::NAN);
    if !freq_value.is_finite() || freq_value <= 0.0 {
        return Err(format!(
            "'pnoiseFreq' must be positive, found '{freq_text}'"
        ));
    }
    // Provisional pure-value read for the DC skips below: only
    // an actual boolean `true` skips the guess-period mirrors.
    // The autonomous key's boolean shape is validated at its
    // own stage after the referral values (see below), so a
    // wrong-typed value still runs these mirrors first.
    let autonomous_is_true = matches!(keys[5].1, Some(JsonValue::Bool(true)));
    // The DC-crossing rejection for the single output frequency,
    // mirrored exactly (see the doc comment; skipped when
    // autonomous, the solved period owning it): refuse when the
    // frequency lands on `f + k*f0 = 0` for some `|k| <= H` within
    // the core's relative tolerance, using the core's formula.
    let f0 = 1.0 / period_value;
    if !autonomous_is_true {
        for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
            let crossing = -(k as f64) * f0;
            let tolerance = PNOISE_DC_CROSSING_REL_TOL * freq_value.abs().max(crossing.abs());
            if (freq_value - crossing).abs() <= tolerance {
                return Err(format!(
                    "'pnoiseFreq' must not cross DC at a sideband, found \
                 pnoisePeriod '{period_text}' and pnoiseFreq '{freq_text}': \
                 output frequency {freq_value:e} Hz crosses DC at sideband \
                 k = {k} (f_in + k*f0 = 0 within relative tolerance \
                 {PNOISE_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, harmonics = \
                 {harmonics_value})"
                ));
            }
        }
    }
    // Referral values, after the trio values (including the output
    // DC-crossing bound above) and before the trajectory-steps key
    // (see the doc comment): the source string first, then the
    // sideband integer/range/harmonic-cap/pair rules, then -- with
    // referral on -- the derived-axis positivity and DC-crossing
    // bounds mirrored exactly from the core conversion check.
    let source = keys[3].1;
    let sideband = keys[4].1;
    if let Some(source) = source {
        let text = experiment_string_value(source, "pnoiseInputSource")?;
        // Blank/whitespace is refused here (unlike `pacInputSource`,
        // whose blank has a core `resolve()` default): referral has
        // no default probe, so the core names a blank probe at run
        // time and this validator refuses it at save as a pure value
        // (the `pxfInputSources[<i>]` non-blank wording).
        if text.trim().is_empty() {
            return Err("'pnoiseInputSource' must be a non-blank string".to_string());
        }
    }
    // The conversion sideband: absent is the carrier `0`. A present
    // value must be a signed integer (through
    // [`experiment_signed_integer_value`]) in `-10..=10`, with
    // `|sideband| <= pnoiseHarmonics` for the same spec (the core
    // harmonic cap, a pure-value mirror); a nonzero sideband
    // without a source is the named pair refusal, mirroring the
    // core pair rule exactly (an explicit `0` without a source is
    // the carrier referral-off pair and stays valid).
    let mut conversion_sideband: i64 = 0;
    let mut sideband_text = "0";
    if let Some(sideband) = sideband {
        let value = experiment_signed_integer_value(sideband, "pnoiseConversionSideband")?;
        // The signed parse already proved the value is a JSON
        // number, so its stored text is available for the named
        // range refusals (the harmonics precedent).
        let found = match sideband {
            JsonValue::Number(raw) => raw.as_str(),
            _ => {
                return Err(
                    "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string()
                );
            }
        };
        sideband_text = found;
        if !(-10..=10).contains(&value) {
            return Err(format!(
                "'pnoiseConversionSideband' must be between -10 and 10, found '{found}'"
            ));
        }
        let harmonics_i64 = harmonics_value as i64;
        if value.abs() > harmonics_i64 {
            return Err(format!(
                "'pnoiseConversionSideband' must be between -{harmonics_i64} and \
                 {harmonics_i64} (|pnoiseConversionSideband| <= pnoiseHarmonics), \
                 found '{found}'"
            ));
        }
        conversion_sideband = value;
        if source.is_none() && value != 0 {
            return Err(format!(
                "'pnoiseConversionSideband' requires 'pnoiseInputSource': \
                 pnoiseConversionSideband '{found}' is nonzero while \
                 pnoiseInputSource is absent; name the independent source \
                 element to drive with a unit phasor for the referral \
                 (pnoiseInputSource), or set pnoiseConversionSideband to 0 \
                 or absent with pnoiseInputSource absent for referral off"
            ));
        }
    }
    if source.is_some() {
        // Derived input axis f_in = pnoiseFreq - κ*f0 (single
        // frequency), mirrored exactly from the core conversion
        // check: finite and positive first, then clear of every
        // DC crossing under the core's relative tolerance and
        // formula (crossing = -k*f0, tolerance = 1e-9 *
        // max(|f_in|, |crossing|), refuse when |f_in - crossing|
        // <= tolerance), for |k| <= H.
        let derived = freq_value - conversion_sideband as f64 * f0;
        if !derived.is_finite() || derived <= 0.0 {
            return Err(format!(
                "'pnoiseConversionSideband' must give a positive derived input \
                 frequency, found pnoisePeriod '{period_text}', pnoiseFreq \
                 '{freq_text}' and pnoiseConversionSideband '{sideband_text}': \
                 derived input frequency f_in = {derived:e} Hz (f_in = \
                 pnoiseFreq - κ*f0 with κ = {conversion_sideband} and \
                 f0 = {f0:e} Hz) must be finite and positive (Hz); choose a \
                 pnoiseConversionSideband/pnoiseFreq pair whose derived f_in \
                 is positive"
            ));
        }
        // The derived-axis DC bound is skipped when autonomous
        // (the solved f0 owns it; positivity above is unchanged).
        if !autonomous_is_true {
            for k in -(harmonics_value as i64)..=(harmonics_value as i64) {
                let crossing = -(k as f64) * f0;
                let tolerance = PNOISE_DC_CROSSING_REL_TOL * derived.abs().max(crossing.abs());
                if (derived - crossing).abs() <= tolerance {
                    return Err(format!(
                        "'pnoiseConversionSideband' derived input frequency must not \
                     cross DC at a sideband, found pnoisePeriod '{period_text}', \
                     pnoiseFreq '{freq_text}' and pnoiseConversionSideband \
                     '{sideband_text}': derived input frequency {derived:e} Hz \
                     crosses DC at sideband k = {k} (f_in + k*f0 = 0 within \
                     relative tolerance {PNOISE_DC_CROSSING_REL_TOL:e}, \
                     f0 = {f0:e} Hz, harmonics = {harmonics_value})"
                    ));
                }
            }
        }
    }
    // The optional autonomous values, after the referral values
    // (including the derived-axis DC mirror above when not
    // autonomous) and before the steps values.
    experiment_validate_autonomous_steps_required(
        keys[5].1,
        "pnoiseAutonomous",
        keys[6].1,
        "pnoiseSteps",
    )?;
    // The optional trajectory-steps key, last within the PNoise
    // group (its floor is deferred to the core when autonomous).
    if let Some(steps) = keys[6].1 {
        experiment_validate_trajectory_steps(
            steps,
            "pnoiseSteps",
            "pnoiseHarmonics",
            harmonics_value,
            !autonomous_is_true,
        )?;
    }
    Ok(())
}

/// Finite JSON number, returned as its exact source text (full precision).
pub fn experiment_number_value<'a>(value: &'a JsonValue, label: &str) -> Result<&'a str, String> {
    match value {
        JsonValue::Number(raw) if raw.parse::<f64>().is_ok_and(|number| number.is_finite()) => {
            Ok(raw)
        }
        _ => Err(format!("'{label}' must be a finite number")),
    }
}

pub fn experiment_array_value<'a>(
    value: &'a JsonValue,
    label: &str,
) -> Result<&'a [JsonValue], String> {
    value
        .as_array()
        .ok_or_else(|| format!("'{label}' must be an array"))
}

/// Unsigned-integer JSON number (`seed`, `samples`, `maxIterations`): an
/// integer-valued number, canonicalized to its `u64` value so spellings
/// like `42.0` run identically to `42`.
pub fn experiment_integer_value(value: &JsonValue, label: &str) -> Result<u64, String> {
    let invalid = || format!("'{label}' must be an unsigned 64-bit integer");
    let JsonValue::Number(raw) = value else {
        return Err(invalid());
    };
    if let Ok(integer) = raw.parse::<u64>() {
        return Ok(integer);
    }
    match raw.parse::<f64>() {
        // The upper bound is exclusive: `u64::MAX as f64` rounds up to
        // exactly 2^64, so an inclusive check would admit that value
        // and the saturating cast would silently store `u64::MAX`.
        Ok(number)
            if number.is_finite()
                && number.fract() == 0.0
                && (0.0..u64::MAX as f64).contains(&number) =>
        {
            Ok(number as u64)
        }
        _ => Err(invalid()),
    }
}

/// Signed-integer JSON number (the PNoise conversion sideband
/// `pnoiseConversionSideband`): an integer-valued number,
/// canonicalized to its `i64` value so spellings like `-2.0` run
/// identically to `-2`, mirroring [`experiment_integer_value`] in
/// the signed voice (`'<label>' must be a signed 64-bit integer`
/// for a present string, `null`, boolean, non-finite number text
/// such as `1e999`, or non-integer number).
pub fn experiment_signed_integer_value(value: &JsonValue, label: &str) -> Result<i64, String> {
    let invalid = || format!("'{label}' must be a signed 64-bit integer");
    let JsonValue::Number(raw) = value else {
        return Err(invalid());
    };
    if let Ok(integer) = raw.parse::<i64>() {
        return Ok(integer);
    }
    match raw.parse::<f64>() {
        // The upper bound is exclusive: `i64::MAX as f64` rounds up to
        // exactly 2^63, so an inclusive check would admit that value
        // and the saturating cast would silently store `i64::MAX`.
        // (`i64::MIN as f64` is exactly -2^63, so the inclusive lower
        // bound admits precisely the representable minimum.)
        Ok(number)
            if number.is_finite()
                && number.fract() == 0.0
                && (i64::MIN as f64..i64::MAX as f64).contains(&number) =>
        {
            Ok(number as i64)
        }
        _ => Err(invalid()),
    }
}

pub fn experiment_spec_string<'a>(spec: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    experiment_string_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_number<'a>(spec: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    experiment_number_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_integer(spec: &JsonValue, field: &str) -> Result<u64, String> {
    experiment_integer_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_array<'a>(
    spec: &'a JsonValue,
    field: &str,
) -> Result<&'a [JsonValue], String> {
    experiment_array_value(experiment_required(spec, field, field)?, field)
}

/// Shallow validation of one montecarlo/yield `variations` array: each
/// entry is an object with a string `parameter` and exactly one
/// distribution object holding its two finite numbers.
fn experiment_validate_variations(spec: &JsonValue) -> Result<(), String> {
    let variations = experiment_spec_array(spec, "variations")?;
    for (index, entry) in variations.iter().enumerate() {
        let label = format!("variations[{index}]");
        if !matches!(entry, JsonValue::Object(_)) {
            return Err(format!("'{label}' must be an object"));
        }
        let parameter_label = format!("{label}.parameter");
        experiment_string_value(
            experiment_required(entry, "parameter", &parameter_label)?,
            &parameter_label,
        )?;
        let distribution_fields =
            |distribution: &JsonValue, fields: [&str; 2], kind_label: &str| -> Result<(), String> {
                if !matches!(distribution, JsonValue::Object(_)) {
                    return Err(format!("'{kind_label}' must be an object"));
                }
                for field in fields {
                    let field_label = format!("{kind_label}.{field}");
                    experiment_number_value(
                        experiment_required(distribution, field, &field_label)?,
                        &field_label,
                    )?;
                }
                Ok(())
            };
        match (entry.get("uniform"), entry.get("normal")) {
            (Some(_), Some(_)) => {
                return Err(format!(
                    "'{label}' must contain exactly one of 'uniform' or 'normal', found both"
                ));
            }
            (None, None) => {
                return Err(format!(
                    "'{label}' must contain exactly one of 'uniform' or 'normal', found neither"
                ));
            }
            (Some(distribution), None) => {
                distribution_fields(distribution, ["low", "high"], &format!("{label}.uniform"))?;
            }
            (None, Some(distribution)) => {
                distribution_fields(distribution, ["mean", "stddev"], &format!("{label}.normal"))?;
            }
        }
    }
    Ok(())
}

/// Shallow validation of a saved spec for `kind`: required keys present
/// with the right JSON types. Returns the bare reason; callers add the
/// file/experiment context.
pub fn experiment_validate_spec(kind: &str, spec: &JsonValue) -> Result<(), String> {
    if !matches!(spec, JsonValue::Object(_)) {
        return Err("'spec' must be a JSON object".to_string());
    }
    match kind {
        "corners" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "param")?;
            let values = experiment_spec_array(spec, "values")?;
            for (index, value) in values.iter().enumerate() {
                let label = format!("values[{index}]");
                let text = experiment_string_value(value, &label)?;
                if text.contains(',') {
                    return Err(format!(
                        "'{label}' must not contain ','; corner values are joined with ',' for --values"
                    ));
                }
            }
            experiment_spec_string(spec, "measure")?;
            experiment_validate_optional_temperature_celsius(spec)?;
            experiment_validate_optional_model_package(spec)?;
            experiment_validate_optional_supply_pair(spec)?;
            experiment_validate_optional_device_package_pair(spec)?;
            experiment_validate_optional_pss_pair(spec)?;
            experiment_validate_optional_pss_auto_pair(spec)?;
            experiment_validate_optional_hb_pair(spec)?;
            experiment_validate_optional_dc_quad(spec)?;
            experiment_validate_optional_tran_pair(spec)?;
            experiment_validate_optional_ac_freq(spec)?;
            experiment_validate_optional_noise_freq(spec)?;
            experiment_validate_optional_pac_keys(spec)?;
            experiment_validate_optional_pxf_keys(spec)?;
            experiment_validate_optional_pnoise_keys(spec)?;
            experiment_optional_bool(spec, "persist")?;
            Ok(())
        }
        "montecarlo" | "yield" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            experiment_spec_integer(spec, "seed")?;
            experiment_spec_integer(spec, "samples")?;
            experiment_validate_variations(spec)?;
            experiment_validate_optional_temperature_celsius(spec)?;
            experiment_validate_optional_model_package(spec)?;
            experiment_validate_optional_supply_pair(spec)?;
            experiment_validate_optional_device_package_pair(spec)?;
            experiment_validate_optional_pss_pair(spec)?;
            experiment_validate_optional_pss_auto_pair(spec)?;
            experiment_validate_optional_hb_pair(spec)?;
            experiment_validate_optional_dc_quad(spec)?;
            experiment_validate_optional_tran_pair(spec)?;
            experiment_validate_optional_ac_freq(spec)?;
            experiment_validate_optional_noise_freq(spec)?;
            experiment_validate_optional_pac_keys(spec)?;
            experiment_validate_optional_pxf_keys(spec)?;
            experiment_validate_optional_pnoise_keys(spec)?;
            experiment_optional_bool(spec, "persist")?;
            if kind == "yield" {
                let yield_spec = experiment_required(spec, "spec", "spec")?;
                if !matches!(yield_spec, JsonValue::Object(_)) {
                    return Err("'spec' must be an object".to_string());
                }
                let low_text = experiment_number_value(
                    experiment_required(yield_spec, "low", "spec.low")?,
                    "spec.low",
                )?;
                let high_text = experiment_number_value(
                    experiment_required(yield_spec, "high", "spec.high")?,
                    "spec.high",
                )?;
                // The bounds ordering the CLI/MCP yield parsers refuse
                // (`low > high`; `low == high` stays valid): each bound
                // is already proved finite above, so only the ordering
                // is examined here, naming the stored number texts.
                let low_value = low_text.parse::<f64>().unwrap_or(f64::NAN);
                let high_value = high_text.parse::<f64>().unwrap_or(f64::NAN);
                if low_value > high_value {
                    return Err(format!(
                        "'spec' bounds must satisfy low <= high (low > high), \
                         found spec.low '{low_text}' and spec.high '{high_text}'"
                    ));
                }
            }
            Ok(())
        }
        "optimize" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            experiment_spec_number(spec, "target")?;
            let parameters = experiment_spec_array(spec, "parameters")?;
            if parameters.is_empty() {
                return Err("'parameters' requires at least one parameter".to_string());
            }
            // The parameter names seen so far, with their indices, for
            // the duplicate refusal below (verbatim string equality,
            // the CLI/MCP rule: a parameter may be optimized only once).
            let mut seen_parameters: Vec<(&str, usize)> = Vec::new();
            for (index, entry) in parameters.iter().enumerate() {
                let label = format!("parameters[{index}]");
                if !matches!(entry, JsonValue::Object(_)) {
                    return Err(format!("'{label}' must be an object"));
                }
                let field_label = format!("{label}.name");
                let parameter_name = experiment_string_value(
                    experiment_required(entry, "name", &field_label)?,
                    &field_label,
                )?;
                let low_label = format!("{label}.low");
                let low_text = experiment_number_value(
                    experiment_required(entry, "low", &low_label)?,
                    &low_label,
                )?;
                let high_label = format!("{label}.high");
                let high_text = experiment_number_value(
                    experiment_required(entry, "high", &high_label)?,
                    &high_label,
                )?;
                // The bounds ordering the CLI/MCP parsers refuse
                // (`low >= high`; equality is refused here, unlike the
                // yield `spec` bounds): each bound is already proved
                // finite above, so only the ordering is examined,
                // naming the parameter and the stored number texts.
                // Checked before `start`, mirroring the MCP order.
                let low_value = low_text.parse::<f64>().unwrap_or(f64::NAN);
                let high_value = high_text.parse::<f64>().unwrap_or(f64::NAN);
                if low_value >= high_value {
                    return Err(format!(
                        "bounds for '{parameter_name}' must satisfy low < high, \
                         found parameters[{index}].low '{low_text}' and \
                         parameters[{index}].high '{high_text}'"
                    ));
                }
                if let Some(start) = entry.get("start") {
                    let field_label = format!("{label}.start");
                    experiment_number_value(start, &field_label)?;
                }
                if let Some((_, earlier)) = seen_parameters
                    .iter()
                    .find(|(seen, _)| *seen == parameter_name)
                {
                    return Err(format!(
                        "duplicate parameter '{parameter_name}' at \
                         parameters[{earlier}] and parameters[{index}]; \
                         each parameter may be optimized only once"
                    ));
                }
                seen_parameters.push((parameter_name, index));
            }
            if let Some(max_iterations) = spec.get("maxIterations") {
                let max_iterations_value =
                    experiment_integer_value(max_iterations, "maxIterations")?;
                if max_iterations_value == 0 {
                    let found = match max_iterations {
                        JsonValue::Number(raw) => raw.as_str(),
                        _ => {
                            return Err(
                                "'maxIterations' must be an unsigned 64-bit integer".to_string()
                            );
                        }
                    };
                    return Err(format!(
                        "'maxIterations' must be a positive integer, found '{found}'"
                    ));
                }
            }
            if let Some(tolerance) = spec.get("tolerance") {
                let tolerance_text = experiment_number_value(tolerance, "tolerance")?;
                // The positivity the CLI/MCP parsers refuse at zero as
                // well as below (the text is already proved finite).
                let tolerance_value = tolerance_text.parse::<f64>().unwrap_or(f64::NAN);
                if tolerance_value <= 0.0 {
                    return Err(format!(
                        "'tolerance' must be a positive finite number, \
                         found '{tolerance_text}'"
                    ));
                }
            }
            experiment_validate_optional_temperature_celsius(spec)?;
            experiment_validate_optional_model_package(spec)?;
            experiment_validate_optional_supply_pair(spec)?;
            experiment_validate_optional_device_package_pair(spec)?;
            experiment_validate_optional_pss_pair(spec)?;
            experiment_validate_optional_pss_auto_pair(spec)?;
            experiment_validate_optional_hb_pair(spec)?;
            experiment_validate_optional_dc_quad(spec)?;
            experiment_validate_optional_tran_pair(spec)?;
            experiment_validate_optional_ac_freq(spec)?;
            experiment_validate_optional_noise_freq(spec)?;
            experiment_validate_optional_pac_keys(spec)?;
            experiment_validate_optional_pxf_keys(spec)?;
            experiment_validate_optional_pnoise_keys(spec)?;
            experiment_optional_bool(spec, "persist")?;
            Ok(())
        }
        "sensitivity" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            let parameters = experiment_spec_array(spec, "parameters")?;
            for (index, value) in parameters.iter().enumerate() {
                experiment_string_value(value, &format!("parameters[{index}]"))?;
            }
            if let Some(step_scale) = spec.get("stepScale") {
                experiment_number_value(step_scale, "stepScale")?;
            }
            experiment_validate_optional_temperature_celsius(spec)?;
            experiment_validate_optional_model_package(spec)?;
            experiment_validate_optional_supply_pair(spec)?;
            experiment_validate_optional_device_package_pair(spec)?;
            experiment_validate_optional_pss_pair(spec)?;
            experiment_validate_optional_pss_auto_pair(spec)?;
            experiment_validate_optional_hb_pair(spec)?;
            experiment_validate_optional_dc_quad(spec)?;
            experiment_validate_optional_tran_pair(spec)?;
            experiment_validate_optional_ac_freq(spec)?;
            experiment_validate_optional_noise_freq(spec)?;
            experiment_validate_optional_pac_keys(spec)?;
            experiment_validate_optional_pxf_keys(spec)?;
            experiment_validate_optional_pnoise_keys(spec)?;
            experiment_optional_bool(spec, "persist")?;
            Ok(())
        }
        other => Err(format!(
            "unknown kind '{other}'; expected 'corners', 'montecarlo', \
             'optimize', 'sensitivity', or 'yield'"
        )),
    }
}

/// Unique sibling temporary path for a saved-setup atomic publish.
fn temporary_sibling(destination: &Path) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("experiment");
    destination.with_file_name(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        sequence
    ))
}

/// Writes and fsyncs one staged saved-setup file.
fn write_synced(path: &Path, bytes: &[u8], name: &str) -> Result<(), ExperimentStoreError> {
    let mut file = std::fs::File::create(path).map_err(|error| ExperimentStoreError::Write {
        name: name.to_string(),
        source: error,
    })?;
    file.write_all(bytes)
        .map_err(|error| ExperimentStoreError::Write {
            name: name.to_string(),
            source: error,
        })?;
    file.flush().map_err(|error| ExperimentStoreError::Write {
        name: name.to_string(),
        source: error,
    })?;
    file.sync_all()
        .map_err(|error| ExperimentStoreError::Write {
            name: name.to_string(),
            source: error,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(label: &str) -> PathBuf {
        static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-experiment-store-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn corners_spec() -> JsonValue {
        parse(r#"{"schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#)
            .unwrap()
    }

    #[test]
    fn save_open_list_round_trip_with_canonical_bytes() {
        let root = temporary("round-trip");
        assert_eq!(ExperimentStore::list(&root).unwrap(), Vec::new());
        // Keys deliberately out of order, with number spellings whose raw
        // text must survive the canonical re-emission exactly.
        let spec = parse(
            r#"{"measure":"out","seed":42.0,"samples":4,"schematic":"divider","variations":[{"uniform":{"high":3000.50,"low":1000},"parameter":"rval"}]}"#,
        )
        .unwrap();
        let stored = ExperimentStore::save_new(&root, "mc-setup", "montecarlo", &spec).unwrap();
        assert_eq!(stored.name, "mc-setup");
        assert_eq!(stored.kind, "montecarlo");
        assert_eq!(stored.spec, spec);
        let destination = ExperimentStore::path(&root, "mc-setup").unwrap();
        assert_eq!(
            destination,
            root.join(".icstudio")
                .join("experiments")
                .join("mc-setup.json")
        );
        // Stored bytes: sorted keys recursively, number text preserved.
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            r#"{"kind":"montecarlo","spec":{"measure":"out","samples":4,"schematic":"divider","seed":42.0,"variations":[{"parameter":"rval","uniform":{"high":3000.50,"low":1000}}]}}"#
        );
        let opened = ExperimentStore::open(&root, "mc-setup").unwrap();
        assert_eq!(opened.name, stored.name);
        assert_eq!(opened.kind, stored.kind);
        // The opened spec is the canonical member order read back from
        // disk; it is canonically equal to the saved spec and its document
        // is exactly the stored document.
        assert_eq!(
            experiment_canonical_json(&opened.spec),
            experiment_canonical_json(&spec)
        );
        assert_eq!(opened.document, stored.document);

        ExperimentStore::save_new(&root, "aaa", "corners", &corners_spec()).unwrap();
        let listed = ExperimentStore::list(&root).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|entry| (entry.name.as_str(), entry.kind.as_str()))
                .collect::<Vec<_>>(),
            [("aaa", "corners"), ("mc-setup", "montecarlo")]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn canonical_json_sorts_keys_and_preserves_number_text() {
        let value = parse(r#"{"b":[2e3,{"d":1.50,"a":null}],"a":true}"#).unwrap();
        assert_eq!(
            experiment_canonical_json(&value),
            r#"{"a":true,"b":[2e3,{"a":null,"d":1.50}]}"#
        );
    }

    #[test]
    fn save_new_refuses_to_clobber_and_leaves_the_file_unchanged() {
        let root = temporary("clobber");
        ExperimentStore::save_new(&root, "setup1", "corners", &corners_spec()).unwrap();
        let destination = ExperimentStore::path(&root, "setup1").unwrap();
        let before = std::fs::read(&destination).unwrap();
        let other =
            parse(r#"{"schematic":"divider","param":"rval","values":["7k"],"measure":"out"}"#)
                .unwrap();
        let error = ExperimentStore::save_new(&root, "setup1", "corners", &other).unwrap_err();
        assert_eq!(error.to_string(), "experiment 'setup1' already exists");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        assert_eq!(ExperimentStore::list(&root).unwrap().len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_new_concurrent_same_name_exactly_one_wins() {
        // Publishing is create-only (a hard link onto the destination),
        // so concurrent same-name saves released together produce
        // exactly one winner per round and every loser is refused by
        // name; the stored bytes are the winner's document, never a
        // loser's rename over it.
        let root = temporary("save-new-race");
        const THREADS: usize = 8;
        for round in 0..10 {
            let name = format!("race{round}");
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
            let mut handles = Vec::new();
            for thread_index in 0..THREADS {
                let root = root.clone();
                let name = name.clone();
                let barrier = barrier.clone();
                handles.push(std::thread::spawn(move || {
                    let spec = parse(&format!(
                        r#"{{"schematic":"divider","param":"rval","values":["winner{thread_index}"],"measure":"out"}}"#
                    ))
                    .unwrap();
                    barrier.wait();
                    let result = ExperimentStore::save_new(&root, &name, "corners", &spec);
                    (thread_index, result)
                }));
            }
            let mut winner = None;
            for handle in handles {
                let (thread_index, result) = handle.join().unwrap();
                match result {
                    Ok(_) => {
                        assert!(winner.is_none(), "round {round}: a second winner appeared");
                        winner = Some(thread_index);
                    }
                    Err(error) => assert_eq!(
                        error.to_string(),
                        format!("experiment '{name}' already exists"),
                        "round {round} thread {thread_index}"
                    ),
                }
            }
            let winner = winner.expect("round {round}: exactly one save must win");
            let text =
                std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
            assert!(
                text.contains(&format!(r#""winner{winner}""#)),
                "round {round}: stored bytes are not the winner's: {text}"
            );
            for thread_index in 0..THREADS {
                if thread_index != winner {
                    assert!(
                        !text.contains(&format!(r#""winner{thread_index}""#)),
                        "round {round}: a loser's bytes clobbered the winner's: {text}"
                    );
                }
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn integer_helpers_refuse_f64_values_at_or_beyond_the_representable_range() {
        // `u64::MAX as f64` rounds up to exactly 2^64, so the f64
        // fallback must exclude that value (the saturating cast would
        // otherwise silently store `u64::MAX`); the largest f64 below
        // 2^64 (2^64 - 2048, the spacing there) is accepted as-is, and
        // the exact integer text still takes the `u64` fast path.
        let value = |text: &str| parse(text).unwrap();
        assert_eq!(
            experiment_integer_value(&value("18446744073709551615"), "seed").unwrap(),
            u64::MAX
        );
        assert_eq!(
            experiment_integer_value(&value("18446744073709549568.0"), "seed").unwrap(),
            18446744073709549568
        );
        for text in [
            "18446744073709551616",
            "18446744073709551616.0",
            "1.8446744073709552e19",
        ] {
            assert_eq!(
                experiment_integer_value(&value(text), "seed").unwrap_err(),
                "'seed' must be an unsigned 64-bit integer",
                "{text}"
            );
        }
        // The signed analogue: `i64::MAX as f64` rounds up to exactly
        // 2^63 (excluded), while -2^63 is exact and accepted.
        assert_eq!(
            experiment_signed_integer_value(&value("9223372036854775807"), "sideband").unwrap(),
            i64::MAX
        );
        assert_eq!(
            experiment_signed_integer_value(&value("-9223372036854775808.0"), "sideband").unwrap(),
            i64::MIN
        );
        assert_eq!(
            experiment_signed_integer_value(&value("9223372036854774784.0"), "sideband").unwrap(),
            9223372036854774784
        );
        for text in [
            "9223372036854775808",
            "9223372036854775808.0",
            "-9223372036854777856.0",
        ] {
            assert_eq!(
                experiment_signed_integer_value(&value(text), "sideband").unwrap_err(),
                "'sideband' must be a signed 64-bit integer",
                "{text}"
            );
        }
        // At spec level the audit spelling `18446744073709551616`
        // (2^64) is refused by name rather than stored as `u64::MAX`.
        for (spec_text, needle) in [
            (
                r#"{"schematic":"divider","measure":"out","seed":18446744073709551616,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "'seed' must be an unsigned 64-bit integer",
            ),
            (
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":18446744073709551616,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "'samples' must be an unsigned 64-bit integer",
            ),
        ] {
            let spec = parse(spec_text).unwrap();
            assert_eq!(
                experiment_validate_spec("montecarlo", &spec).unwrap_err(),
                needle,
                "{spec_text}"
            );
        }
    }

    #[test]
    fn yield_spec_bounds_ordering_is_validated() {
        // The CLI/MCP yield parsers refuse `low > high` (`low == high`
        // is an exact-value pass and stays valid); the stored spec
        // names the stored number texts.
        let yield_spec = |low: &str, high: &str| {
            parse(&format!(
                r#"{{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{{"parameter":"rval","uniform":{{"low":1000,"high":3000}}}}],"spec":{{"low":{low},"high":{high}}}}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            experiment_validate_spec("yield", &yield_spec("0.5", "0.25")).unwrap_err(),
            "'spec' bounds must satisfy low <= high (low > high), \
             found spec.low '0.5' and spec.high '0.25'"
        );
        assert!(experiment_validate_spec("yield", &yield_spec("0.5", "0.5")).is_ok());
        assert!(experiment_validate_spec("yield", &yield_spec("0.25", "0.5")).is_ok());
        // A refused save stores nothing.
        let root = temporary("yield-bounds");
        let error = ExperimentStore::save_new(&root, "bad", "yield", &yield_spec("0.5", "0.25"))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "'spec' bounds must satisfy low <= high (low > high), \
             found spec.low '0.5' and spec.high '0.25'"
        );
        assert!(!ExperimentStore::root(&root).exists());
        // The equal-bounds spec round-trips save/open.
        ExperimentStore::save_new(&root, "equal", "yield", &yield_spec("0.5", "0.5")).unwrap();
        assert!(ExperimentStore::open(&root, "equal").is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn optimize_parameters_and_scalars_are_validated() {
        // The CLI/MCP optimize parsers refuse an empty parameter
        // list, `low >= high` bounds, duplicate parameters,
        // `maxIterations: 0`, and a non-positive tolerance; the
        // stored spec names the stored texts (and parameter indices).
        let optimize = |extra: &str| {
            // `extra` replaces the whole parameters/scalars tail.
            parse(&format!(
                r#"{{"schematic":"divider","measure":"out","target":0.5{extra}}}"#
            ))
            .unwrap()
        };
        let valid_parameters = r#","parameters":[{"name":"rval","low":500,"high":3000}]"#;
        let cases: Vec<(String, String)> = vec![
            (
                ",\"parameters\":[]".to_string(),
                "'parameters' requires at least one parameter".to_string(),
            ),
            (
                ",\"parameters\":[{\"name\":\"rval\",\"low\":3000,\"high\":3000}]".to_string(),
                "bounds for 'rval' must satisfy low < high, \
                 found parameters[0].low '3000' and parameters[0].high '3000'"
                    .to_string(),
            ),
            (
                ",\"parameters\":[{\"name\":\"rval\",\"low\":3000,\"high\":500}]".to_string(),
                "bounds for 'rval' must satisfy low < high, \
                 found parameters[0].low '3000' and parameters[0].high '500'"
                    .to_string(),
            ),
            (
                ",\"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000},\
                 {\"name\":\"r2val\",\"low\":500,\"high\":3000},\
                 {\"name\":\"rval\",\"low\":600,\"high\":3000}]"
                    .to_string(),
                "duplicate parameter 'rval' at parameters[0] and parameters[2]; \
                 each parameter may be optimized only once"
                    .to_string(),
            ),
            (
                format!("{valid_parameters},\"maxIterations\":0"),
                "'maxIterations' must be a positive integer, found '0'".to_string(),
            ),
            (
                format!("{valid_parameters},\"maxIterations\":0.0"),
                "'maxIterations' must be a positive integer, found '0.0'".to_string(),
            ),
            (
                format!("{valid_parameters},\"tolerance\":-0.5"),
                "'tolerance' must be a positive finite number, found '-0.5'".to_string(),
            ),
            (
                format!("{valid_parameters},\"tolerance\":0"),
                "'tolerance' must be a positive finite number, found '0'".to_string(),
            ),
        ];
        for (extra, needle) in &cases {
            assert_eq!(
                experiment_validate_spec("optimize", &optimize(extra)).unwrap_err(),
                *needle,
                "{extra}"
            );
        }
        // A refused save stores nothing.
        let root = temporary("optimize-bounds");
        let error = ExperimentStore::save_new(&root, "bad", "optimize", &optimize(&cases[1].0))
            .unwrap_err();
        assert_eq!(error.to_string(), cases[1].1);
        assert!(!ExperimentStore::root(&root).exists());
        // Valid forms (including `maxIterations: 1` and a positive
        // tolerance spelling) are accepted and round-trip.
        assert!(experiment_validate_spec("optimize", &optimize(valid_parameters)).is_ok());
        let valid = optimize(&format!(
            "{valid_parameters},\"maxIterations\":1,\"tolerance\":1e-8"
        ));
        ExperimentStore::save_new(&root, "good", "optimize", &valid).unwrap();
        assert!(ExperimentStore::open(&root, "good").is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_must_be_single_safe_components() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                ExperimentStore::path(root, name).is_err(),
                "name '{name}' must be rejected"
            );
        }
        let too_long = "a".repeat(129);
        assert!(ExperimentStore::path(root, &too_long).is_err());
        assert!(ExperimentStore::path(root, "setup-1_v2").is_ok());
        assert_eq!(
            ExperimentStore::path(root, "setup1").unwrap(),
            Path::new("/tmp/project/.icstudio/experiments/setup1.json")
        );
        assert_eq!(
            ExperimentStore::checked_name(".").unwrap_err().to_string(),
            "experiment name '.' is not a file name"
        );
        assert!(
            ExperimentStore::checked_name("../evil")
                .unwrap_err()
                .to_string()
                .contains("experiment name '../evil' contains unsupported characters")
        );

        // A rejected name stores nothing (not even the directory).
        let directory = temporary("invalid-name");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                ExperimentStore::save_new(&directory, name, "corners", &corners_spec()).is_err()
            );
            assert!(ExperimentStore::open(&directory, name).is_err());
            assert!(ExperimentStore::delete(&directory, name).is_err());
        }
        assert!(!ExperimentStore::root(&directory).exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn open_and_delete_of_a_missing_setup_are_named_errors() {
        let root = temporary("missing");
        assert_eq!(
            ExperimentStore::open(&root, "missing")
                .unwrap_err()
                .to_string(),
            "unknown experiment 'missing'"
        );
        assert_eq!(
            ExperimentStore::delete(&root, "missing")
                .unwrap_err()
                .to_string(),
            "unknown experiment 'missing'"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delete_removes_the_setup_without_validating_it() {
        let root = temporary("delete");
        ExperimentStore::save_new(&root, "setup1", "corners", &corners_spec()).unwrap();
        assert_eq!(ExperimentStore::delete(&root, "setup1").unwrap(), "setup1");
        assert!(!ExperimentStore::path(&root, "setup1").unwrap().exists());
        assert_eq!(ExperimentStore::list(&root).unwrap(), Vec::new());

        // Even a corrupt stored file can be deleted (delete never reads it).
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        std::fs::write(ExperimentStore::root(&root).join("broken.json"), "not json").unwrap();
        assert_eq!(ExperimentStore::delete(&root, "broken").unwrap(), "broken");
        assert!(!ExperimentStore::root(&root).join("broken.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_ignores_non_json_entries() {
        let root = temporary("list");
        ExperimentStore::save_new(&root, "beta", "corners", &corners_spec()).unwrap();
        ExperimentStore::save_new(&root, "alpha", "corners", &corners_spec()).unwrap();
        let directory = ExperimentStore::root(&root);
        std::fs::write(directory.join("notes.txt"), "not a setup").unwrap();
        std::fs::write(directory.join("no-extension"), "not a setup").unwrap();
        std::fs::create_dir_all(directory.join("subdir.json")).unwrap();
        let names: Vec<String> = ExperimentStore::list(&root)
            .unwrap()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["alpha", "beta"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_stored_files_are_named_errors_and_fail_the_whole_list() {
        let root = temporary("corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                text,
            )
            .unwrap();
        };

        write("corrupt", "not json");
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("invalid experiment 'corrupt':"),
            "{error}"
        );
        assert!(ExperimentStore::list(&root).is_err());

        write("corrupt", r#"{"kind":"bogus","spec":{}}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("unknown kind 'bogus'"),
            "{error}"
        );

        write("corrupt", r#"{"spec":{}}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("missing required field 'kind'"),
            "{error}"
        );

        write("corrupt", r#"{"kind":"corners"}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("missing required field 'spec'"),
            "{error}"
        );

        write("corrupt", "[1,2]");
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("expected a JSON object"),
            "{error}"
        );

        // A shallow-invalid spec names the kind and the bare reason.
        write(
            "corrupt",
            r#"{"kind":"corners","spec":{"schematic":"divider"}}"#,
        );
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid spec for kind 'corners': missing required field 'param'"),
            "{error}"
        );

        // Non-UTF-8 stored bytes are likewise a named corrupt-file error.
        std::fs::write(
            ExperimentStore::root(&root).join("corrupt.json"),
            [0xff, 0xfe],
        )
        .unwrap();
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(error.to_string().contains("not valid UTF-8"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_stored_file_is_a_named_error() {
        let root = temporary("oversized");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        let text = format!("{{}} {}", " ".repeat(MAX_EXPERIMENT_SETUP_BYTES));
        std::fs::write(ExperimentStore::root(&root).join("big.json"), &text).unwrap();
        let error = ExperimentStore::open(&root, "big").unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes")),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_canonical_document_is_refused_at_save_and_stores_nothing() {
        let root = temporary("oversized-save");
        let blob = "a".repeat(MAX_EXPERIMENT_SETUP_BYTES);
        let spec = parse(&format!(
            r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","blob":"{blob}"}}"#
        ))
        .unwrap();
        let error = ExperimentStore::save_new(&root, "big", "corners", &spec).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes")),
            "{error}"
        );
        assert!(!ExperimentStore::path(&root, "big").unwrap().exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shallow_validation_reasons_match_the_cli_wordings() {
        let root = Path::new("/tmp/project");
        let cases: &[(&str, &str, &str)] = &[
            (
                "bogus",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"}"#,
                "unknown kind 'bogus'; expected 'corners', 'montecarlo', 'optimize', 'sensitivity', or 'yield'",
            ),
            (
                "corners",
                r#"{"schematic":"divider"}"#,
                "missing required field 'param'",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":3,"values":["1k"],"measure":"out"}"#,
                "'param' must be a string",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":"1k","measure":"out"}"#,
                "'values' must be an array",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1,k"],"measure":"out"}"#,
                "'values[0]' must not contain ','; corner values are joined with ',' for --values",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":"42","samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "'seed' must be an unsigned 64-bit integer",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000}}]}"#,
                "missing required field 'variations[0].normal.stddev'",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000},"normal":{"mean":2000,"stddev":100}}]}"#,
                "'variations[0]' must contain exactly one of 'uniform' or 'normal', found both",
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "missing required field 'spec'",
            ),
        ];
        for (kind, text, needle) in cases {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec(kind, &spec).unwrap_err(),
                *needle,
                "{kind} {text}"
            );
            // The same reason surfaces through save_new, storing nothing.
            let directory = temporary("validate-save");
            let error = ExperimentStore::save_new(&directory, "setup", kind, &spec).unwrap_err();
            assert_eq!(error.to_string(), *needle, "{kind}");
            assert!(!ExperimentStore::root(&directory).exists());
            let _ = root;
            std::fs::remove_dir_all(directory).unwrap();
        }
        // A non-object spec is its own reason.
        assert_eq!(
            experiment_validate_spec("corners", &parse("[1]").unwrap()).unwrap_err(),
            "'spec' must be a JSON object"
        );
        // Integer spellings like `42.0` are accepted and canonicalized.
        assert_eq!(
            experiment_spec_integer(&parse(r#"{"seed":42.0}"#).unwrap(), "seed").unwrap(),
            42
        );
    }

    #[test]
    fn persist_is_accepted_on_all_kinds_and_wrong_type_refused() {
        // Every kind accepts a boolean `persist` (true or false) and
        // the canonical stored bytes carry it like any other key.
        let root = temporary("persist-ok");
        let corners = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","persist":true}"#,
        )
        .unwrap();
        assert!(experiment_validate_spec("corners", &corners).is_ok());
        ExperimentStore::save_new(&root, "p-corners", "corners", &corners).unwrap();
        let text =
            std::fs::read_to_string(ExperimentStore::path(&root, "p-corners").unwrap()).unwrap();
        assert!(text.contains("\"persist\":true"), "{text}");
        assert_eq!(
            experiment_canonical_json(&ExperimentStore::open(&root, "p-corners").unwrap().spec),
            experiment_canonical_json(&corners)
        );

        let montecarlo = parse(
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":false}"#,
        )
        .unwrap();
        assert!(experiment_validate_spec("montecarlo", &montecarlo).is_ok());
        ExperimentStore::save_new(&root, "p-mc", "montecarlo", &montecarlo).unwrap();
        assert!(ExperimentStore::open(&root, "p-mc").is_ok());
        std::fs::remove_dir_all(&root).unwrap();

        // A wrong-typed `persist` is the named boolean error at save.
        let wrong = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","persist":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &wrong).unwrap_err(),
            "'persist' must be a boolean"
        );
        let directory = temporary("persist-wrong-type");
        let error = ExperimentStore::save_new(&directory, "bad", "corners", &wrong).unwrap_err();
        assert_eq!(error.to_string(), "'persist' must be a boolean");
        assert!(!ExperimentStore::root(&directory).exists());
        std::fs::remove_dir_all(directory).unwrap();

        // optimize/sensitivity/yield likewise accept a boolean `persist`
        // (true or false) and round-trip it through save/open.
        let root = temporary("persist-ok-all");
        for (kind, text) in [
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"persist":true}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"],"persist":false}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true}"#,
            ),
        ] {
            let spec = parse(text).unwrap();
            assert!(experiment_validate_spec(kind, &spec).is_ok(), "{kind}");
            let name = format!("p-{kind}");
            let stored = ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
            assert_eq!(stored.kind, kind);
            let opened = ExperimentStore::open(&root, &name).unwrap();
            assert_eq!(opened.kind, kind);
            assert_eq!(
                experiment_canonical_json(&opened.spec),
                experiment_canonical_json(&spec),
                "{kind}"
            );
            assert!(
                experiment_canonical_json(&opened.spec).contains("\"persist\":"),
                "{kind}: {}",
                experiment_canonical_json(&opened.spec)
            );
        }
        std::fs::remove_dir_all(root).unwrap();

        // A wrong-typed `persist` on optimize/sensitivity/yield is the
        // same named boolean error at save, and stores nothing.
        for (kind, text) in [
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"persist":"yes"}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"],"persist":1}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":"yes"}"#,
            ),
        ] {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec(kind, &spec).unwrap_err(),
                "'persist' must be a boolean",
                "{kind}"
            );
            let directory = temporary("persist-wrong-type-all");
            let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
            assert_eq!(error.to_string(), "'persist' must be a boolean", "{kind}");
            assert!(!ExperimentStore::root(&directory).exists());
            std::fs::remove_dir_all(directory).unwrap();
        }

        // A hand-written stored optimize spec carrying a boolean
        // `persist` opens through the same validator; a wrong-typed one
        // is a named corrupt-file error at open.
        let root = temporary("persist-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        std::fs::write(
            ExperimentStore::root(&root).join("good.json"),
            r#"{"kind":"optimize","spec":{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"persist":true}}"#,
        )
        .unwrap();
        assert!(ExperimentStore::open(&root, "good").is_ok());
        std::fs::write(
            ExperimentStore::root(&root).join("bad.json"),
            r#"{"kind":"optimize","spec":{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"persist":"yes"}}"#,
        )
        .unwrap();
        let error = ExperimentStore::open(&root, "bad").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid spec for kind 'optimize': 'persist' must be a boolean"),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corners_temperature_celsius_is_validated_at_save_and_open() {
        // Valid numeric values round-trip save/open with their exact
        // stored text, including the boundary-adjacent -273.14
        // (kelvin 0.01 > 0) and 125.
        let root = temporary("temperature-ok");
        for (name, value) in [("hot", "125"), ("near-zero", "-273.14"), ("room", "27")] {
            let spec = parse(&format!(
                r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","temperatureCelsius":{value}}}"#
            ))
            .unwrap();
            assert!(
                experiment_validate_spec("corners", &spec).is_ok(),
                "{value}"
            );
            ExperimentStore::save_new(&root, name, "corners", &spec).unwrap();
            let text =
                std::fs::read_to_string(ExperimentStore::path(&root, name).unwrap()).unwrap();
            assert!(
                text.contains(&format!("\"temperatureCelsius\":{value}")),
                "{text}"
            );
            let opened = ExperimentStore::open(&root, name).unwrap();
            assert_eq!(
                experiment_canonical_json(&opened.spec),
                experiment_canonical_json(&spec),
                "{value}"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();

        // An absent key stays valid (byte-identical legacy specs; the
        // pre-existing corners tests exercise this throughout).
        assert!(experiment_validate_spec("corners", &corners_spec()).is_ok());

        // Wrong-typed (string, boolean, present null) and non-finite
        // (`1e999` parses as raw number text, then to a non-finite
        // f64) values are the named finite-number error at validation
        // and at save_new, storing nothing.
        for value in ["\"hot\"", "true", "null", "1e999"] {
            let spec = parse(&format!(
                r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","temperatureCelsius":{value}}}"#
            ))
            .unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                "'temperatureCelsius' must be a finite number",
                "{value}"
            );
            let directory = temporary("temperature-wrong-type");
            let error = ExperimentStore::save_new(&directory, "bad", "corners", &spec).unwrap_err();
            assert_eq!(
                error.to_string(),
                "'temperatureCelsius' must be a finite number",
                "{value}"
            );
            assert!(!ExperimentStore::root(&directory).exists(), "{value}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // At/below absolute zero is the named kelvin-bound error (the
        // CLI synthesis wording, found text included) at validation
        // and at save_new, storing nothing. -273.15 is exclusive:
        // kelvin exactly 0 refuses.
        for value in ["-273.15", "-300"] {
            let spec = parse(&format!(
                r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","temperatureCelsius":{value}}}"#
            ))
            .unwrap();
            let needle = format!(
                "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                 (kelvin > 0), found '{value}'"
            );
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                needle,
                "{value}"
            );
            let directory = temporary("temperature-out-of-range");
            let error = ExperimentStore::save_new(&directory, "bad", "corners", &spec).unwrap_err();
            assert_eq!(error.to_string(), needle, "{value}");
            assert!(!ExperimentStore::root(&directory).exists(), "{value}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // The same refusals fire at open of a hand-written stored file,
        // named as a corrupt setup; a valid hand-written value opens.
        let root = temporary("temperature-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        std::fs::write(
            ExperimentStore::root(&root).join("good.json"),
            r#"{"kind":"corners","spec":{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","temperatureCelsius":125}}"#,
        )
        .unwrap();
        assert!(ExperimentStore::open(&root, "good").is_ok());
        for (name, value, needle) in [
            (
                "badtype",
                "\"hot\"",
                "'temperatureCelsius' must be a finite number",
            ),
            (
                "badnull",
                "null",
                "'temperatureCelsius' must be a finite number",
            ),
            (
                "badfinite",
                "1e999",
                "'temperatureCelsius' must be a finite number",
            ),
            (
                "badrange",
                "-300",
                "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                 (kelvin > 0), found '-300'",
            ),
        ] {
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(
                    r#"{{"kind":"corners","spec":{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","temperatureCelsius":{value}}}}}"#
                ),
            )
            .unwrap();
            let error = ExperimentStore::open(&root, name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();

        // The same check now applies on montecarlo too (formerly
        // tolerated there as an unknown key, even wrong-typed): a
        // wrong-typed value is refused by name at validation and at
        // save, storing nothing. The dedicated per-kind test below
        // covers every other kind the same way.
        let montecarlo = parse(
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"temperatureCelsius":"hot"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("montecarlo", &montecarlo).unwrap_err(),
            "'temperatureCelsius' must be a finite number"
        );
        let root = temporary("temperature-other-kind");
        let error = ExperimentStore::save_new(&root, "mc", "montecarlo", &montecarlo).unwrap_err();
        assert_eq!(
            error.to_string(),
            "'temperatureCelsius' must be a finite number"
        );
        assert!(!ExperimentStore::root(&root).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn temperature_celsius_is_validated_on_montecarlo_optimize_sensitivity_and_yield() {
        // One valid-per-kind spec template per kind, with the
        // `temperatureCelsius` value as a replaceable placeholder.
        let templates: &[(&str, &str)] = &[
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"temperatureCelsius":__VALUE__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"temperatureCelsius":__VALUE__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"],"temperatureCelsius":__VALUE__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"temperatureCelsius":__VALUE__}"#,
            ),
        ];

        // Valid values round-trip save/open on every kind with their
        // exact stored text, including 125 and the boundary-adjacent
        // -273.14 (kelvin 0.01 > 0).
        let root = temporary("temperature-other-kinds-ok");
        for (kind, template) in templates {
            for (suffix, value) in [("hot", "125"), ("near-zero", "-273.14")] {
                let spec = parse(&template.replace("__VALUE__", value)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {value}"
                );
                let name = format!("{kind}-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                assert!(
                    text.contains(&format!("\"temperatureCelsius\":{value}")),
                    "{kind} {text}"
                );
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {value}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {value}"
                );
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Wrong-typed (string, boolean, present null) and non-finite
        // (`1e999`) values are the named finite-number error on every
        // kind, at validation and at save_new, storing nothing.
        for (kind, template) in templates {
            for value in ["\"hot\"", "true", "null", "1e999"] {
                let spec = parse(&template.replace("__VALUE__", value)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    "'temperatureCelsius' must be a finite number",
                    "{kind} {value}"
                );
                let directory = temporary("temperature-other-kinds-wrong-type");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "'temperatureCelsius' must be a finite number",
                    "{kind} {value}"
                );
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {value}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // At/below absolute zero is the named kelvin-bound error on
        // every kind, at validation and at save_new, storing nothing.
        // -273.15 is exclusive: kelvin exactly 0 refuses.
        for (kind, template) in templates {
            for value in ["-273.15", "-300"] {
                let spec = parse(&template.replace("__VALUE__", value)).unwrap();
                let needle = format!(
                    "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                     (kelvin > 0), found '{value}'"
                );
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {value}"
                );
                let directory = temporary("temperature-other-kinds-out-of-range");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {value}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {value}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind, named as a corrupt setup; a valid
        // hand-written value opens.
        let root = temporary("temperature-other-kinds-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            let good_text = template.replace("__VALUE__", "125");
            std::fs::write(
                ExperimentStore::root(&root).join(format!("good-{kind}.json")),
                format!(r#"{{"kind":"{kind}","spec":{good_text}}}"#),
            )
            .unwrap();
            assert!(
                ExperimentStore::open(&root, &format!("good-{kind}")).is_ok(),
                "{kind}"
            );
            for (case, value, needle) in [
                (
                    "badtype",
                    "\"hot\"",
                    "'temperatureCelsius' must be a finite number",
                ),
                (
                    "badnull",
                    "null",
                    "'temperatureCelsius' must be a finite number",
                ),
                (
                    "badfinite",
                    "1e999",
                    "'temperatureCelsius' must be a finite number",
                ),
                (
                    "badkelvinzero",
                    "-273.15",
                    "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                     (kelvin > 0), found '-273.15'",
                ),
                (
                    "badkelvinbelow",
                    "-300",
                    "'temperatureCelsius' must be greater than -273.15 degrees Celsius \
                     (kelvin > 0), found '-300'",
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__VALUE__", value);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn model_package_is_validated_on_every_kind() {
        // The mirrored accepted set is exactly spice's two names, in
        // spice's order (the default first).
        assert_eq!(
            EXPERIMENT_MODEL_PACKAGES,
            ["open_demo_level1", "open_demo_bsim4"]
        );

        // One valid-per-kind spec template per kind, with the
        // `modelPackage` value as a replaceable placeholder (the
        // leading comma is part of the replaced segment, so the
        // absent-key form is the template minus that segment).
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","modelPackage":__VALUE__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"modelPackage":__VALUE__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"modelPackage":__VALUE__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"],"modelPackage":__VALUE__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"modelPackage":__VALUE__}"#,
            ),
        ];

        // Both accepted names (including the explicit default
        // `open_demo_level1`) round-trip save/open on every kind with
        // their exact stored text.
        let root = temporary("model-package-ok");
        for (kind, template) in templates {
            for package in ["open_demo_level1", "open_demo_bsim4"] {
                let spec =
                    parse(&template.replace("__VALUE__", &format!("\"{package}\""))).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {package}"
                );
                let name = format!("{kind}-{package}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                assert!(
                    text.contains(&format!("\"modelPackage\":\"{package}\"")),
                    "{kind} {text}"
                );
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {package}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {package}"
                );
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // An absent key stays valid on every kind (byte-identical
        // legacy specs; the pre-existing tests exercise this
        // throughout).
        for (kind, template) in templates {
            let spec = parse(&template.replace(",\"modelPackage\":__VALUE__", "")).unwrap();
            assert!(
                experiment_validate_spec(kind, &spec).is_ok(),
                "{kind} absent"
            );
        }

        // Wrong-typed values (present null, boolean, and number) are
        // the named string error on every kind, at validation and at
        // save_new, storing nothing.
        for (kind, template) in templates {
            for value in ["null", "true", "42"] {
                let spec = parse(&template.replace("__VALUE__", value)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    "'modelPackage' must be a string",
                    "{kind} {value}"
                );
                let directory = temporary("model-package-wrong-type");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "'modelPackage' must be a string",
                    "{kind} {value}"
                );
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {value}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Unknown names -- a near-miss, the empty string, and case
        // variants (matching is exact) -- are the named
        // unknown-package error echoing the name and the expected
        // set, on every kind, at validation and at save_new, storing
        // nothing.
        for (kind, template) in templates {
            for package in ["open_demo_bsim5", "", "Open_demo_bsim4", "OPEN_DEMO_LEVEL1"] {
                let spec =
                    parse(&template.replace("__VALUE__", &format!("\"{package}\""))).unwrap();
                let needle = format!(
                    "unknown model package '{package}'; expected 'open_demo_level1' or \
                     'open_demo_bsim4'"
                );
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {package}"
                );
                let directory = temporary("model-package-unknown");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {package}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {package}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind, named as a corrupt setup; a valid
        // hand-written value opens.
        let root = temporary("model-package-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            let good_text = template.replace("__VALUE__", "\"open_demo_bsim4\"");
            std::fs::write(
                ExperimentStore::root(&root).join(format!("good-{kind}.json")),
                format!(r#"{{"kind":"{kind}","spec":{good_text}}}"#),
            )
            .unwrap();
            assert!(
                ExperimentStore::open(&root, &format!("good-{kind}")).is_ok(),
                "{kind}"
            );
            for (case, value, needle) in [
                (
                    "badnull",
                    "null",
                    "'modelPackage' must be a string".to_string(),
                ),
                (
                    "badbool",
                    "true",
                    "'modelPackage' must be a string".to_string(),
                ),
                (
                    "badnumber",
                    "42",
                    "'modelPackage' must be a string".to_string(),
                ),
                (
                    "badnear",
                    "\"open_demo_bsim5\"",
                    "unknown model package 'open_demo_bsim5'; expected 'open_demo_level1' or \
                     'open_demo_bsim4'"
                        .to_string(),
                ),
                (
                    "badempty",
                    "\"\"",
                    "unknown model package ''; expected 'open_demo_level1' or \
                     'open_demo_bsim4'"
                        .to_string(),
                ),
                (
                    "badcase",
                    "\"OPEN_DEMO_LEVEL1\"",
                    "unknown model package 'OPEN_DEMO_LEVEL1'; expected 'open_demo_level1' or \
                     'open_demo_bsim4'"
                        .to_string(),
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__VALUE__", value);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corners_supply_pair_round_trips_and_unpaired_is_refused() {
        // Valid pairs round-trip save/open with their exact stored text:
        // a nominal volts, a negative volts, and an explicit 0.0.
        let root = temporary("supply-ok");
        for (name, source, volts) in [
            ("nominal", "vdd", "3.3"),
            ("negative", "vss_neg", "-1.8"),
            ("zero", "vdd", "0.0"),
        ] {
            let spec = parse(&format!(
                r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"{source}","supplyVolts":{volts}}}"#
            ))
            .unwrap();
            assert!(
                experiment_validate_spec("corners", &spec).is_ok(),
                "{source} {volts}"
            );
            ExperimentStore::save_new(&root, name, "corners", &spec).unwrap();
            let text =
                std::fs::read_to_string(ExperimentStore::path(&root, name).unwrap()).unwrap();
            assert!(
                text.contains(&format!(r#""supplySource":"{source}""#)),
                "{text}"
            );
            assert!(
                text.contains(&format!(r#""supplyVolts":{volts}"#)),
                "{text}"
            );
            let opened = ExperimentStore::open(&root, name).unwrap();
            assert_eq!(
                experiment_canonical_json(&opened.spec),
                experiment_canonical_json(&spec),
                "{volts}"
            );
        }
        // The exact stored bytes of the nominal case: sorted keys
        // recursively, number text preserved.
        assert_eq!(
            std::fs::read_to_string(ExperimentStore::path(&root, "nominal").unwrap()).unwrap(),
            r#"{"kind":"corners","spec":{"measure":"out","param":"rval","schematic":"divider","supplySource":"vdd","supplyVolts":3.3,"values":["1k"]}}"#
        );
        std::fs::remove_dir_all(&root).unwrap();

        // Both absent stays valid (byte-identical legacy specs; the
        // pre-existing corners tests exercise this throughout).
        assert!(experiment_validate_spec("corners", &corners_spec()).is_ok());

        // Exactly one present is the named pairing refusal, at
        // validation and at save_new, storing nothing.
        for (text, needle) in [
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd"}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplyVolts":3.3}"#,
                "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
                 given together",
            ),
        ] {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                needle,
                "{text}"
            );
            let directory = temporary("supply-unpaired");
            let error = ExperimentStore::save_new(&directory, "bad", "corners", &spec).unwrap_err();
            assert_eq!(error.to_string(), needle, "{text}");
            assert!(!ExperimentStore::root(&directory).exists(), "{text}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // The pairing is a presence check before either value (as the
        // `variations` exactly-one check is): a lone wrong-typed key is
        // still the pairing refusal, not the type refusal.
        let lone_wrong = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplyVolts":"3.3"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &lone_wrong).unwrap_err(),
            "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
             given together"
        );

        // The same pairing refusals fire at open of a hand-written
        // stored file, named as a corrupt setup.
        let root = temporary("supply-unpaired-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (name, document, needle) in [
            (
                "only-source",
                r#"{"kind":"corners","spec":{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd"}}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                "only-volts",
                r#"{"kind":"corners","spec":{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplyVolts":3.3}}"#,
                "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
                 given together",
            ),
        ] {
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                document,
            )
            .unwrap();
            let error = ExperimentStore::open(&root, name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corners_supply_pair_wrong_types_and_empty_source_are_refused() {
        // Wrong-typed values (source number/present null, volts
        // string/present null/non-finite `1e999`) and the empty source
        // string are the named refusals, at validation and at
        // save_new, storing nothing. Each case carries the other key
        // correctly, so the pairing itself is satisfied.
        for (text, needle) in [
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":42,"supplyVolts":3.3}"#,
                "'supplySource' must be a string",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":null,"supplyVolts":3.3}"#,
                "'supplySource' must be a string",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":"3.3"}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":null}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":1e999}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"","supplyVolts":3.3}"#,
                "'supplySource' must be a non-empty string",
            ),
        ] {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                needle,
                "{text}"
            );
            let directory = temporary("supply-wrong-type");
            let error = ExperimentStore::save_new(&directory, "bad", "corners", &spec).unwrap_err();
            assert_eq!(error.to_string(), needle, "{text}");
            assert!(!ExperimentStore::root(&directory).exists(), "{text}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // The same refusals fire at open of hand-written stored files,
        // named as corrupt setups; a valid hand-written pair opens.
        let root = temporary("supply-wrong-type-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        std::fs::write(
            ExperimentStore::root(&root).join("good.json"),
            r#"{"kind":"corners","spec":{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":3.3}}"#,
        )
        .unwrap();
        assert!(ExperimentStore::open(&root, "good").is_ok());
        for (index, (text, needle)) in [
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":42,"supplyVolts":3.3}"#,
                "'supplySource' must be a string",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":null,"supplyVolts":3.3}"#,
                "'supplySource' must be a string",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":"3.3"}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":null}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","supplyVolts":1e999}"#,
                "'supplyVolts' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"","supplyVolts":3.3}"#,
                "'supplySource' must be a non-empty string",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("bad-{index}");
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(r#"{{"kind":"corners","spec":{text}}}"#),
            )
            .unwrap();
            let error = ExperimentStore::open(&root, &name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn supply_pair_is_validated_on_non_corners_kinds() {
        // One valid-per-kind spec template per non-corners kind, with
        // the supply segment as a replaceable placeholder (empty is
        // the absent form).
        let templates: &[(&str, &str)] = &[
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];

        // Absent stays valid on every non-corners kind (byte-identical
        // legacy specs).
        for (kind, template) in templates {
            let spec = parse(&template.replace("__EXTRA__", "")).unwrap();
            assert!(
                experiment_validate_spec(kind, &spec).is_ok(),
                "{kind} absent"
            );
        }

        // Valid pairs round-trip save/open on every non-corners kind
        // with their exact stored text: a nominal volts, a negative
        // volts, and an explicit 0.0.
        let root = temporary("supply-non-corners-ok");
        for (kind, template) in templates {
            for (suffix, source, volts) in [
                ("nominal", "vdd", "3.3"),
                ("negative", "vss_neg", "-1.8"),
                ("zero", "vdd", "0.0"),
            ] {
                let extra = format!(r#","supplySource":"{source}","supplyVolts":{volts}"#);
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {source} {volts}"
                );
                let name = format!("{kind}-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                assert!(
                    text.contains(&format!(r#""supplySource":"{source}""#)),
                    "{kind} {text}"
                );
                assert!(
                    text.contains(&format!(r#""supplyVolts":{volts}"#)),
                    "{kind} {text}"
                );
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {volts}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {volts}"
                );
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Exactly one present is the named pairing refusal on every
        // non-corners kind, at validation and at save_new, storing
        // nothing. The pairing is a presence check before either
        // value: a lone wrong-typed `supplyVolts` string and a lone
        // present-`null` `supplySource` are still the pairing
        // refusal, not the type refusal.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","supplySource":"vdd""#,
                    "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                     given together",
                ),
                (
                    r#","supplyVolts":3.3"#,
                    "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
                     given together",
                ),
                (
                    r#","supplyVolts":"3.3""#,
                    "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
                     given together",
                ),
                (
                    r#","supplySource":null"#,
                    "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                     given together",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("supply-non-corners-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Wrong-typed values (source number/present null, volts
        // string/present null/non-finite `1e999`) and the empty source
        // string are the named refusals on every non-corners kind, at
        // validation and at save_new, storing nothing. Each case
        // carries the other key correctly, so the pairing itself is
        // satisfied.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","supplySource":42,"supplyVolts":3.3"#,
                    "'supplySource' must be a string",
                ),
                (
                    r#","supplySource":null,"supplyVolts":3.3"#,
                    "'supplySource' must be a string",
                ),
                (
                    r#","supplySource":"vdd","supplyVolts":"3.3""#,
                    "'supplyVolts' must be a finite number",
                ),
                (
                    r#","supplySource":"vdd","supplyVolts":null"#,
                    "'supplyVolts' must be a finite number",
                ),
                (
                    r#","supplySource":"vdd","supplyVolts":1e999"#,
                    "'supplyVolts' must be a finite number",
                ),
                (
                    r#","supplySource":"","supplyVolts":3.3"#,
                    "'supplySource' must be a non-empty string",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("supply-non-corners-wrong-type");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The same rules fire at open of hand-written stored files on
        // every non-corners kind, named as corrupt setups; an
        // absent-key hand-written spec and a valid-pair hand-written
        // spec (exact text preserved) open.
        let root = temporary("supply-non-corners-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-{kind}"), "".to_string()),
                (
                    format!("good-{kind}"),
                    r#","supplySource":"vss_neg","supplyVolts":-1.8"#.to_string(),
                ),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "only-source",
                    r#","supplySource":"vdd""#,
                    "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                     given together",
                ),
                (
                    "only-volts",
                    r#","supplyVolts":3.3"#,
                    "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
                     given together",
                ),
                (
                    "bad-volts-string",
                    r#","supplySource":"vdd","supplyVolts":"3.3""#,
                    "'supplyVolts' must be a finite number",
                ),
                (
                    "bad-source-null",
                    r#","supplySource":null,"supplyVolts":3.3"#,
                    "'supplySource' must be a string",
                ),
                (
                    "bad-source-empty",
                    r#","supplySource":"","supplyVolts":3.3"#,
                    "'supplySource' must be a non-empty string",
                ),
                (
                    "bad-volts-finite",
                    r#","supplySource":"vdd","supplyVolts":1e999"#,
                    "'supplyVolts' must be a finite number",
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn device_package_selection_is_validated_on_every_kind() {
        // One valid-per-kind spec template per kind, with the device
        // selection as a replaceable `__EXTRA__` segment (its leading
        // comma included, so the absent form is the bare template).
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];

        // Absent, scaffold-alone, and registry-pair forms all
        // round-trip save/open on every kind with their exact texts.
        let root = temporary("device-package-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [
                ("absent", ""),
                ("scaffold", r#","devicePackage":"sky130_style""#),
                (
                    "pack",
                    r#","devicePackage":"bounded_pack","pdkRegistry":"pdk-registry""#,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix != "absent" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(
                        text.contains("\"devicePackage\":"),
                        "{kind} {suffix}: {text}"
                    );
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // `pdkRegistry` without `devicePackage` is the named pairing
        // refusal (checked before either value, so a present `null`
        // registry pairs the same way) on every kind, at validation
        // and at save_new, storing nothing.
        for (kind, template) in templates {
            for extra in [r#","pdkRegistry":"pdk-registry""#, r#","pdkRegistry":null"#] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    "'pdkRegistry' requires 'devicePackage'",
                    "{kind} {extra}"
                );
                let directory = temporary("device-package-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "'pdkRegistry' requires 'devicePackage'",
                    "{kind}"
                );
                assert!(!ExperimentStore::root(&directory).exists(), "{kind}");
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Wrong-typed and empty values are the named string errors on
        // every kind, at validation and at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (r#","devicePackage":42"#, "'devicePackage' must be a string"),
                (
                    r#","devicePackage":null"#,
                    "'devicePackage' must be a string",
                ),
                (
                    r#","devicePackage":"""#,
                    "'devicePackage' must be a non-empty string",
                ),
                (
                    r#","devicePackage":"sky130_style","pdkRegistry":42"#,
                    "'pdkRegistry' must be a string",
                ),
                (
                    r#","devicePackage":"sky130_style","pdkRegistry":null"#,
                    "'pdkRegistry' must be a string",
                ),
                (
                    r#","devicePackage":"sky130_style","pdkRegistry":"""#,
                    "'pdkRegistry' must be a non-empty string",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("device-package-wrong-type");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(!ExperimentStore::root(&directory).exists(), "{kind}");
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering: the device-package check sits after supply and
        // before persist -- an unpaired supply still wins over an
        // unpaired registry, and a bad device package wins over a
        // wrong-typed persist.
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","pdkRegistry":"pdk-registry"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","devicePackage":"","persist":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'devicePackage' must be a non-empty string"
        );

        // The same refusals fire at open of a hand-written stored
        // file on every kind, named as a corrupt setup.
        let root = temporary("device-package-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (case, extra, needle) in [
                (
                    "unpaired",
                    r#","pdkRegistry":"pdk-registry""#,
                    "'pdkRegistry' requires 'devicePackage'",
                ),
                (
                    "badtype",
                    r#","devicePackage":42"#,
                    "'devicePackage' must be a string",
                ),
                (
                    "empty",
                    r#","devicePackage":"""#,
                    "'devicePackage' must be a non-empty string",
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pss_period_and_time_step_are_validated_on_every_kind() {
        // One valid-per-kind spec template per kind, with the PSS pair
        // as a replaceable `__EXTRA__` segment (its leading comma
        // included, so the absent form is the bare template).
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];

        // Absent and the valid pair round-trip save/open on every kind
        // with their exact number texts preserved in the stored file.
        let root = temporary("pss-pair-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [
                ("absent", ""),
                ("pair", r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6"#),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix == "pair" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(text.contains("\"pssPeriod\":1.25e-3"), "{kind}: {text}");
                    assert!(text.contains("\"pssTimeStep\":2.5e-6"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Exactly one of the pair present (a present `null` counts as
        // present) is the named pairing refusal on every kind, at
        // validation and at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3"#,
                    "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
                (
                    r#","pssPeriod":null"#,
                    "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
                (
                    r#","pssTimeStep":2.5e-6"#,
                    "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
                (
                    r#","pssTimeStep":null"#,
                    "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pss-pair-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Zero and negative values are the named positive refusals on
        // every kind, at validation and at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":0,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be positive, found '0'",
                ),
                (
                    r#","pssPeriod":-0,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be positive, found '-0'",
                ),
                (
                    r#","pssPeriod":-1.25e-3,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be positive, found '-1.25e-3'",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":0"#,
                    "'pssTimeStep' must be positive, found '0'",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":-2.5e-6"#,
                    "'pssTimeStep' must be positive, found '-2.5e-6'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pss-pair-nonpositive");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Wrong-typed and non-finite values are the named finite-number
        // refusals on every kind, at validation and at save_new,
        // storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":"1.25e-3","pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be a finite number",
                ),
                (
                    r#","pssPeriod":null,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be a finite number",
                ),
                (
                    r#","pssPeriod":true,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be a finite number",
                ),
                (
                    r#","pssPeriod":1e999,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be a finite number",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":"2.5e-6""#,
                    "'pssTimeStep' must be a finite number",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":null"#,
                    "'pssTimeStep' must be a finite number",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":false"#,
                    "'pssTimeStep' must be a finite number",
                ),
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":1e999"#,
                    "'pssTimeStep' must be a finite number",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pss-pair-wrong-type");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering: the PSS pair sits after the device-package pair
        // and before persist -- an unpaired supply and an unpaired
        // registry still win over an unpaired PSS period, and a bad
        // PSS pair wins over a wrong-typed persist.
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","pssPeriod":1.25e-3}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pdkRegistry":"pdk-registry","pssPeriod":1.25e-3}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'pdkRegistry' requires 'devicePackage'"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":0,"pssTimeStep":2.5e-6,"persist":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'pssPeriod' must be positive, found '0'"
        );

        // The same refusals fire at open of a hand-written stored file
        // on every kind, named as a corrupt setup; absent and valid
        // hand-written specs (exact text preserved) open.
        let root = temporary("pss-pair-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-{kind}"), "".to_string()),
                (
                    format!("good-{kind}"),
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6"#.to_string(),
                ),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "only-period",
                    r#","pssPeriod":1.25e-3"#,
                    "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
                (
                    "only-timestep",
                    r#","pssTimeStep":2.5e-6"#,
                    "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
                     given together",
                ),
                (
                    "zero-period",
                    r#","pssPeriod":0,"pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be positive, found '0'",
                ),
                (
                    "negative-timestep",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":-2.5e-6"#,
                    "'pssTimeStep' must be positive, found '-2.5e-6'",
                ),
                (
                    "bad-period-string",
                    r#","pssPeriod":"1.25e-3","pssTimeStep":2.5e-6"#,
                    "'pssPeriod' must be a finite number",
                ),
                (
                    "bad-timestep-finite",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":1e999"#,
                    "'pssTimeStep' must be a finite number",
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pss_auto_period_and_time_step_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const MUTUAL: &str = "'pssPeriod'/'pssAutoPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";

        // Absent and the valid autonomous pair round-trip save/open on
        // every kind with their exact number texts preserved.
        let root = temporary("pss-auto-pair-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [
                ("absent", ""),
                ("pair", r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11"#),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-auto-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix == "pair" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(text.contains("\"pssAutoPeriod\":8e-9"), "{kind}: {text}");
                    assert!(text.contains("\"pssAutoTimeStep\":4e-11"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Exactly one autonomous key present (a present `null` counts
        // as present) is the named pairing refusal on every kind,
        // storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssAutoPeriod":8e-9"#,
                    "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                     pssAutoTimeStep must be given together",
                ),
                (
                    r#","pssAutoPeriod":null"#,
                    "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                     pssAutoTimeStep must be given together",
                ),
                (
                    r#","pssAutoTimeStep":4e-11"#,
                    "'pssAutoTimeStep' requires 'pssAutoPeriod'; pssAutoPeriod and \
                     pssAutoTimeStep must be given together",
                ),
                (
                    r#","pssAutoTimeStep":null"#,
                    "'pssAutoTimeStep' requires 'pssAutoPeriod'; pssAutoPeriod and \
                     pssAutoTimeStep must be given together",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pss-auto-pair-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Non-positive and wrong-typed/non-finite autonomous values
        // are the named refusals on every kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssAutoPeriod":0,"pssAutoTimeStep":4e-11"#,
                    "'pssAutoPeriod' must be positive, found '0'",
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":-4e-11"#,
                    "'pssAutoTimeStep' must be positive, found '-4e-11'",
                ),
                (
                    r#","pssAutoPeriod":"8e-9","pssAutoTimeStep":4e-11"#,
                    "'pssAutoPeriod' must be a finite number",
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":1e999"#,
                    "'pssAutoTimeStep' must be a finite number",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pss-auto-pair-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Both pairs present (each fully given and valid) is the named
        // mutual-exclusion refusal on every kind, storing nothing.
        for (kind, template) in templates {
            let extra = r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11"#;
            let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
            assert_eq!(
                experiment_validate_spec(kind, &spec).unwrap_err(),
                MUTUAL,
                "{kind}"
            );
            let directory = temporary("pss-auto-pair-both");
            let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
            assert_eq!(error.to_string(), MUTUAL, "{kind}");
            assert!(!ExperimentStore::root(&directory).exists(), "{kind}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // Ordering: the driven pair is validated first (its pairing
        // and value errors win over the mutual exclusion), the mutual
        // exclusion then wins over the autonomous pairing and over a
        // wrong-typed `persist`, and a bad autonomous pair wins over
        // `persist`; an unpaired supply still wins over everything PSS.
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":0,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'pssPeriod' must be positive, found '0'"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
             given together"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            MUTUAL
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"persist":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            MUTUAL
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":0,"pssAutoTimeStep":4e-11,"persist":"yes"}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'pssAutoPeriod' must be positive, found '0'"
        );
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","pssAutoPeriod":8e-9}"#,
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
        );

        // The same refusals fire at open of a hand-written stored file
        // on every kind; a valid autonomous pair opens.
        let root = temporary("pss-auto-pair-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            let name = format!("good-auto-{kind}");
            let spec_text = template.replace(
                "__EXTRA__",
                r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11"#,
            );
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
            )
            .unwrap();
            let opened = ExperimentStore::open(&root, &name).unwrap();
            assert_eq!(opened.kind, *kind, "{name}");
            for (case, extra, needle) in [
                (
                    "both-pairs",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11"#.to_string(),
                    MUTUAL.to_string(),
                ),
                (
                    "only-auto-period",
                    r#","pssAutoPeriod":8e-9"#.to_string(),
                    "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                     pssAutoTimeStep must be given together"
                        .to_string(),
                ),
                (
                    "zero-auto-step",
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":0"#.to_string(),
                    "'pssAutoTimeStep' must be positive, found '0'".to_string(),
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hb_period_and_harmonics_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const MUTUAL_DRIVEN: &str = "'pssPeriod'/'hbPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be \
             given together";
        const MUTUAL_AUTO: &str = "'pssAutoPeriod'/'hbPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be \
             given together";
        const MUTUAL_DRIVEN_AUTO: &str = "'pssPeriod'/'pssAutoPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";

        // Absent and the valid HB pair round-trip save/open on every
        // kind with their exact number texts preserved.
        let root = temporary("hb-pair-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [
                ("absent", ""),
                ("pair", r#","hbPeriod":1.25e-3,"hbHarmonics":5"#),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-hb-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix == "pair" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(text.contains("\"hbPeriod\":1.25e-3"), "{kind}: {text}");
                    assert!(text.contains("\"hbHarmonics\":5"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Boundary harmonics (1 and 10) and the integral `5.0`
        // spelling the integer precedent accepts for `seed` are valid
        // (corners exemplar; the per-kind loop above covers the pair).
        for harmonics in ["1", "10", "5.0"] {
            let spec = parse(&format!(
                r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":{harmonics}}}"#
            ))
            .unwrap();
            assert!(
                experiment_validate_spec("corners", &spec).is_ok(),
                "{harmonics}"
            );
        }

        // Exactly one HB key present (a present `null` counts as
        // present) is the named pairing refusal on every kind, at
        // validation and at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","hbPeriod":1.25e-3"#,
                    "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                     given together",
                ),
                (
                    r#","hbPeriod":null"#,
                    "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                     given together",
                ),
                (
                    r#","hbHarmonics":5"#,
                    "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
                     given together",
                ),
                (
                    r#","hbHarmonics":null"#,
                    "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
                     given together",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("hb-pair-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Bad `hbPeriod` values (non-positive, wrong-typed, and
        // non-finite) are the named refusals on every kind, storing
        // nothing. Each case carries a valid `hbHarmonics`.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","hbPeriod":0,"hbHarmonics":5"#,
                    "'hbPeriod' must be positive, found '0'",
                ),
                (
                    r#","hbPeriod":-0,"hbHarmonics":5"#,
                    "'hbPeriod' must be positive, found '-0'",
                ),
                (
                    r#","hbPeriod":-1.25e-3,"hbHarmonics":5"#,
                    "'hbPeriod' must be positive, found '-1.25e-3'",
                ),
                (
                    r#","hbPeriod":"1.25e-3","hbHarmonics":5"#,
                    "'hbPeriod' must be a finite number",
                ),
                (
                    r#","hbPeriod":null,"hbHarmonics":5"#,
                    "'hbPeriod' must be a finite number",
                ),
                (
                    r#","hbPeriod":true,"hbHarmonics":5"#,
                    "'hbPeriod' must be a finite number",
                ),
                (
                    r#","hbPeriod":1e999,"hbHarmonics":5"#,
                    "'hbPeriod' must be a finite number",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("hb-pair-bad-period");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Bad `hbHarmonics` values are the named refusals on every
        // kind, storing nothing: integral out-of-range values name
        // the range and the stored text; strings, `null`, booleans,
        // non-finite number text, and non-integers take the integer
        // precedent's wording. Each case carries a valid `hbPeriod`.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":0"#,
                    "'hbHarmonics' must be between 1 and 10, found '0'",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":11"#,
                    "'hbHarmonics' must be between 1 and 10, found '11'",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":1.5"#,
                    "'hbHarmonics' must be an unsigned 64-bit integer",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":"5""#,
                    "'hbHarmonics' must be an unsigned 64-bit integer",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":true"#,
                    "'hbHarmonics' must be an unsigned 64-bit integer",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":null"#,
                    "'hbHarmonics' must be an unsigned 64-bit integer",
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":1e999"#,
                    "'hbHarmonics' must be an unsigned 64-bit integer",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("hb-pair-bad-harmonics");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Either PSS pair (each fully given and valid) together with
        // the HB pair is the named mutual-exclusion refusal on every
        // kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5"#,
                    MUTUAL_DRIVEN,
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5"#,
                    MUTUAL_AUTO,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("hb-pair-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): supply, device-package,
        // driven, and autonomous errors all win over HB; the
        // driven/autonomous mutual exclusion still wins over the
        // PSS/HB mutual exclusion; the PSS/HB mutual exclusion wins
        // over HB pairing; and HB errors win over a bad `persist`.
        let ordering: &[(&str, &str)] = &[
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","hbPeriod":1.25e-3}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pdkRegistry":"pdk-registry","hbPeriod":1.25e-3}"#,
                "'pdkRegistry' requires 'devicePackage'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"hbPeriod":1.25e-3,"hbHarmonics":5}"#,
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":0,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5}"#,
                "'pssPeriod' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"hbPeriod":1.25e-3,"hbHarmonics":5}"#,
                "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                 pssAutoTimeStep must be given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":0,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5}"#,
                "'pssAutoPeriod' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5}"#,
                MUTUAL_DRIVEN_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3}"#,
                MUTUAL_DRIVEN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbHarmonics":5}"#,
                MUTUAL_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"persist":"yes"}"#,
                "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":0,"hbHarmonics":5,"persist":"yes"}"#,
                "'hbPeriod' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":11,"persist":"yes"}"#,
                "'hbHarmonics' must be between 1 and 10, found '11'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5,"persist":"yes"}"#,
                MUTUAL_DRIVEN,
            ),
        ];
        for (text, needle) in ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind; absent and valid HB specs (exact text
        // preserved) open.
        let root = temporary("hb-pair-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-{kind}"), "".to_string()),
                (
                    format!("good-hb-{kind}"),
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5"#.to_string(),
                ),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "only-hb-period",
                    r#","hbPeriod":1.25e-3"#.to_string(),
                    "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                     given together"
                        .to_string(),
                ),
                (
                    "only-hb-harmonics",
                    r#","hbHarmonics":5"#.to_string(),
                    "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
                     given together"
                        .to_string(),
                ),
                (
                    "zero-hb-period",
                    r#","hbPeriod":0,"hbHarmonics":5"#.to_string(),
                    "'hbPeriod' must be positive, found '0'".to_string(),
                ),
                (
                    "zero-harmonics",
                    r#","hbPeriod":1.25e-3,"hbHarmonics":0"#.to_string(),
                    "'hbHarmonics' must be between 1 and 10, found '0'".to_string(),
                ),
                (
                    "eleven-harmonics",
                    r#","hbPeriod":1.25e-3,"hbHarmonics":11"#.to_string(),
                    "'hbHarmonics' must be between 1 and 10, found '11'".to_string(),
                ),
                (
                    "fractional-harmonics",
                    r#","hbPeriod":1.25e-3,"hbHarmonics":1.5"#.to_string(),
                    "'hbHarmonics' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    "driven-and-hb",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5"#
                        .to_string(),
                    MUTUAL_DRIVEN.to_string(),
                ),
                (
                    "auto-and-hb",
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5"#
                        .to_string(),
                    MUTUAL_AUTO.to_string(),
                ),
            ] {
                let name = format!("{case}-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dc_quad_is_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const QUAD: &str = r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#;
        const MUTUAL_DRIVEN_DC: &str = "'pssPeriod'/'dcSource' are mutually exclusive; \
             pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not be \
             given together";
        const MUTUAL_AUTO_DC: &str = "'pssAutoPeriod'/'dcSource' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and dcSource/dcStart/dcStop/dcStep must \
             not be given together";
        const MUTUAL_HB_DC: &str = "'hbPeriod'/'dcSource' are mutually exclusive; \
             hbPeriod/hbHarmonics and dcSource/dcStart/dcStop/dcStep must not be \
             given together";
        const MUTUAL_DRIVEN_AUTO: &str = "'pssPeriod'/'pssAutoPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";
        const MUTUAL_DRIVEN_HB: &str = "'pssPeriod'/'hbPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be \
             given together";
        const MUTUAL_AUTO_HB: &str = "'pssAutoPeriod'/'hbPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be \
             given together";

        // Absent and the valid quad round-trip save/open on every kind
        // with their exact stored texts preserved, `dcSource` included.
        let root = temporary("dc-quad-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [("absent", ""), ("quad", QUAD)] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-dc-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix == "quad" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(text.contains("\"dcSource\":\"V_V1\""), "{kind}: {text}");
                    assert!(text.contains("\"dcStart\":0"), "{kind}: {text}");
                    assert!(text.contains("\"dcStop\":1.8"), "{kind}: {text}");
                    assert!(text.contains("\"dcStep\":0.3"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Equal start/stop is the core's single-point sweep: valid.
        let spec = parse(
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0.5,"dcStop":0.5,"dcStep":0.1}"#,
        )
        .unwrap();
        assert!(experiment_validate_spec("corners", &spec).is_ok());

        // Any one present without all four (a present `null` counts as
        // present) is the named pairing refusal, naming the first
        // present and first missing keys, on every kind, at validation
        // and at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","dcSource":"V_V1""#,
                    "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcSource":null"#,
                    "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcStart":0"#,
                    "'dcStart' requires 'dcSource'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcStop":1.8"#,
                    "'dcStop' requires 'dcSource'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcStep":0.3"#,
                    "'dcStep' requires 'dcSource'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8"#,
                    "'dcSource' requires 'dcStep'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStep":0.3"#,
                    "'dcSource' requires 'dcStop'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcSource":"V_V1","dcStop":1.8,"dcStep":0.3"#,
                    "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
                (
                    r#","dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcStart' requires 'dcSource'; dcSource, dcStart, dcStop and dcStep \
                     must be given together",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("dc-quad-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Wrong-typed, non-finite, empty-source, and non-positive-step
        // values are the named refusals on every kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","dcSource":42,"dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcSource' must be a string",
                ),
                (
                    r#","dcSource":null,"dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcSource' must be a string",
                ),
                (
                    r#","dcSource":true,"dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcSource' must be a string",
                ),
                (
                    r#","dcSource":"","dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcSource' must be a non-empty string",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":"0","dcStop":1.8,"dcStep":0.3"#,
                    "'dcStart' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":null,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcStart' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":true,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcStart' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":1e999,"dcStop":1.8,"dcStep":0.3"#,
                    "'dcStart' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":"1.8","dcStep":0.3"#,
                    "'dcStop' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":null,"dcStep":0.3"#,
                    "'dcStop' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1e999,"dcStep":0.3"#,
                    "'dcStop' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":"0.3""#,
                    "'dcStep' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":null"#,
                    "'dcStep' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":1e999"#,
                    "'dcStep' must be a finite number",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0"#,
                    "'dcStep' must be positive, found '0'",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":-0"#,
                    "'dcStep' must be positive, found '-0'",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":-0.3"#,
                    "'dcStep' must be positive, found '-0.3'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("dc-quad-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Progression (positive step, stop below start) and the core
        // 10000-point cap are the named refusals on every kind.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","dcSource":"V_V1","dcStart":1.8,"dcStop":0,"dcStep":0.3"#,
                    "'dcStop' must be greater than or equal to 'dcStart' for a positive \
                     'dcStep', found dcStart '1.8' and dcStop '0'",
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1,"dcStep":0.0001"#,
                    "'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000 points, \
                     found dcStart '0', dcStop '1', dcStep '0.0001'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("dc-quad-bounds");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The valid quad together with either PSS pair or the HB pair
        // is the named DC mutual-exclusion refusal on every kind,
        // driven wording first, then autonomous, then HB.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    MUTUAL_DRIVEN_DC,
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    MUTUAL_AUTO_DC,
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#,
                    MUTUAL_HB_DC,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("dc-quad-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): supply wins first; driven and
        // autonomous pairing/values win over the DC mutual exclusion;
        // the driven/autonomous mutual exclusion wins over the
        // PSS/HB mutual exclusion, which wins over the DC mutual
        // exclusion; the DC mutual exclusion wins over DC pairing and
        // `persist`; DC pairing wins over DC values and `persist`; HB
        // values win over the DC mutual exclusion.
        let ordering: &[(&str, &str)] = &[
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3}"#,
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3}"#,
                MUTUAL_DRIVEN_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3}"#,
                MUTUAL_DRIVEN_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5,"dcSource":"V_V1"}"#,
                MUTUAL_AUTO_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":11,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3}"#,
                "'hbHarmonics' must be between 1 and 10, found '11'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"dcSource":"V_V1"}"#,
                MUTUAL_DRIVEN_DC,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"dcStep":0.3}"#,
                MUTUAL_AUTO_DC,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":5,"dcStart":0}"#,
                MUTUAL_HB_DC,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","persist":"yes"}"#,
                "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0,"persist":"yes"}"#,
                "'dcStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"persist":"yes"}"#,
                MUTUAL_DRIVEN_DC,
            ),
        ];
        for (text, needle) in ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind; absent and valid quad specs (exact text
        // preserved) open.
        let root = temporary("dc-quad-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-dc-{kind}"), "".to_string()),
                (format!("good-dc-{kind}"), QUAD.to_string()),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "only-source",
                    r#","dcSource":"V_V1""#.to_string(),
                    "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep \
                     must be given together"
                        .to_string(),
                ),
                (
                    "missing-step",
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8"#.to_string(),
                    "'dcSource' requires 'dcStep'; dcSource, dcStart, dcStop and dcStep \
                     must be given together"
                        .to_string(),
                ),
                (
                    "zero-step",
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0"#.to_string(),
                    "'dcStep' must be positive, found '0'".to_string(),
                ),
                (
                    "bad-source-number",
                    r#","dcSource":42,"dcStart":0,"dcStop":1.8,"dcStep":0.3"#.to_string(),
                    "'dcSource' must be a string".to_string(),
                ),
                (
                    "descending",
                    r#","dcSource":"V_V1","dcStart":1.8,"dcStop":0,"dcStep":0.3"#.to_string(),
                    "'dcStop' must be greater than or equal to 'dcStart' for a positive \
                     'dcStep', found dcStart '1.8' and dcStop '0'"
                        .to_string(),
                ),
                (
                    "driven-and-dc",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#
                        .to_string(),
                    MUTUAL_DRIVEN_DC.to_string(),
                ),
                (
                    "auto-and-dc",
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#
                        .to_string(),
                    MUTUAL_AUTO_DC.to_string(),
                ),
                (
                    "hb-and-dc",
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3"#
                        .to_string(),
                    MUTUAL_HB_DC.to_string(),
                ),
            ] {
                let name = format!("{case}-dc-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tran_pair_is_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const PAIR: &str = r#","tranStop":0.0011,"tranStep":0.00001"#;
        const MUTUAL_DRIVEN_TRAN: &str = "'pssPeriod'/'tranStop' are mutually exclusive; \
             pssPeriod/pssTimeStep and tranStop/tranStep must not be given together";
        const MUTUAL_AUTO_TRAN: &str = "'pssAutoPeriod'/'tranStop' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and tranStop/tranStep must not be \
             given together";
        const MUTUAL_HB_TRAN: &str = "'hbPeriod'/'tranStop' are mutually exclusive; \
             hbPeriod/hbHarmonics and tranStop/tranStep must not be given together";
        const MUTUAL_DC_TRAN: &str = "'dcSource'/'tranStop' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and tranStop/tranStep must not be \
             given together";
        const MUTUAL_DRIVEN_AUTO: &str = "'pssPeriod'/'pssAutoPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";
        const MUTUAL_DRIVEN_HB: &str = "'pssPeriod'/'hbPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be \
             given together";
        const MUTUAL_AUTO_HB: &str = "'pssAutoPeriod'/'hbPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be \
             given together";
        const MUTUAL_DRIVEN_DC: &str = "'pssPeriod'/'dcSource' are mutually exclusive; \
             pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not be \
             given together";
        const PAIRING_STOP: &str = "'tranStop' requires 'tranStep'; tranStop and tranStep \
             must be given together";
        const PAIRING_STEP: &str = "'tranStep' requires 'tranStop'; tranStop and tranStep \
             must be given together";

        // Absent and the valid pair round-trip save/open on every kind
        // with their exact stored texts preserved.
        let root = temporary("tran-pair-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [("absent", ""), ("pair", PAIR)] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-tran-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                if suffix == "pair" {
                    let text =
                        std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap())
                            .unwrap();
                    assert!(text.contains("\"tranStop\":0.0011"), "{kind}: {text}");
                    assert!(text.contains("\"tranStep\":0.00001"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Equal stop/step and a step larger than the stop are the
        // core's single-step cases exactly when the rounded core
        // count is at least 1: stop == step, step == 1.5 * stop, and
        // step == 2 * stop (ratio 0.5 rounds to 1) all stay valid, as
        // does the exact 10000000-step cap boundary (including a ratio
        // that rounds down to it).
        for text in [
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":1,"tranStep":1}"#,
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":1,"tranStep":1.5}"#,
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":1,"tranStep":2}"#,
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":10000000,"tranStep":1}"#,
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":10000000.4,"tranStep":1}"#,
        ] {
            let spec = parse(text).unwrap();
            assert!(experiment_validate_spec("corners", &spec).is_ok(), "{text}");
        }

        // Exactly one present (a present `null` counts as present) is
        // the named pairing refusal on every kind, at validation and
        // at save_new, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (r#","tranStop":0.0011"#, PAIRING_STOP),
                (r#","tranStop":null"#, PAIRING_STOP),
                (r#","tranStep":0.00001"#, PAIRING_STEP),
                (r#","tranStep":null"#, PAIRING_STEP),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("tran-pair-unpaired");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Wrong-typed, non-finite, and non-positive values are the
        // named refusals on every kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","tranStop":"0.0011","tranStep":0.00001"#,
                    "'tranStop' must be a finite number",
                ),
                (
                    r#","tranStop":null,"tranStep":0.00001"#,
                    "'tranStop' must be a finite number",
                ),
                (
                    r#","tranStop":true,"tranStep":0.00001"#,
                    "'tranStop' must be a finite number",
                ),
                (
                    r#","tranStop":1e999,"tranStep":0.00001"#,
                    "'tranStop' must be a finite number",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":"0.00001""#,
                    "'tranStep' must be a finite number",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":null"#,
                    "'tranStep' must be a finite number",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":true"#,
                    "'tranStep' must be a finite number",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":1e999"#,
                    "'tranStep' must be a finite number",
                ),
                (
                    r#","tranStop":0,"tranStep":0.00001"#,
                    "'tranStop' must be positive, found '0'",
                ),
                (
                    r#","tranStop":-0,"tranStep":0.00001"#,
                    "'tranStop' must be positive, found '-0'",
                ),
                (
                    r#","tranStop":-0.0011,"tranStep":0.00001"#,
                    "'tranStop' must be positive, found '-0.0011'",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":0"#,
                    "'tranStep' must be positive, found '0'",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":-0"#,
                    "'tranStep' must be positive, found '-0'",
                ),
                (
                    r#","tranStop":0.0011,"tranStep":-0.00001"#,
                    "'tranStep' must be positive, found '-0.00001'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("tran-pair-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The core rounded step-count bound (round(stop/step) must be
        // in 1..=10000000) is the named refusal on every kind: a step
        // more than twice the stop rounds to 0, and a count above the
        // cap -- including one reached only by rounding up -- is
        // refused.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","tranStop":1,"tranStep":3"#,
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '1', tranStep '3'",
                ),
                (
                    r#","tranStop":10000001,"tranStep":1"#,
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '10000001', tranStep '1'",
                ),
                (
                    r#","tranStop":10000000.6,"tranStep":1"#,
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '10000000.6', tranStep '1'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("tran-pair-bounds");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // The valid pair together with either PSS pair, the HB pair,
        // or the DC quad is the named tran mutual-exclusion refusal
        // on every kind, driven wording first, then autonomous, then
        // HB, then DC.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011,"tranStep":0.00001"#,
                    MUTUAL_DRIVEN_TRAN,
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"tranStop":0.0011,"tranStep":0.00001"#,
                    MUTUAL_AUTO_TRAN,
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"tranStop":0.0011,"tranStep":0.00001"#,
                    MUTUAL_HB_TRAN,
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"tranStop":0.0011,"tranStep":0.00001"#,
                    MUTUAL_DC_TRAN,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("tran-pair-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): supply wins first; driven
        // pairing, the driven/autonomous mutual exclusion, the
        // PSS/HB mutual exclusion, HB values, the DC mutual
        // exclusions, and DC pairing/values all win over the tran
        // mutual exclusion; the tran mutual exclusion (driven, then
        // autonomous, then HB, then DC wording) wins over tran
        // pairing; tran pairing wins over tran values and `persist`;
        // tran values and the core step-count bound win over
        // `persist`.
        let ordering: &[(&str, &str)] = &[
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011,"tranStep":0.00001}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"tranStop":0.0011,"tranStep":0.00001}"#,
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"tranStop":0.0011,"tranStep":0.00001}"#,
                MUTUAL_DRIVEN_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5,"tranStop":0.0011,"tranStep":0.00001}"#,
                MUTUAL_DRIVEN_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"hbPeriod":1.25e-3,"hbHarmonics":5,"tranStop":0.0011}"#,
                MUTUAL_AUTO_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":11,"tranStop":0.0011,"tranStep":0.00001}"#,
                "'hbHarmonics' must be between 1 and 10, found '11'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"tranStop":0.0011}"#,
                MUTUAL_DRIVEN_DC,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","tranStop":0.0011,"tranStep":0.00001}"#,
                "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0,"tranStop":0.0011,"tranStep":0.00001}"#,
                "'dcStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011}"#,
                MUTUAL_DRIVEN_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"tranStep":0.00001}"#,
                MUTUAL_AUTO_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":5,"tranStop":0.0011}"#,
                MUTUAL_HB_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"tranStop":0.0011}"#,
                MUTUAL_DC_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"persist":"yes"}"#,
                PAIRING_STOP,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"tranStep":0,"persist":"yes"}"#,
                "'tranStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":10000001,"tranStep":1,"persist":"yes"}"#,
                "'tranStop'/'tranStep' transient step count is out of range, \
                 found tranStop '10000001', tranStep '1'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"tranStep":0.00001,"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
        ];
        for (text, needle) in ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind; absent and valid pair specs (exact text
        // preserved) open.
        let root = temporary("tran-pair-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-tran-{kind}"), "".to_string()),
                (format!("good-tran-{kind}"), PAIR.to_string()),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "only-stop",
                    r#","tranStop":0.0011"#.to_string(),
                    PAIRING_STOP.to_string(),
                ),
                (
                    "only-step",
                    r#","tranStep":0.00001"#.to_string(),
                    PAIRING_STEP.to_string(),
                ),
                (
                    "zero-step",
                    r#","tranStop":0.0011,"tranStep":0"#.to_string(),
                    "'tranStep' must be positive, found '0'".to_string(),
                ),
                (
                    "bad-stop-string",
                    r#","tranStop":"0.0011","tranStep":0.00001"#.to_string(),
                    "'tranStop' must be a finite number".to_string(),
                ),
                (
                    "zero-count",
                    r#","tranStop":1,"tranStep":3"#.to_string(),
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '1', tranStep '3'"
                        .to_string(),
                ),
                (
                    "over-cap",
                    r#","tranStop":10000001,"tranStep":1"#.to_string(),
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '10000001', tranStep '1'"
                        .to_string(),
                ),
                (
                    "driven-and-tran",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011,"tranStep":0.00001"#
                        .to_string(),
                    MUTUAL_DRIVEN_TRAN.to_string(),
                ),
                (
                    "hb-and-tran",
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"tranStop":0.0011,"tranStep":0.00001"#
                        .to_string(),
                    MUTUAL_HB_TRAN.to_string(),
                ),
                (
                    "dc-and-tran",
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"tranStop":0.0011,"tranStep":0.00001"#
                        .to_string(),
                    MUTUAL_DC_TRAN.to_string(),
                ),
            ] {
                let name = format!("{case}-tran-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ac_freq_is_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const FREQ: &str = r#","acFreq":1000"#;
        const MUTUAL_DRIVEN_AC: &str = "'pssPeriod'/'acFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and acFreq must not be given together";
        const MUTUAL_AUTO_AC: &str = "'pssAutoPeriod'/'acFreq' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and acFreq must not be given together";
        const MUTUAL_HB_AC: &str = "'hbPeriod'/'acFreq' are mutually exclusive; \
             hbPeriod/hbHarmonics and acFreq must not be given together";
        const MUTUAL_DC_AC: &str = "'dcSource'/'acFreq' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and acFreq must not be given together";
        const MUTUAL_TRAN_AC: &str = "'tranStop'/'acFreq' are mutually exclusive; \
             tranStop/tranStep and acFreq must not be given together";
        const MUTUAL_DRIVEN_AUTO: &str = "'pssPeriod'/'pssAutoPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";
        const MUTUAL_DRIVEN_HB: &str = "'pssPeriod'/'hbPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be given together";
        const MUTUAL_DRIVEN_TRAN: &str = "'pssPeriod'/'tranStop' are mutually exclusive; \
             pssPeriod/pssTimeStep and tranStop/tranStep must not be given together";
        const PAIRING_STOP: &str = "'tranStop' requires 'tranStep'; tranStop and tranStep \
             must be given together";

        // Absent and a valid `acFreq` round-trip save/open on every
        // kind with their exact stored texts preserved; the absent
        // specs store no `acFreq` key at all (byte-identical legacy).
        let root = temporary("ac-freq-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [("absent", ""), ("freq", FREQ)] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-ac-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                if suffix == "freq" {
                    assert!(text.contains("\"acFreq\":1000"), "{kind}: {text}");
                } else {
                    assert!(!text.contains("acFreq"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Wrong-typed, non-finite, and non-positive values are the
        // named refusals on every kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (r##","acFreq":"1000""##, "'acFreq' must be a finite number"),
                (r#","acFreq":null"#, "'acFreq' must be a finite number"),
                (r#","acFreq":true"#, "'acFreq' must be a finite number"),
                (r#","acFreq":1e999"#, "'acFreq' must be a finite number"),
                (r#","acFreq":0"#, "'acFreq' must be positive, found '0'"),
                (r#","acFreq":-0"#, "'acFreq' must be positive, found '-0'"),
                (
                    r#","acFreq":-1000"#,
                    "'acFreq' must be positive, found '-1000'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("ac-freq-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // `acFreq` together with either PSS pair, the HB pair, the DC
        // quad, or the tran pair is the named AC mutual-exclusion
        // refusal on every kind, driven wording first, then
        // autonomous, then HB, then DC, then tran. The mutual
        // exclusion fires before the `acFreq` value is examined: a
        // wrong-typed `acFreq` alongside the driven pair, and a `null`
        // `acFreq` alongside the tran pair, still get the mutual
        // wording.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"acFreq":1000"#,
                    MUTUAL_DRIVEN_AC,
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"acFreq":1000"#,
                    MUTUAL_AUTO_AC,
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"acFreq":1000"#,
                    MUTUAL_HB_AC,
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"acFreq":1000"#,
                    MUTUAL_DC_AC,
                ),
                (
                    r#","tranStop":0.0011,"tranStep":0.00001,"acFreq":1000"#,
                    MUTUAL_TRAN_AC,
                ),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"acFreq":"bad""##,
                    MUTUAL_DRIVEN_AC,
                ),
                (
                    r#","tranStop":0.0011,"tranStep":0.00001,"acFreq":null"#,
                    MUTUAL_TRAN_AC,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("ac-freq-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): supply, driven pairing, the
        // driven/autonomous and PSS/HB mutual exclusions, HB values,
        // DC pairing/values, and every tran error (mutual, pairing,
        // values, step-count bound) all win over the AC mutual
        // exclusion; the AC mutual exclusion wins over the `acFreq`
        // value and `persist`; the `acFreq` value wins over `persist`.
        let ordering: &[(&str, &str)] = &[
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","acFreq":1000}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"acFreq":1000}"#,
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"acFreq":1000}"#,
                MUTUAL_DRIVEN_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5,"acFreq":1000}"#,
                MUTUAL_DRIVEN_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":11,"acFreq":1000}"#,
                "'hbHarmonics' must be between 1 and 10, found '11'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","acFreq":1000}"#,
                "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0,"acFreq":1000}"#,
                "'dcStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011,"tranStep":0.00001,"acFreq":1000}"#,
                MUTUAL_DRIVEN_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"acFreq":1000}"#,
                PAIRING_STOP,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"tranStep":0,"acFreq":1000}"#,
                "'tranStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":1,"tranStep":3,"acFreq":1000}"#,
                "'tranStop'/'tranStep' transient step count is out of range, \
                 found tranStop '1', tranStep '3'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"acFreq":"bad","persist":"yes"}"#,
                MUTUAL_DRIVEN_AC,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":-5,"persist":"yes"}"#,
                "'acFreq' must be positive, found '-5'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":1000,"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
        ];
        for (text, needle) in ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind; absent and valid `acFreq` specs (exact text
        // preserved) open.
        let root = temporary("ac-freq-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-ac-{kind}"), "".to_string()),
                (format!("good-ac-{kind}"), FREQ.to_string()),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "string-freq",
                    r#","acFreq":"1000""#.to_string(),
                    "'acFreq' must be a finite number".to_string(),
                ),
                (
                    "zero-freq",
                    r#","acFreq":0"#.to_string(),
                    "'acFreq' must be positive, found '0'".to_string(),
                ),
                (
                    "driven-and-ac",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"acFreq":1000"#.to_string(),
                    MUTUAL_DRIVEN_AC.to_string(),
                ),
                (
                    "dc-and-ac",
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"acFreq":1000"#
                        .to_string(),
                    MUTUAL_DC_AC.to_string(),
                ),
                (
                    "tran-and-ac",
                    r#","tranStop":0.0011,"tranStep":0.00001,"acFreq":1000"#.to_string(),
                    MUTUAL_TRAN_AC.to_string(),
                ),
            ] {
                let name = format!("{case}-ac-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn noise_freq_is_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        const FREQ: &str = r#","noiseFreq":1000"#;
        const MUTUAL_DRIVEN_NOISE: &str = "'pssPeriod'/'noiseFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and noiseFreq must not be given together";
        const MUTUAL_AUTO_NOISE: &str = "'pssAutoPeriod'/'noiseFreq' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and noiseFreq must not be given together";
        const MUTUAL_HB_NOISE: &str = "'hbPeriod'/'noiseFreq' are mutually exclusive; \
             hbPeriod/hbHarmonics and noiseFreq must not be given together";
        const MUTUAL_DC_NOISE: &str = "'dcSource'/'noiseFreq' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and noiseFreq must not be given together";
        const MUTUAL_TRAN_NOISE: &str = "'tranStop'/'noiseFreq' are mutually exclusive; \
             tranStop/tranStep and noiseFreq must not be given together";
        const MUTUAL_AC_NOISE: &str = "'acFreq'/'noiseFreq' are mutually exclusive; \
             acFreq and noiseFreq must not be given together";
        const MUTUAL_DRIVEN_AUTO: &str = "'pssPeriod'/'pssAutoPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
             given together";
        const MUTUAL_DRIVEN_HB: &str = "'pssPeriod'/'hbPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be given together";
        const MUTUAL_DRIVEN_TRAN: &str = "'pssPeriod'/'tranStop' are mutually exclusive; \
             pssPeriod/pssTimeStep and tranStop/tranStep must not be given together";
        const MUTUAL_DRIVEN_AC: &str = "'pssPeriod'/'acFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and acFreq must not be given together";
        const PAIRING_STOP: &str = "'tranStop' requires 'tranStep'; tranStop and tranStep \
             must be given together";

        // Absent and a valid `noiseFreq` round-trip save/open on every
        // kind with their exact stored texts preserved; the absent
        // specs store no `noiseFreq` key at all (byte-identical legacy).
        let root = temporary("noise-freq-ok");
        for (kind, template) in templates {
            for (suffix, extra) in [("absent", ""), ("freq", FREQ)] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-noise-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                if suffix == "freq" {
                    assert!(text.contains("\"noiseFreq\":1000"), "{kind}: {text}");
                } else {
                    assert!(!text.contains("noiseFreq"), "{kind}: {text}");
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Wrong-typed, non-finite, and non-positive values are the
        // named refusals on every kind, storing nothing.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r##","noiseFreq":"1000""##,
                    "'noiseFreq' must be a finite number",
                ),
                (
                    r#","noiseFreq":null"#,
                    "'noiseFreq' must be a finite number",
                ),
                (
                    r#","noiseFreq":true"#,
                    "'noiseFreq' must be a finite number",
                ),
                (
                    r#","noiseFreq":1e999"#,
                    "'noiseFreq' must be a finite number",
                ),
                (
                    r#","noiseFreq":0"#,
                    "'noiseFreq' must be positive, found '0'",
                ),
                (
                    r#","noiseFreq":-0"#,
                    "'noiseFreq' must be positive, found '-0'",
                ),
                (
                    r#","noiseFreq":-1000"#,
                    "'noiseFreq' must be positive, found '-1000'",
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("noise-freq-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // `noiseFreq` together with either PSS pair, the HB pair, the
        // DC quad, the tran pair, or `acFreq` is the named noise
        // mutual-exclusion refusal on every kind, driven wording
        // first, then autonomous, then HB, then DC, then tran, then
        // AC. The mutual exclusion fires before the `noiseFreq`
        // value is examined: a wrong-typed `noiseFreq` alongside the
        // driven pair, a `null` `noiseFreq` alongside the tran pair,
        // and a wrong-typed `noiseFreq` alongside `acFreq` still get
        // the mutual wording.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"noiseFreq":1000"#,
                    MUTUAL_DRIVEN_NOISE,
                ),
                (
                    r#","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"noiseFreq":1000"#,
                    MUTUAL_AUTO_NOISE,
                ),
                (
                    r#","hbPeriod":1.25e-3,"hbHarmonics":5,"noiseFreq":1000"#,
                    MUTUAL_HB_NOISE,
                ),
                (
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"noiseFreq":1000"#,
                    MUTUAL_DC_NOISE,
                ),
                (
                    r#","tranStop":0.0011,"tranStep":0.00001,"noiseFreq":1000"#,
                    MUTUAL_TRAN_NOISE,
                ),
                (r#","acFreq":1000,"noiseFreq":1000"#, MUTUAL_AC_NOISE),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"noiseFreq":"bad""##,
                    MUTUAL_DRIVEN_NOISE,
                ),
                (
                    r#","tranStop":0.0011,"tranStep":0.00001,"noiseFreq":null"#,
                    MUTUAL_TRAN_NOISE,
                ),
                (r##","acFreq":1000,"noiseFreq":"bad""##, MUTUAL_AC_NOISE),
            ] {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("noise-freq-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): supply, driven pairing, the
        // driven/autonomous and PSS/HB mutual exclusions, HB values,
        // DC pairing/values, every tran error (mutual, pairing,
        // values, step-count bound), and every AC error (mutual and
        // value) all win over the noise mutual exclusion; the noise
        // mutual exclusion wins over the `noiseFreq` value and
        // `persist`; the `noiseFreq` value wins over `persist`.
        let ordering: &[(&str, &str)] = &[
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","supplySource":"vdd","noiseFreq":1000}"#,
                "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"noiseFreq":1000}"#,
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11,"noiseFreq":1000}"#,
                MUTUAL_DRIVEN_AUTO,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"hbPeriod":1.25e-3,"hbHarmonics":5,"noiseFreq":1000}"#,
                MUTUAL_DRIVEN_HB,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","hbPeriod":1.25e-3,"hbHarmonics":11,"noiseFreq":1000}"#,
                "'hbHarmonics' must be between 1 and 10, found '11'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","noiseFreq":1000}"#,
                "'dcSource' requires 'dcStart'; dcSource, dcStart, dcStop and dcStep must be \
                 given together",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0,"noiseFreq":1000}"#,
                "'dcStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"tranStop":0.0011,"tranStep":0.00001,"noiseFreq":1000}"#,
                MUTUAL_DRIVEN_TRAN,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"noiseFreq":1000}"#,
                PAIRING_STOP,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011,"tranStep":0,"noiseFreq":1000}"#,
                "'tranStep' must be positive, found '0'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":1,"tranStep":3,"noiseFreq":1000}"#,
                "'tranStop'/'tranStep' transient step count is out of range, \
                 found tranStop '1', tranStep '3'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"acFreq":1000,"noiseFreq":1000}"#,
                MUTUAL_DRIVEN_AC,
            ),
            (
                r##"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":"bad","noiseFreq":1000}"##,
                "'acFreq' must be a finite number",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":-5,"noiseFreq":1000}"#,
                "'acFreq' must be positive, found '-5'",
            ),
            (
                r##"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"noiseFreq":"bad","persist":"yes"}"##,
                MUTUAL_DRIVEN_NOISE,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":1000,"noiseFreq":"bad","persist":"yes"}"#,
                MUTUAL_AC_NOISE,
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":-5,"persist":"yes"}"#,
                "'noiseFreq' must be positive, found '-5'",
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":1000,"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
        ];
        for (text, needle) in ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored file
        // on every kind; absent and valid `noiseFreq` specs (exact
        // text preserved) open.
        let root = temporary("noise-freq-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-noise-{kind}"), "".to_string()),
                (format!("good-noise-{kind}"), FREQ.to_string()),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "string-freq",
                    r#","noiseFreq":"1000""#.to_string(),
                    "'noiseFreq' must be a finite number".to_string(),
                ),
                (
                    "zero-freq",
                    r#","noiseFreq":0"#.to_string(),
                    "'noiseFreq' must be positive, found '0'".to_string(),
                ),
                (
                    "driven-and-noise",
                    r#","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"noiseFreq":1000"#.to_string(),
                    MUTUAL_DRIVEN_NOISE.to_string(),
                ),
                (
                    "dc-and-noise",
                    r#","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3,"noiseFreq":1000"#
                        .to_string(),
                    MUTUAL_DC_NOISE.to_string(),
                ),
                (
                    "tran-and-noise",
                    r#","tranStop":0.0011,"tranStep":0.00001,"noiseFreq":1000"#.to_string(),
                    MUTUAL_TRAN_NOISE.to_string(),
                ),
                (
                    "ac-and-noise",
                    r#","acFreq":1000,"noiseFreq":1000"#.to_string(),
                    MUTUAL_AC_NOISE.to_string(),
                ),
            ] {
                let name = format!("{case}-noise-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pac_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        // A full valid PAC extra (the five required keys), built from
        // raw JSON value texts so wrong-type cases stay exact.
        let pac = |period: &str, harmonics: &str, start: &str, stop: &str, points: &str| {
            format!(
                r##","pacPeriod":{period},"pacHarmonics":{harmonics},"pacStartFrequency":{start},"pacStopFrequency":{stop},"pacPoints":{points}"##
            )
        };
        let valid_pac = pac("1e-3", "1", "300", "1700", "2");
        // A valid PAC extra with one required key omitted.
        let pac_missing = |missing: &str| {
            let entries = [
                ("pacPeriod", "1e-3"),
                ("pacHarmonics", "1"),
                ("pacStartFrequency", "300"),
                ("pacStopFrequency", "1700"),
                ("pacPoints", "2"),
            ];
            let mut extra = String::new();
            for (key, value) in entries {
                if key != missing {
                    extra.push_str(&format!(r##","{key}":{value}"##));
                }
            }
            extra
        };
        const MUTUAL_DRIVEN_PAC: &str = "'pssPeriod'/'pacPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource must not be given together";
        const MUTUAL_AUTO_PAC: &str = "'pssAutoPeriod'/'pacPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource must not be given together";
        const MUTUAL_HB_PAC: &str = "'hbPeriod'/'pacPeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource must not be given together";
        const MUTUAL_DC_PAC: &str = "'dcSource'/'pacPeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource must not be given together";
        const MUTUAL_TRAN_PAC: &str = "'tranStop'/'pacPeriod' are mutually exclusive; \
             tranStop/tranStep and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource must not be given together";
        const MUTUAL_AC_PAC: &str = "'acFreq'/'pacPeriod' are mutually exclusive; \
             acFreq and pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
             pacPoints/pacInputSource must not be given together";
        const MUTUAL_NOISE_PAC: &str = "'noiseFreq'/'pacPeriod' are mutually exclusive; \
             noiseFreq and pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
             pacPoints/pacInputSource must not be given together";
        const MUTUAL_DRIVEN_NOISE: &str = "'pssPeriod'/'noiseFreq' are mutually exclusive; \
             pssPeriod/pssTimeStep and noiseFreq must not be given together";
        const MUTUAL_AC_NOISE: &str = "'acFreq'/'noiseFreq' are mutually exclusive; \
             acFreq and noiseFreq must not be given together";
        const GROUP_SUFFIX: &str = "pacPeriod, pacHarmonics, pacStartFrequency, \
             pacStopFrequency and pacPoints must be given together";
        // Absent, a valid five-key PAC set, and a valid set with the
        // optional source (named, empty, and whitespace-only -- every
        // string kept verbatim) round-trip save/open on every kind
        // with their exact stored texts preserved; the absent specs
        // store no PAC key at all (byte-identical legacy). Equal
        // start/stop is the core's legal single-frequency-span case
        // and validates too.
        let root = temporary("pac-keys-ok");
        for (kind, template) in templates {
            for (suffix, extra, needle) in [
                ("absent", "".to_string(), None),
                ("five", valid_pac.clone(), Some("\"pacPoints\":2")),
                (
                    "source",
                    format!(r#"{valid_pac},"pacInputSource":"VPROBE""#),
                    Some(r#""pacInputSource":"VPROBE""#),
                ),
                (
                    "source-empty",
                    format!(r#"{valid_pac},"pacInputSource":"""#),
                    Some(r#""pacInputSource":"""#),
                ),
                (
                    "source-ws",
                    format!(r#"{valid_pac},"pacInputSource":"  ""#),
                    Some(r#""pacInputSource":"  ""#),
                ),
                (
                    "equal",
                    pac("1e-3", "10", "300", "300", "1"),
                    Some(r#""pacStopFrequency":300"#),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}"
                );
                let name = format!("{kind}-pac-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                match needle {
                    Some(needle) => {
                        assert!(text.contains(needle), "{kind} {suffix}: {text}");
                    }
                    None => {
                        assert!(!text.contains("pacPeriod"), "{kind}: {text}");
                        assert!(!text.contains("pacInputSource"), "{kind}: {text}");
                    }
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Each missing required key (and `pacInputSource` alone,
        // empty or null) is the named pairing refusal -- first
        // present key and first missing key in key order -- at
        // validate, at save (storing nothing), and at open of a
        // hand-written stored file, on every kind.
        let missing_cases: Vec<(String, String)> = vec![
            (
                pac_missing("pacPeriod"),
                format!("'pacHarmonics' requires 'pacPeriod'; {GROUP_SUFFIX}"),
            ),
            (
                pac_missing("pacHarmonics"),
                format!("'pacPeriod' requires 'pacHarmonics'; {GROUP_SUFFIX}"),
            ),
            (
                pac_missing("pacStartFrequency"),
                format!("'pacPeriod' requires 'pacStartFrequency'; {GROUP_SUFFIX}"),
            ),
            (
                pac_missing("pacStopFrequency"),
                format!("'pacPeriod' requires 'pacStopFrequency'; {GROUP_SUFFIX}"),
            ),
            (
                pac_missing("pacPoints"),
                format!("'pacPeriod' requires 'pacPoints'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pacInputSource":"VPROBE""##.to_string(),
                format!("'pacInputSource' requires 'pacPeriod'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pacInputSource":"""##.to_string(),
                format!("'pacInputSource' requires 'pacPeriod'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pacInputSource":null"##.to_string(),
                format!("'pacInputSource' requires 'pacPeriod'; {GROUP_SUFFIX}"),
            ),
            // A present null counts as present for the grouping (and
            // is then not examined as a value).
            (
                r##","pacPeriod":null"##.to_string(),
                format!("'pacPeriod' requires 'pacHarmonics'; {GROUP_SUFFIX}"),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &missing_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pac-keys-missing");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }
        // The same missing-key refusals fire at open on a few kinds.
        let root = temporary("pac-keys-missing-open");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (index, (extra, needle)) in missing_cases.iter().enumerate() {
                let name = format!("missing{index}-pac-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();

        // Wrong-typed, non-finite, out-of-range, and misordered
        // values are the named refusals on every kind, storing
        // nothing.
        let value_cases: Vec<(String, String)> = vec![
            (
                pac(r#""1e-3""#, "1", "300", "1700", "2"),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                pac("null", "1", "300", "1700", "2"),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                pac("true", "1", "300", "1700", "2"),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                pac("1e999", "1", "300", "1700", "2"),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                pac("0", "1", "300", "1700", "2"),
                "'pacPeriod' must be positive, found '0'".to_string(),
            ),
            (
                pac("-1e-3", "1", "300", "1700", "2"),
                "'pacPeriod' must be positive, found '-1e-3'".to_string(),
            ),
            (
                pac("1e-3", "1.5", "300", "1700", "2"),
                "'pacHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", r#""5""#, "300", "1700", "2"),
                "'pacHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "null", "300", "1700", "2"),
                "'pacHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "1e999", "300", "1700", "2"),
                "'pacHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "0", "300", "1700", "2"),
                "'pacHarmonics' must be between 1 and 10, found '0'".to_string(),
            ),
            (
                pac("1e-3", "11", "300", "1700", "2"),
                "'pacHarmonics' must be between 1 and 10, found '11'".to_string(),
            ),
            (
                pac("1e-3", "1", r#""300""#, "1700", "2"),
                "'pacStartFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "null", "1700", "2"),
                "'pacStartFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "1e999", "1700", "2"),
                "'pacStartFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "0", "1700", "2"),
                "'pacStartFrequency' must be positive, found '0'".to_string(),
            ),
            (
                pac("1e-3", "1", "-300", "1700", "2"),
                "'pacStartFrequency' must be positive, found '-300'".to_string(),
            ),
            (
                pac("1e-3", "1", "300", r#""1700""#, "2"),
                "'pacStopFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "null", "2"),
                "'pacStopFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1e999", "2"),
                "'pacStopFrequency' must be a finite number".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "0", "2"),
                "'pacStopFrequency' must be positive, found '0'".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "-1700", "2"),
                "'pacStopFrequency' must be positive, found '-1700'".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", "0"),
                "'pacPoints' must be between 1 and 64, found '0'".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", "65"),
                "'pacPoints' must be between 1 and 64, found '65'".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", "1.5"),
                "'pacPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", r#""2""#),
                "'pacPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", "null"),
                "'pacPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pac("1e-3", "1", "300", "1700", "1e999"),
                "'pacPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                format!(r#"{valid_pac},"pacInputSource":123"#),
                "'pacInputSource' must be a string".to_string(),
            ),
            (
                format!(r#"{valid_pac},"pacInputSource":null"#),
                "'pacInputSource' must be a string".to_string(),
            ),
            (
                format!(r#"{valid_pac},"pacInputSource":true"#),
                "'pacInputSource' must be a string".to_string(),
            ),
            (
                pac("1e-3", "1", "1700", "300", "2"),
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency', found pacStartFrequency '1700' \
                 and pacStopFrequency '300'"
                    .to_string(),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &value_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pac-keys-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Any PAC key together with either PSS pair, the HB pair,
        // the DC quad, the tran pair, `acFreq`, or `noiseFreq` is the
        // named PAC mutual-exclusion refusal on every kind, driven
        // wording first, then autonomous, then HB, then DC, then
        // tran, then AC, then noise. The mutual exclusion fires
        // before the PAC grouping and values: an incomplete PAC set
        // (and a wrong-typed PAC value) alongside a prior selection
        // still gets the mutual wording.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pac}"##),
                    MUTUAL_DRIVEN_PAC,
                ),
                (
                    format!(r##","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11{valid_pac}"##),
                    MUTUAL_AUTO_PAC,
                ),
                (
                    format!(r##","hbPeriod":1.25e-3,"hbHarmonics":5{valid_pac}"##),
                    MUTUAL_HB_PAC,
                ),
                (
                    format!(
                        r##","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3{valid_pac}"##
                    ),
                    MUTUAL_DC_PAC,
                ),
                (
                    format!(r##","tranStop":0.0011,"tranStep":0.00001{valid_pac}"##),
                    MUTUAL_TRAN_PAC,
                ),
                (format!(r##","acFreq":1000{valid_pac}"##), MUTUAL_AC_PAC),
                (
                    format!(r##","noiseFreq":1000{valid_pac}"##),
                    MUTUAL_NOISE_PAC,
                ),
                // Incomplete PAC set + prior selection: mutual wins
                // over grouping.
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pacPeriod":1e-3"##.to_string(),
                    MUTUAL_DRIVEN_PAC,
                ),
                (
                    r##","acFreq":1000,"pacInputSource":"VPROBE""##.to_string(),
                    MUTUAL_AC_PAC,
                ),
                // Wrong-typed PAC value + prior selection: mutual
                // wins over the value.
                (
                    format!(
                        r##","tranStop":0.0011,"tranStep":0.00001{}"##,
                        pac(r#""bad""#, "1", "300", "1700", "2")
                    ),
                    MUTUAL_TRAN_PAC,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pac-keys-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): every noise error wins over
        // the PAC mutual exclusion; the PAC mutual exclusion wins
        // over the PAC grouping, the PAC values, and `persist`; the
        // PAC grouping wins over the PAC values and `persist`; the
        // PAC values (including the progression bound) win over
        // `persist`; a valid PAC set with a bad `persist` reaches
        // `persist`.
        let ordering: Vec<(String, String)> = vec![
            // Noise mutual (driven/noise) wins over PAC mutual.
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"noiseFreq":1000{valid_pac}}}"#
                ),
                MUTUAL_DRIVEN_NOISE.to_string(),
            ),
            // AC/noise mutual wins over PAC mutual (ac/pac).
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":1000,"noiseFreq":1000{valid_pac}}}"#
                ),
                MUTUAL_AC_NOISE.to_string(),
            ),
            // A bad `noiseFreq` value wins over the PAC/noise mutual.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":"bad"{valid_pac}}}"##
                ),
                "'noiseFreq' must be a finite number".to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":-5{valid_pac}}}"#
                ),
                "'noiseFreq' must be positive, found '-5'".to_string(),
            ),
            // An earlier tran pairing error wins over PAC mutual.
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","tranStop":0.0011{valid_pac}}}"#
                ),
                "'tranStop' requires 'tranStep'; tranStop and tranStep must be given together"
                    .to_string(),
            ),
            // An `acFreq` value error wins over PAC mutual.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":"bad"{valid_pac}}}"##
                ),
                "'acFreq' must be a finite number".to_string(),
            ),
            // PAC mutual (noise) wins over grouping and `persist`.
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":1000,"pacPeriod":1e-3,"persist":"yes"}"#.to_string(),
                MUTUAL_NOISE_PAC.to_string(),
            ),
            // PAC mutual (driven) wins over values and `persist`.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{},"persist":"yes"}}"##,
                    pac(r#""bad""#, "1", "300", "1700", "2")
                ),
                MUTUAL_DRIVEN_PAC.to_string(),
            ),
            // PAC grouping wins over values and `persist`.
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPoints":2,"persist":"yes"}"#.to_string(),
                format!("'pacPoints' requires 'pacPeriod'; {GROUP_SUFFIX}"),
            ),
            // PAC values win over `persist`.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    pac(r#""bad""#, "1", "300", "1700", "2")
                ),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"#,
                    pac("1e-3", "1", "1700", "300", "2")
                ),
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency', found pacStartFrequency '1700' \
                 and pacStopFrequency '300'"
                    .to_string(),
            ),
            // A valid PAC set reaches `persist`.
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pac},"persist":"yes"}}"#
                ),
                "'persist' must be a boolean".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored
        // file on every kind; absent and valid PAC specs (exact
        // text preserved, source verbatim including `""`) open.
        let root = temporary("pac-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-pac-{kind}"), "".to_string()),
                (format!("good-pac-{kind}"), valid_pac.clone()),
                (
                    format!("good-pac-source-{kind}"),
                    format!(r#"{valid_pac},"pacInputSource":"""#),
                ),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "bad-points",
                    pac("1e-3", "1", "300", "1700", "65"),
                    "'pacPoints' must be between 1 and 64, found '65'".to_string(),
                ),
                (
                    "missing-points",
                    pac_missing("pacPoints"),
                    format!("'pacPeriod' requires 'pacPoints'; {GROUP_SUFFIX}"),
                ),
                (
                    "start-after-stop",
                    pac("1e-3", "1", "1700", "300", "2"),
                    "'pacStopFrequency' must be greater than or equal to \
                     'pacStartFrequency', found pacStartFrequency '1700' \
                     and pacStopFrequency '300'"
                        .to_string(),
                ),
                (
                    "source-number",
                    format!(r#"{valid_pac},"pacInputSource":123"#),
                    "'pacInputSource' must be a string".to_string(),
                ),
                (
                    "driven-and-pac",
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pac}"##),
                    MUTUAL_DRIVEN_PAC.to_string(),
                ),
                (
                    "noise-and-pac",
                    format!(r##","noiseFreq":1000{valid_pac}"##),
                    MUTUAL_NOISE_PAC.to_string(),
                ),
            ] {
                let name = format!("{case}-pac-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pac_dc_crossing_is_validated_on_every_kind() {
        // The DC-crossing rejection is a pure function of the stored
        // values, so it is mirrored here exactly as PXF mirrors it:
        // the input frequencies are the core `ac_frequencies`
        // log-spaced vector over start..=stop at points points
        // (endpoints exact; a single point is the start), each
        // refused on a crossing `f_in + k*f0 = 0`, `|k| <= H`, at
        // the core's 1e-9 relative tolerance.
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        let pac = |period: &str, harmonics: &str, start: &str, stop: &str, points: &str| {
            format!(
                r##","pacPeriod":{period},"pacHarmonics":{harmonics},"pacStartFrequency":{start},"pacStopFrequency":{stop},"pacPoints":{points}"##
            )
        };
        // Endpoint crossing (1 kHz at period 1e-3, sideband k = -1),
        // an interior generated point crossing (the middle of
        // 250..=4000 at 3 points is exactly 1000 Hz; neither endpoint
        // crosses at H = 1), and the audit extreme (period 1e-9,
        // start = stop = 1e9, H = 1: f0 = 1e9 Hz).
        let cases: Vec<(String, String)> = vec![
            (
                pac("1e-3", "1", "1000", "1700", "2"),
                "'pacStartFrequency'/'pacStopFrequency' must not cross DC at a \
                 sideband, found pacPeriod '1e-3', pacStartFrequency '1000' \
                 and pacStopFrequency '1700': input frequency 1e3 Hz crosses \
                 DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
                 tolerance 1e-9, f0 = 1e3 Hz, harmonics = 1)"
                    .to_string(),
            ),
            (
                pac("1e-3", "1", "250", "4000", "3"),
                "'pacStartFrequency'/'pacStopFrequency' must not cross DC at a \
                 sideband, found pacPeriod '1e-3', pacStartFrequency '250' \
                 and pacStopFrequency '4000': input frequency 1e3 Hz crosses \
                 DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
                 tolerance 1e-9, f0 = 1e3 Hz, harmonics = 1)"
                    .to_string(),
            ),
            (
                pac("1e-9", "1", "1e9", "1e9", "1"),
                "'pacStartFrequency'/'pacStopFrequency' must not cross DC at a \
                 sideband, found pacPeriod '1e-9', pacStartFrequency '1e9' \
                 and pacStopFrequency '1e9': input frequency 1e9 Hz crosses \
                 DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
                 tolerance 1e-9, f0 = 9.999999999999999e8 Hz, harmonics = 1)"
                    .to_string(),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
            }
        }
        // A refused save stores nothing, on every kind.
        let root = temporary("pac-dc-crossing");
        for (kind, template) in templates {
            let spec = parse(&template.replace("__EXTRA__", &cases[0].0)).unwrap();
            let error = ExperimentStore::save_new(&root, "bad", kind, &spec).unwrap_err();
            assert_eq!(error.to_string(), cases[0].1, "{kind}");
            assert!(!ExperimentStore::root(&root).exists(), "{kind}");
        }
        // Clear of the tolerance (2e-6 Hz from the 1 kHz crossing,
        // twice the 1e-6 Hz tolerance there) and the ordinary valid
        // sweep stay accepted; the DC refusal also wins over a
        // wrong-typed `pacSteps` (it runs before the steps key,
        // mirroring PXF).
        for extra in [
            pac("1e-3", "1", "1000.000002", "1700", "2"),
            pac("1e-3", "1", "300", "1700", "2"),
        ] {
            for (kind, template) in templates {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {extra}"
                );
            }
        }
        let spec = parse(
            &templates[0]
                .1
                .replace("__EXTRA__", &format!(r#"{},"pacSteps":"x""#, cases[0].0)),
        )
        .unwrap();
        assert_eq!(
            experiment_validate_spec("corners", &spec).unwrap_err(),
            cases[0].1
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pxf_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        // A full PXF extra (the six required keys), built from raw
        // JSON value texts so wrong-type cases stay exact.
        let pxf = |period: &str,
                   harmonics: &str,
                   sources: &str,
                   start: &str,
                   stop: &str,
                   points: &str| {
            format!(
                r##","pxfPeriod":{period},"pxfHarmonics":{harmonics},"pxfInputSources":{sources},"pxfStartFrequency":{start},"pxfStopFrequency":{stop},"pxfPoints":{points}"##
            )
        };
        let two_probes = r#"["VPROBE","IPROBE"]"#;
        let valid_pxf = pxf("1e-3", "1", two_probes, "300", "1700", "2");
        let valid_pac = r##","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2"##;
        // A valid PXF extra with one required key omitted.
        let pxf_missing = |missing: &str| {
            let entries = [
                ("pxfPeriod", "1e-3"),
                ("pxfHarmonics", "1"),
                ("pxfInputSources", r#"["VPROBE","IPROBE"]"#),
                ("pxfStartFrequency", "300"),
                ("pxfStopFrequency", "1700"),
                ("pxfPoints", "2"),
            ];
            let mut extra = String::new();
            for (key, value) in entries {
                if key != missing {
                    extra.push_str(&format!(r##","{key}":{value}"##));
                }
            }
            extra
        };
        const MUTUAL_DRIVEN_PXF: &str = "'pssPeriod'/'pxfPeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_AUTO_PXF: &str = "'pssAutoPeriod'/'pxfPeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_HB_PXF: &str = "'hbPeriod'/'pxfPeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_DC_PXF: &str = "'dcSource'/'pxfPeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_TRAN_PXF: &str = "'tranStop'/'pxfPeriod' are mutually exclusive; \
             tranStop/tranStep and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_AC_PXF: &str = "'acFreq'/'pxfPeriod' are mutually exclusive; \
             acFreq and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_NOISE_PXF: &str = "'noiseFreq'/'pxfPeriod' are mutually exclusive; \
             noiseFreq and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_PAC_PXF: &str = "'pacPeriod'/'pxfPeriod' are mutually exclusive; \
             pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/pacPoints/\
             pacInputSource and pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints must not be given together";
        const GROUP_SUFFIX: &str = "pxfPeriod, pxfHarmonics, pxfInputSources, \
             pxfStartFrequency, pxfStopFrequency and pxfPoints must be given together";
        const PAC_GROUP_SUFFIX: &str = "pacPeriod, pacHarmonics, pacStartFrequency, \
             pacStopFrequency and pacPoints must be given together";
        // The DC-crossing refusal for a 1 kHz first input frequency
        // at period 1e-3 (f0 = 1000 Hz, sideband k = -1), stated
        // with the stored texts and the core's 1e-9 tolerance.
        const DC_CROSSING_300_1700: &str = "'pxfStartFrequency'/'pxfStopFrequency' \
             must not cross DC at a sideband, found pxfPeriod '1e-3', \
             pxfStartFrequency '1000' and pxfStopFrequency '1700': input \
             frequency 1e3 Hz crosses DC at sideband k = -1 \
             (f_in + k*f0 = 0 within relative tolerance 1e-9, f0 = 1e3 Hz, \
             harmonics = 1)";
        // Absent, a valid six-key PXF set, and valid variants (a
        // single probe; verbatim-distinct probes `"VPROBE"` /
        // `"VPROBE "` -- the core's duplicate rule is exact string
        // equality, no trim-folding; equal start/stop; a frequency
        // just outside the DC-crossing tolerance) round-trip
        // save/open on every kind with their exact stored texts
        // preserved, the array in compact canonical spelling; the
        // absent specs store no PXF key at all (byte-identical
        // legacy).
        let root = temporary("pxf-keys-ok");
        for (kind, template) in templates {
            for (suffix, extra, needle) in [
                ("absent", "".to_string(), None),
                (
                    "six",
                    valid_pxf.clone(),
                    Some(r#""pxfInputSources":["VPROBE","IPROBE"]"#),
                ),
                (
                    "single",
                    pxf("1e-3", "1", r#"["VPROBE"]"#, "300", "1700", "2"),
                    Some(r#""pxfInputSources":["VPROBE"]"#),
                ),
                (
                    "space-distinct",
                    pxf("1e-3", "1", r#"["VPROBE","VPROBE "]"#, "300", "1700", "2"),
                    Some(r#""pxfInputSources":["VPROBE","VPROBE "]"#),
                ),
                (
                    "equal",
                    pxf("1e-3", "10", two_probes, "300", "300", "1"),
                    Some(r#""pxfStopFrequency":300"#),
                ),
                (
                    "near-crossing",
                    pxf("1e-3", "1", two_probes, "1000.000002", "1700", "2"),
                    Some(r#""pxfStartFrequency":1000.000002"#),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
                let name = format!("{kind}-pxf-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                match needle {
                    Some(needle) => {
                        assert!(text.contains(needle), "{kind} {suffix}: {text}");
                    }
                    None => {
                        assert!(!text.contains("pxfPeriod"), "{kind}: {text}");
                        assert!(!text.contains("pxfInputSources"), "{kind}: {text}");
                    }
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Each missing required key (and a present null alone) is
        // the named pairing refusal -- first present key and first
        // missing key in key order -- at validate, at save
        // (storing nothing), and at open of a hand-written stored
        // file, on every kind.
        let missing_cases: Vec<(String, String)> = vec![
            (
                pxf_missing("pxfPeriod"),
                format!("'pxfHarmonics' requires 'pxfPeriod'; {GROUP_SUFFIX}"),
            ),
            (
                pxf_missing("pxfHarmonics"),
                format!("'pxfPeriod' requires 'pxfHarmonics'; {GROUP_SUFFIX}"),
            ),
            (
                pxf_missing("pxfInputSources"),
                format!("'pxfPeriod' requires 'pxfInputSources'; {GROUP_SUFFIX}"),
            ),
            (
                pxf_missing("pxfStartFrequency"),
                format!("'pxfPeriod' requires 'pxfStartFrequency'; {GROUP_SUFFIX}"),
            ),
            (
                pxf_missing("pxfStopFrequency"),
                format!("'pxfPeriod' requires 'pxfStopFrequency'; {GROUP_SUFFIX}"),
            ),
            (
                pxf_missing("pxfPoints"),
                format!("'pxfPeriod' requires 'pxfPoints'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pxfPoints":2"##.to_string(),
                format!("'pxfPoints' requires 'pxfPeriod'; {GROUP_SUFFIX}"),
            ),
            // A present null counts as present for the grouping (and
            // is then not examined as a value).
            (
                r##","pxfPeriod":null"##.to_string(),
                format!("'pxfPeriod' requires 'pxfHarmonics'; {GROUP_SUFFIX}"),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &missing_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pxf-keys-missing");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }
        // The same missing-key refusals fire at open on every kind.
        let root = temporary("pxf-keys-missing-open");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (index, (extra, needle)) in missing_cases.iter().enumerate() {
                let name = format!("missing{index}-pxf-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();

        // Wrong-typed, non-finite, out-of-range, misordered,
        // malformed-probe-list, and DC-crossing values are the
        // named refusals on every kind, storing nothing. The probe
        // cases pin the core's exact semantics: blank is
        // `trim().is_empty()`, duplicates are verbatim equality
        // (indices named), and the check order is element type,
        // blank, count, duplicates.
        let value_cases: Vec<(String, String)> = vec![
            (
                pxf(r#""1e-3""#, "1", two_probes, "300", "1700", "2"),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                pxf("null", "1", two_probes, "300", "1700", "2"),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                pxf("1e999", "1", two_probes, "300", "1700", "2"),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                pxf("0", "1", two_probes, "300", "1700", "2"),
                "'pxfPeriod' must be positive, found '0'".to_string(),
            ),
            (
                pxf("-1e-3", "1", two_probes, "300", "1700", "2"),
                "'pxfPeriod' must be positive, found '-1e-3'".to_string(),
            ),
            (
                pxf("1e-3", "1.5", two_probes, "300", "1700", "2"),
                "'pxfHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", r#""5""#, two_probes, "300", "1700", "2"),
                "'pxfHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", "null", two_probes, "300", "1700", "2"),
                "'pxfHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", "0", two_probes, "300", "1700", "2"),
                "'pxfHarmonics' must be between 1 and 10, found '0'".to_string(),
            ),
            (
                pxf("1e-3", "11", two_probes, "300", "1700", "2"),
                "'pxfHarmonics' must be between 1 and 10, found '11'".to_string(),
            ),
            (
                pxf("1e-3", "1", r#""VPROBE""#, "300", "1700", "2"),
                "'pxfInputSources' must be an array".to_string(),
            ),
            (
                pxf("1e-3", "1", "123", "300", "1700", "2"),
                "'pxfInputSources' must be an array".to_string(),
            ),
            (
                pxf("1e-3", "1", "null", "300", "1700", "2"),
                "'pxfInputSources' must be an array".to_string(),
            ),
            (
                pxf("1e-3", "1", r#"["VPROBE",123]"#, "300", "1700", "2"),
                "'pxfInputSources[1]' must be a string".to_string(),
            ),
            (
                pxf("1e-3", "1", r#"["VPROBE",null]"#, "300", "1700", "2"),
                "'pxfInputSources[1]' must be a string".to_string(),
            ),
            (
                pxf("1e-3", "1", r#"[""]"#, "300", "1700", "2"),
                "'pxfInputSources[0]' must be a non-blank string".to_string(),
            ),
            (
                pxf("1e-3", "1", r#"["VPROBE","  "]"#, "300", "1700", "2"),
                "'pxfInputSources[1]' must be a non-blank string".to_string(),
            ),
            (
                pxf("1e-3", "1", "[]", "300", "1700", "2"),
                "'pxfInputSources' must contain between 1 and 8 entries, found '0'".to_string(),
            ),
            (
                pxf(
                    "1e-3",
                    "1",
                    r#"["P1","P2","P3","P4","P5","P6","P7","P8","P9"]"#,
                    "300",
                    "1700",
                    "2",
                ),
                "'pxfInputSources' must contain between 1 and 8 entries, found '9'".to_string(),
            ),
            (
                pxf(
                    "1e-3",
                    "1",
                    r#"["VPROBE","IPROBE","VPROBE"]"#,
                    "300",
                    "1700",
                    "2",
                ),
                "'pxfInputSources' contains duplicate probe 'VPROBE' at indices 0 and 2"
                    .to_string(),
            ),
            (
                pxf("1e-3", "1", r#"["IPROBE","IPROBE"]"#, "300", "1700", "2"),
                "'pxfInputSources' contains duplicate probe 'IPROBE' at indices 0 and 1"
                    .to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, r#""300""#, "1700", "2"),
                "'pxfStartFrequency' must be a finite number".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "null", "1700", "2"),
                "'pxfStartFrequency' must be a finite number".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "1e999", "1700", "2"),
                "'pxfStartFrequency' must be a finite number".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "0", "1700", "2"),
                "'pxfStartFrequency' must be positive, found '0'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "-300", "1700", "2"),
                "'pxfStartFrequency' must be positive, found '-300'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", r#""1700""#, "2"),
                "'pxfStopFrequency' must be a finite number".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1e999", "2"),
                "'pxfStopFrequency' must be a finite number".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "0", "2"),
                "'pxfStopFrequency' must be positive, found '0'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "-1700", "2"),
                "'pxfStopFrequency' must be positive, found '-1700'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1700", "0"),
                "'pxfPoints' must be between 1 and 64, found '0'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1700", "65"),
                "'pxfPoints' must be between 1 and 64, found '65'".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1700", "1.5"),
                "'pxfPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1700", r#""2""#),
                "'pxfPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "300", "1700", "null"),
                "'pxfPoints' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pxf("1e-3", "1", two_probes, "1700", "300", "2"),
                "'pxfStopFrequency' must be greater than or equal to \
                 'pxfStartFrequency', found pxfStartFrequency '1700' \
                 and pxfStopFrequency '300'"
                    .to_string(),
            ),
            // DC-crossing mirrored: the first frequency is exactly
            // the k = -1 crossing (f0 = 1000 Hz at period 1e-3).
            (
                pxf("1e-3", "1", two_probes, "1000", "1700", "2"),
                DC_CROSSING_300_1700.to_string(),
            ),
            // A single-point sweep sitting on the crossing refuses
            // the same way, harmonics named as stored.
            (
                pxf("1e-3", "2", two_probes, "1000", "1000", "1"),
                "'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a \
                 sideband, found pxfPeriod '1e-3', pxfStartFrequency '1000' \
                 and pxfStopFrequency '1000': input frequency 1e3 Hz crosses \
                 DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
                 tolerance 1e-9, f0 = 1e3 Hz, harmonics = 2)"
                    .to_string(),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &value_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pxf-keys-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Any PXF key together with either PSS pair, the HB pair,
        // the DC quad, the tran pair, `acFreq`, `noiseFreq`, or any
        // PAC key is the named PXF mutual-exclusion refusal on
        // every kind, driven wording first, then autonomous, then
        // HB, then DC, then tran, then AC, then noise, then PAC.
        // The mutual exclusion fires before the PXF grouping and
        // values: an incomplete PXF set (and a wrong-typed PXF
        // value) alongside a prior selection still gets the mutual
        // wording.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pxf}"##),
                    MUTUAL_DRIVEN_PXF,
                ),
                (
                    format!(r##","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11{valid_pxf}"##),
                    MUTUAL_AUTO_PXF,
                ),
                (
                    format!(r##","hbPeriod":1.25e-3,"hbHarmonics":5{valid_pxf}"##),
                    MUTUAL_HB_PXF,
                ),
                (
                    format!(
                        r##","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3{valid_pxf}"##
                    ),
                    MUTUAL_DC_PXF,
                ),
                (
                    format!(r##","tranStop":0.0011,"tranStep":0.00001{valid_pxf}"##),
                    MUTUAL_TRAN_PXF,
                ),
                (format!(r##","acFreq":1000{valid_pxf}"##), MUTUAL_AC_PXF),
                (
                    format!(r##","noiseFreq":1000{valid_pxf}"##),
                    MUTUAL_NOISE_PXF,
                ),
                (format!(r##"{valid_pac}{valid_pxf}"##), MUTUAL_PAC_PXF),
                // Incomplete PXF set + prior selection: mutual wins
                // over grouping.
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pxfPeriod":1e-3"##.to_string(),
                    MUTUAL_DRIVEN_PXF,
                ),
                (
                    r##","acFreq":1000,"pxfPoints":2"##.to_string(),
                    MUTUAL_AC_PXF,
                ),
                // Wrong-typed PXF value + prior selection: mutual
                // wins over the value.
                (
                    format!(
                        r##","tranStop":0.0011,"tranStep":0.00001{}"##,
                        pxf(r#""bad""#, "1", two_probes, "300", "1700", "2")
                    ),
                    MUTUAL_TRAN_PXF,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pxf-keys-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): every PAC error wins over
        // the PXF mutual exclusion; the PXF mutual exclusion wins
        // over the PXF grouping, the PXF values, and `persist`; the
        // PXF grouping wins over the PXF values and `persist`; the
        // PXF values (including the progression bound and the
        // mirrored DC-crossing bound) win over `persist`; a valid
        // PXF set with a bad `persist` reaches `persist`.
        let ordering: Vec<(String, String)> = vec![
            // A PAC grouping error wins over the PXF/PAC mutual.
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":1e-3{valid_pxf}}}"#
                ),
                format!("'pacPeriod' requires 'pacHarmonics'; {PAC_GROUP_SUFFIX}"),
            ),
            // A PAC value error wins over the PXF/PAC mutual.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":"bad","pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2{valid_pxf}}}"##
                ),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            // PXF mutual (noise) wins over grouping and `persist`.
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","noiseFreq":1000,"pxfPeriod":1e-3,"persist":"yes"}"#.to_string(),
                MUTUAL_NOISE_PXF.to_string(),
            ),
            // PXF mutual (driven) wins over values and `persist`.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{},"persist":"yes"}}"##,
                    pxf(r#""bad""#, "1", two_probes, "300", "1700", "2")
                ),
                MUTUAL_DRIVEN_PXF.to_string(),
            ),
            // PXF grouping wins over values and `persist`.
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPoints":2,"persist":"yes"}"#.to_string(),
                format!("'pxfPoints' requires 'pxfPeriod'; {GROUP_SUFFIX}"),
            ),
            // PXF values win over `persist`.
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    pxf(r#""bad""#, "1", two_probes, "300", "1700", "2")
                ),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"#,
                    pxf("1e-3", "1", two_probes, "1700", "300", "2")
                ),
                "'pxfStopFrequency' must be greater than or equal to \
                 'pxfStartFrequency', found pxfStartFrequency '1700' \
                 and pxfStopFrequency '300'"
                    .to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"#,
                    pxf("1e-3", "1", two_probes, "1000", "1700", "2")
                ),
                DC_CROSSING_300_1700.to_string(),
            ),
            // A valid PXF set reaches `persist`.
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pxf},"persist":"yes"}}"#
                ),
                "'persist' must be a boolean".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored
        // file on every kind; absent and valid PXF specs (exact
        // text preserved, array spelling compact) open.
        let root = temporary("pxf-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-pxf-{kind}"), "".to_string()),
                (format!("good-pxf-{kind}"), valid_pxf.clone()),
                (
                    format!("good-pxf-space-{kind}"),
                    pxf("1e-3", "1", r#"["VPROBE","VPROBE "]"#, "300", "1700", "2"),
                ),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "bad-points",
                    pxf("1e-3", "1", two_probes, "300", "1700", "65"),
                    "'pxfPoints' must be between 1 and 64, found '65'".to_string(),
                ),
                (
                    "missing-points",
                    pxf_missing("pxfPoints"),
                    format!("'pxfPeriod' requires 'pxfPoints'; {GROUP_SUFFIX}"),
                ),
                (
                    "start-after-stop",
                    pxf("1e-3", "1", two_probes, "1700", "300", "2"),
                    "'pxfStopFrequency' must be greater than or equal to \
                     'pxfStartFrequency', found pxfStartFrequency '1700' \
                     and pxfStopFrequency '300'"
                        .to_string(),
                ),
                (
                    "sources-not-array",
                    pxf("1e-3", "1", r#""VPROBE""#, "300", "1700", "2"),
                    "'pxfInputSources' must be an array".to_string(),
                ),
                (
                    "sources-duplicate",
                    pxf(
                        "1e-3",
                        "1",
                        r#"["VPROBE","IPROBE","VPROBE"]"#,
                        "300",
                        "1700",
                        "2",
                    ),
                    "'pxfInputSources' contains duplicate probe 'VPROBE' at indices 0 and 2"
                        .to_string(),
                ),
                (
                    "dc-crossing",
                    pxf("1e-3", "1", two_probes, "1000", "1700", "2"),
                    DC_CROSSING_300_1700.to_string(),
                ),
                (
                    "driven-and-pxf",
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pxf}"##),
                    MUTUAL_DRIVEN_PXF.to_string(),
                ),
                (
                    "pac-and-pxf",
                    format!(r##"{valid_pac}{valid_pxf}"##),
                    MUTUAL_PAC_PXF.to_string(),
                ),
            ] {
                let name = format!("{case}-pxf-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pnoise_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        // A full PNoise extra (the three required keys), built from
        // raw JSON value texts so wrong-type cases stay exact.
        let pnoise = |period: &str, harmonics: &str, freq: &str| {
            format!(
                r##","pnoisePeriod":{period},"pnoiseHarmonics":{harmonics},"pnoiseFreq":{freq}"##
            )
        };
        let valid_pnoise = pnoise("1e-3", "1", "300");
        let valid_pac = r##","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2"##;
        let valid_pxf = r##","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2"##;
        // A valid PNoise extra with one required key omitted.
        let pnoise_missing = |missing: &str| {
            let entries = [
                ("pnoisePeriod", "1e-3"),
                ("pnoiseHarmonics", "1"),
                ("pnoiseFreq", "300"),
            ];
            let mut extra = String::new();
            for (key, value) in entries {
                if key != missing {
                    extra.push_str(&format!(r##","{key}":{value}"##));
                }
            }
            extra
        };
        const GROUP_SUFFIX: &str =
            "pnoisePeriod, pnoiseHarmonics and pnoiseFreq must be given together";
        const MUTUAL_DRIVEN_PNOISE: &str = "'pssPeriod'/'pnoisePeriod' are mutually exclusive; \
             pssPeriod/pssTimeStep and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be \
             given together";
        const MUTUAL_AUTO_PNOISE: &str = "'pssAutoPeriod'/'pnoisePeriod' are mutually exclusive; \
             pssAutoPeriod/pssAutoTimeStep and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must \
             not be given together";
        const MUTUAL_HB_PNOISE: &str = "'hbPeriod'/'pnoisePeriod' are mutually exclusive; \
             hbPeriod/hbHarmonics and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be \
             given together";
        const MUTUAL_DC_PNOISE: &str = "'dcSource'/'pnoisePeriod' are mutually exclusive; \
             dcSource/dcStart/dcStop/dcStep and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must \
             not be given together";
        const MUTUAL_TRAN_PNOISE: &str = "'tranStop'/'pnoisePeriod' are mutually exclusive; \
             tranStop/tranStep and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given \
             together";
        const MUTUAL_AC_PNOISE: &str = "'acFreq'/'pnoisePeriod' are mutually exclusive; \
             acFreq and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given together";
        const MUTUAL_NOISE_PNOISE: &str = "'noiseFreq'/'pnoisePeriod' are mutually exclusive; \
             noiseFreq and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given together";
        const MUTUAL_PAC_PNOISE: &str = "'pacPeriod'/'pnoisePeriod' are mutually exclusive; \
             pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/pacPoints/\
             pacInputSource and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given \
             together";
        const MUTUAL_PXF_PNOISE: &str = "'pxfPeriod'/'pnoisePeriod' are mutually exclusive; \
             pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/pxfStopFrequency/\
             pxfPoints and pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given together";
        // The DC-crossing refusal for f0 = 1000 Hz at period 1e-3,
        // sideband k = -1, stated with the stored texts and the
        // core's 1e-9 tolerance.
        const DC_CROSSING: &str = "'pnoiseFreq' must not cross DC at a sideband, found \
             pnoisePeriod '1e-3' and pnoiseFreq '1000': output frequency 1e3 Hz \
             crosses DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
             tolerance 1e-9, f0 = 1e3 Hz, harmonics = 1)";
        // Absent and valid PNoise sets (including a frequency just
        // outside the DC-crossing tolerance and a higher harmonic
        // count clear of every crossing) round-trip save/open on
        // every kind with their exact stored texts preserved; the
        // absent specs store no PNoise key at all (byte-identical
        // legacy).
        let root = temporary("pnoise-keys-ok");
        for (kind, template) in templates {
            for (suffix, extra, needle) in [
                ("absent", "".to_string(), None),
                ("trio", valid_pnoise.clone(), Some(r#""pnoiseFreq":300"#)),
                (
                    "near-crossing",
                    pnoise("1e-3", "1", "1000.000002"),
                    Some(r#""pnoiseFreq":1000.000002"#),
                ),
                (
                    "harmonics10",
                    pnoise("1e-3", "10", "2500"),
                    Some(r#""pnoiseHarmonics":10"#),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
                let name = format!("{kind}-pnoise-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                match needle {
                    Some(needle) => {
                        assert!(text.contains(needle), "{kind} {suffix}: {text}");
                        assert!(
                            text.contains(r#""pnoisePeriod":1e-3"#),
                            "{kind} {suffix}: {text}"
                        );
                    }
                    None => {
                        assert!(!text.contains("pnoisePeriod"), "{kind}: {text}");
                        assert!(!text.contains("pnoiseFreq"), "{kind}: {text}");
                    }
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Each missing required key (and a present null / a lone
        // freq) is the named pairing refusal -- first present key
        // and first missing key in key order -- at validate, at
        // save (storing nothing), and at open, on every kind.
        let missing_cases: Vec<(String, String)> = vec![
            (
                pnoise_missing("pnoisePeriod"),
                format!("'pnoiseHarmonics' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                pnoise_missing("pnoiseHarmonics"),
                format!("'pnoisePeriod' requires 'pnoiseHarmonics'; {GROUP_SUFFIX}"),
            ),
            (
                pnoise_missing("pnoiseFreq"),
                format!("'pnoisePeriod' requires 'pnoiseFreq'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pnoiseFreq":300"##.to_string(),
                format!("'pnoiseFreq' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pnoisePeriod":null"##.to_string(),
                format!("'pnoisePeriod' requires 'pnoiseHarmonics'; {GROUP_SUFFIX}"),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &missing_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pnoise-keys-missing");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }
        let root = temporary("pnoise-keys-missing-open");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (index, (extra, needle)) in missing_cases.iter().enumerate() {
                let name = format!("missing{index}-pnoise-{kind}");
                let spec_text = template.replace("__EXTRA__", extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();

        // Wrong-typed (string/null/bool), non-finite (`1e999`),
        // non-positive, and out-of-range values in key order are
        // the named refusals on every kind, storing nothing.
        let value_cases: Vec<(String, String)> = vec![
            (
                pnoise(r#""1e-3""#, "1", "300"),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                pnoise("null", "1", "300"),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                pnoise("true", "1", "300"),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                pnoise("1e999", "1", "300"),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                pnoise("0", "1", "300"),
                "'pnoisePeriod' must be positive, found '0'".to_string(),
            ),
            (
                pnoise("-1e-3", "1", "300"),
                "'pnoisePeriod' must be positive, found '-1e-3'".to_string(),
            ),
            (
                pnoise("1e-3", "1.5", "300"),
                "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pnoise("1e-3", r#""1""#, "300"),
                "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pnoise("1e-3", "null", "300"),
                "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pnoise("1e-3", "true", "300"),
                "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pnoise("1e-3", "1e999", "300"),
                "'pnoiseHarmonics' must be an unsigned 64-bit integer".to_string(),
            ),
            (
                pnoise("1e-3", "0", "300"),
                "'pnoiseHarmonics' must be between 1 and 10, found '0'".to_string(),
            ),
            (
                pnoise("1e-3", "11", "300"),
                "'pnoiseHarmonics' must be between 1 and 10, found '11'".to_string(),
            ),
            (
                pnoise("1e-3", "1", r#""300""#),
                "'pnoiseFreq' must be a finite number".to_string(),
            ),
            (
                pnoise("1e-3", "1", "null"),
                "'pnoiseFreq' must be a finite number".to_string(),
            ),
            (
                pnoise("1e-3", "1", "true"),
                "'pnoiseFreq' must be a finite number".to_string(),
            ),
            (
                pnoise("1e-3", "1", "1e999"),
                "'pnoiseFreq' must be a finite number".to_string(),
            ),
            (
                pnoise("1e-3", "1", "0"),
                "'pnoiseFreq' must be positive, found '0'".to_string(),
            ),
            (
                pnoise("1e-3", "1", "-300"),
                "'pnoiseFreq' must be positive, found '-300'".to_string(),
            ),
            // DC-crossing mirrored: the single frequency is
            // exactly k = -1 (f0 = 1000 Hz at period 1e-3).
            (pnoise("1e-3", "1", "1000"), DC_CROSSING.to_string()),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &value_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pnoise-keys-bad-value");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), *needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Any PNoise key together with either PSS pair, the HB
        // pair, the DC quad, the tran pair, `acFreq`, `noiseFreq`,
        // any PAC key, or any PXF key is the named PNoise
        // mutual-exclusion refusal on every kind, driven wording
        // first and PXF wording last. Mutual wins over grouping
        // and over values.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pnoise}"##),
                    MUTUAL_DRIVEN_PNOISE,
                ),
                (
                    format!(r##","pssAutoPeriod":8e-9,"pssAutoTimeStep":4e-11{valid_pnoise}"##),
                    MUTUAL_AUTO_PNOISE,
                ),
                (
                    format!(r##","hbPeriod":1.25e-3,"hbHarmonics":5{valid_pnoise}"##),
                    MUTUAL_HB_PNOISE,
                ),
                (
                    format!(
                        r##","dcSource":"V_V1","dcStart":0,"dcStop":1.8,"dcStep":0.3{valid_pnoise}"##
                    ),
                    MUTUAL_DC_PNOISE,
                ),
                (
                    format!(r##","tranStop":0.0011,"tranStep":0.00001{valid_pnoise}"##),
                    MUTUAL_TRAN_PNOISE,
                ),
                (
                    format!(r##","acFreq":1000{valid_pnoise}"##),
                    MUTUAL_AC_PNOISE,
                ),
                (
                    format!(r##","noiseFreq":1000{valid_pnoise}"##),
                    MUTUAL_NOISE_PNOISE,
                ),
                (format!(r##"{valid_pac}{valid_pnoise}"##), MUTUAL_PAC_PNOISE),
                (format!(r##"{valid_pxf}{valid_pnoise}"##), MUTUAL_PXF_PNOISE),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pnoisePeriod":1e-3"##
                        .to_string(),
                    MUTUAL_DRIVEN_PNOISE,
                ),
                (
                    format!(
                        r##","tranStop":0.0011,"tranStep":0.00001{}"##,
                        pnoise(r#""bad""#, "1", "300")
                    ),
                    MUTUAL_TRAN_PNOISE,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("pnoise-keys-mutual");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Ordering (corners exemplars): PXF errors win over the
        // PNoise mutual exclusion; the PNoise mutual exclusion
        // wins over the PNoise grouping, the PNoise values, and
        // `persist`; the PNoise grouping wins over the values and
        // `persist`; the PNoise values (including the mirrored
        // DC-crossing bound) win over `persist`; a valid PNoise
        // set with a bad `persist` reaches `persist`.
        let ordering: Vec<(String, String)> = vec![
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":1e-3{valid_pnoise}}}"#
                ),
                "'pxfPeriod' requires 'pxfHarmonics'; pxfPeriod, pxfHarmonics, \
                 pxfInputSources, pxfStartFrequency, pxfStopFrequency and pxfPoints \
                 must be given together"
                    .to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":"bad","pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2{valid_pnoise}}}"##
                ),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":1000,"pnoisePeriod":1e-3,"persist":"yes"}"#.to_string(),
                MUTUAL_AC_PNOISE.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{},"persist":"yes"}}"##,
                    pnoise(r#""bad""#, "1", "300")
                ),
                MUTUAL_DRIVEN_PNOISE.to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pnoiseFreq":300,"persist":"yes"}"#.to_string(),
                format!("'pnoiseFreq' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    pnoise(r#""bad""#, "1", "300")
                ),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"#,
                    pnoise("1e-3", "1", "1000")
                ),
                DC_CROSSING.to_string(),
            ),
            (
                format!(
                    r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pnoise},"persist":"yes"}}"#
                ),
                "'persist' must be a boolean".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored
        // file on every kind; absent and valid PNoise specs open.
        let root = temporary("pnoise-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (kind, template) in templates {
            for (name, extra) in [
                (format!("good-absent-pnoise-{kind}"), "".to_string()),
                (format!("good-pnoise-{kind}"), valid_pnoise.clone()),
            ] {
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{name}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&parse(&spec_text).unwrap()),
                    "{name}"
                );
            }
            for (case, extra, needle) in [
                (
                    "harmonics-range",
                    pnoise("1e-3", "11", "300"),
                    "'pnoiseHarmonics' must be between 1 and 10, found '11'".to_string(),
                ),
                (
                    "missing-freq",
                    pnoise_missing("pnoiseFreq"),
                    format!("'pnoisePeriod' requires 'pnoiseFreq'; {GROUP_SUFFIX}"),
                ),
                (
                    "freq-not-positive",
                    pnoise("1e-3", "1", "0"),
                    "'pnoiseFreq' must be positive, found '0'".to_string(),
                ),
                (
                    "dc-crossing",
                    pnoise("1e-3", "1", "1000"),
                    DC_CROSSING.to_string(),
                ),
                (
                    "driven-and-pnoise",
                    format!(r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{valid_pnoise}"##),
                    MUTUAL_DRIVEN_PNOISE.to_string(),
                ),
                (
                    "pxf-and-pnoise",
                    format!(r##"{valid_pxf}{valid_pnoise}"##),
                    MUTUAL_PXF_PNOISE.to_string(),
                ),
            ] {
                let name = format!("{case}-pnoise-{kind}");
                let spec_text = template.replace("__EXTRA__", &extra);
                std::fs::write(
                    ExperimentStore::root(&root).join(format!("{name}.json")),
                    format!(r#"{{"kind":"{kind}","spec":{spec_text}}}"#),
                )
                .unwrap();
                let error = ExperimentStore::open(&root, &name).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("invalid spec for kind '{kind}': {needle}")),
                    "{name}: {error}"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pnoise_referral_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        // A full PNoise extra (the trio plus a raw referral suffix),
        // built from raw JSON value texts so wrong-type cases stay
        // exact.
        let trio_ref = |period: &str, harmonics: &str, freq: &str, extra: &str| {
            format!(
                r##","pnoisePeriod":{period},"pnoiseHarmonics":{harmonics},"pnoiseFreq":{freq}{extra}"##
            )
        };
        let valid_pac = r##","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2"##;
        let valid_pxf = r##","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2"##;
        const GROUP_SUFFIX: &str =
            "pnoisePeriod, pnoiseHarmonics and pnoiseFreq must be given together";
        const MUTUAL_AC_REF_SOURCE: &str = "'acFreq'/'pnoisePeriod' are mutually exclusive; \
             acFreq and pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseInputSource must not \
             be given together";
        const MUTUAL_DRIVEN_REF_SOURCE: &str = "'pssPeriod'/'pnoisePeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseInputSource must not be given \
             together";
        const MUTUAL_DRIVEN_REF_SIDEBAND: &str = "'pssPeriod'/'pnoisePeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseConversionSideband must not be \
             given together";
        const MUTUAL_PAC_REF_SOURCE: &str = "'pacPeriod'/'pnoisePeriod' are mutually \
             exclusive; pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
             pacPoints/pacInputSource and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseInputSource must not be given \
             together";
        const MUTUAL_PXF_REF_BOTH: &str = "'pxfPeriod'/'pnoisePeriod' are mutually exclusive; \
             pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/pxfStopFrequency/\
             pxfPoints and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseInputSource/\
             pnoiseConversionSideband must not be given together";
        const PAIR_NO_SOURCE: &str = "'pnoiseConversionSideband' requires \
             'pnoiseInputSource': pnoiseConversionSideband '1' is nonzero while \
             pnoiseInputSource is absent; name the independent source element to drive \
             with a unit phasor for the referral (pnoiseInputSource), or set \
             pnoiseConversionSideband to 0 or absent with pnoiseInputSource absent for \
             referral off";
        const DERIVED_NEGATIVE: &str = "'pnoiseConversionSideband' must give a positive \
             derived input frequency, found pnoisePeriod '1e-3', pnoiseFreq '300' and \
             pnoiseConversionSideband '1': derived input frequency f_in = -7e2 Hz \
             (f_in = pnoiseFreq - κ*f0 with κ = 1 and f0 = 1e3 Hz) must be finite and \
             positive (Hz); choose a pnoiseConversionSideband/pnoiseFreq pair whose \
             derived f_in is positive";
        const DERIVED_DC_CROSSING: &str = "'pnoiseConversionSideband' derived input \
             frequency must not cross DC at a sideband, found pnoisePeriod '1e-3', \
             pnoiseFreq '10000' and pnoiseConversionSideband '5': derived input \
             frequency 5e3 Hz crosses DC at sideband k = -5 (f_in + k*f0 = 0 within \
             relative tolerance 1e-9, f0 = 1e3 Hz, harmonics = 5)";
        const OUTPUT_DC_CROSSING: &str = "'pnoiseFreq' must not cross DC at a sideband, \
             found pnoisePeriod '1e-3' and pnoiseFreq '1000': output frequency 1e3 Hz \
             crosses DC at sideband k = -1 (f_in + k*f0 = 0 within relative tolerance \
             1e-9, f0 = 1e3 Hz, harmonics = 1)";
        // Valid referral sets round-trip save/open on every kind
        // with their exact stored texts preserved; the trio-only
        // set stores no referral key at all (byte-identical
        // legacy), a source-only set stores no sideband key
        // (absent = the carrier 0), and an explicit sideband 0
        // without a source is the carrier referral-off pair.
        let root = temporary("pnoise-ref-keys-ok");
        for (kind, template) in templates {
            for (suffix, extra, needles) in [
                (
                    "trio-only",
                    trio_ref("1e-3", "2", "1700", ""),
                    vec![r#""pnoiseFreq":1700"#],
                ),
                (
                    "source-only",
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"VLO""##),
                    vec![r#""pnoiseInputSource":"VLO""#],
                ),
                (
                    "source-neg-sideband",
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-1"##,
                    ),
                    vec![
                        r#""pnoiseInputSource":"VLO""#,
                        r#""pnoiseConversionSideband":-1"#,
                    ],
                ),
                (
                    "source-zero-sideband",
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":0"##,
                    ),
                    vec![r#""pnoiseConversionSideband":0"#],
                ),
                (
                    "zero-sideband-no-source",
                    trio_ref("1e-3", "2", "1700", r##","pnoiseConversionSideband":0"##),
                    vec![r#""pnoiseConversionSideband":0"#],
                ),
                (
                    "source-pos-sideband",
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":1"##,
                    ),
                    vec![r#""pnoiseConversionSideband":1"#],
                ),
                (
                    "source-sideband-steps",
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-1,"pnoiseSteps":100"##,
                    ),
                    vec![r#""pnoiseConversionSideband":-1"#, r#""pnoiseSteps":100"#],
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
                let name = format!("{kind}-pnoise-ref-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                for needle in &needles {
                    assert!(text.contains(needle), "{kind} {suffix}: {text}");
                }
                assert!(
                    text.contains(r#""pnoisePeriod":1e-3"#),
                    "{kind} {suffix}: {text}"
                );
                match suffix {
                    "trio-only" => {
                        assert!(!text.contains("pnoiseInputSource"), "{kind}: {text}");
                        assert!(!text.contains("pnoiseConversionSideband"), "{kind}: {text}");
                    }
                    "source-only" => {
                        assert!(!text.contains("pnoiseConversionSideband"), "{kind}: {text}");
                    }
                    "zero-sideband-no-source" => {
                        assert!(!text.contains("pnoiseInputSource"), "{kind}: {text}");
                    }
                    _ => {}
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Referral keys alone (or with an incomplete trio) are the
        // trio grouping refusal -- they count as PNoise presence
        // but do not satisfy the trio -- naming the first present
        // key (in group order) and the first missing trio key, on
        // every kind.
        let grouping_cases: Vec<(String, String)> = vec![
            (
                r##","pnoiseInputSource":"VLO""##.to_string(),
                format!("'pnoiseInputSource' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pnoiseConversionSideband":-1"##.to_string(),
                format!("'pnoiseConversionSideband' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pnoisePeriod":1e-3,"pnoiseHarmonics":2,"pnoiseInputSource":"VLO""##
                    .to_string(),
                format!("'pnoisePeriod' requires 'pnoiseFreq'; {GROUP_SUFFIX}"),
            ),
            (
                r##","pnoiseFreq":1700,"pnoiseInputSource":"VLO""##.to_string(),
                format!("'pnoiseFreq' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &grouping_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
            }
        }

        // Wrong-typed, blank, out-of-range, pair, and derived-axis
        // referral values are the named refusals on every kind.
        let value_cases: Vec<(String, String)> = vec![
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":123"##),
                "'pnoiseInputSource' must be a string".to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":null"##),
                "'pnoiseInputSource' must be a string".to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":true"##),
                "'pnoiseInputSource' must be a string".to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":["VLO"]"##),
                "'pnoiseInputSource' must be a string".to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"""##),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"  ""##),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":"-1""##,
                ),
                "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":null"##,
                ),
                "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":true"##,
                ),
                "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":1.5"##,
                ),
                "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":1e999"##,
                ),
                "'pnoiseConversionSideband' must be a signed 64-bit integer".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "10",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":11"##,
                ),
                "'pnoiseConversionSideband' must be between -10 and 10, found '11'".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "10",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-11"##,
                ),
                "'pnoiseConversionSideband' must be between -10 and 10, found '-11'".to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":3"##,
                ),
                "'pnoiseConversionSideband' must be between -2 and 2 \
                 (|pnoiseConversionSideband| <= pnoiseHarmonics), found '3'"
                    .to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "1700",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-3"##,
                ),
                "'pnoiseConversionSideband' must be between -2 and 2 \
                 (|pnoiseConversionSideband| <= pnoiseHarmonics), found '-3'"
                    .to_string(),
            ),
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseConversionSideband":1"##),
                PAIR_NO_SOURCE.to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "2",
                    "300",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":1"##,
                ),
                DERIVED_NEGATIVE.to_string(),
            ),
            (
                trio_ref(
                    "1e-3",
                    "5",
                    "10000",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":5"##,
                ),
                DERIVED_DC_CROSSING.to_string(),
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &value_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
            }
        }
        // Representative referral refusals store nothing at save
        // (corners exemplar, mirroring the trio test's shape).
        for (extra, needle) in [
            (
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"  ""##),
                "'pnoiseInputSource' must be a non-blank string",
            ),
            (
                trio_ref(
                    "1e-3",
                    "5",
                    "10000",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":5"##,
                ),
                DERIVED_DC_CROSSING,
            ),
        ] {
            let spec = parse(&templates[0].1.replace("__EXTRA__", &extra)).unwrap();
            let directory = temporary("pnoise-ref-keys-bad-value");
            let error = ExperimentStore::save_new(&directory, "bad", "corners", &spec).unwrap_err();
            assert_eq!(error.to_string(), needle, "{extra}");
            assert!(!ExperimentStore::root(&directory).exists(), "{extra}");
            std::fs::remove_dir_all(directory).unwrap();
        }

        // Referral keys count as PNoise presence for the mutual
        // exclusions against every prior mode (PXF included), with
        // the group spelling gaining the present referral keys,
        // on every kind. Mutual wins over grouping.
        let mutual_cases: Vec<(String, &str)> = vec![
            (
                r##","acFreq":1000,"pnoiseInputSource":"VLO""##.to_string(),
                MUTUAL_AC_REF_SOURCE,
            ),
            (
                r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pnoiseConversionSideband":-1"##
                    .to_string(),
                MUTUAL_DRIVEN_REF_SIDEBAND,
            ),
            (
                format!(
                    r##"{valid_pac}{}"##,
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"VLO""##)
                ),
                MUTUAL_PAC_REF_SOURCE,
            ),
            (
                format!(
                    r##"{valid_pxf}{}"##,
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-1"##
                    )
                ),
                MUTUAL_PXF_REF_BOTH,
            ),
        ];
        for (kind, template) in templates {
            for (extra, needle) in &mutual_cases {
                let spec = parse(&template.replace("__EXTRA__", extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    *needle,
                    "{kind} {extra}"
                );
            }
        }

        // Ordering (corners exemplars): PXF errors win over the
        // PNoise mutual exclusion; the PNoise mutual exclusion
        // wins over the trio grouping and over referral values;
        // the trio grouping wins over referral values; the trio
        // values (including the output DC-crossing bound) win over
        // referral values; referral values (including the derived
        // bounds) win over `pnoiseSteps` and `persist`; a valid
        // referral set reaches `pnoiseSteps`/`persist`.
        let ordering: Vec<(String, String)> = vec![
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":1e-3{}}}"##,
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"VLO""##)
                ),
                "'pxfPeriod' requires 'pxfHarmonics'; pxfPeriod, pxfHarmonics, \
                 pxfInputSources, pxfStartFrequency, pxfStopFrequency and pxfPoints \
                 must be given together"
                    .to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":"bad","pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2{}}}"##,
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"VLO""##)
                ),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","acFreq":1000,"pnoiseInputSource":"VLO","persist":"yes"}"#.to_string(),
                MUTUAL_AC_REF_SOURCE.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6{},"persist":"yes"}}"##,
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"""##)
                ),
                MUTUAL_DRIVEN_REF_SOURCE.to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pnoiseInputSource":"","persist":"yes"}"#.to_string(),
                format!("'pnoiseInputSource' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    trio_ref(r#""bad""#, "2", "1700", r##","pnoiseInputSource":"""##)
                ),
                "'pnoisePeriod' must be a finite number".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    trio_ref("1e-3", "1", "1000", r##","pnoiseInputSource":"""##)
                ),
                OUTPUT_DC_CROSSING.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{}}}"##,
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"","pnoiseSteps":20001"##
                    )
                ),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    trio_ref(
                        "1e-3",
                        "5",
                        "10000",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":5"##
                    )
                ),
                DERIVED_DC_CROSSING.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"""##)
                ),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{}}}"##,
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseSteps":20001"##
                    )
                ),
                "'pnoiseSteps' must be between 0 and 20000, found '20001'".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    trio_ref(
                        "1e-3",
                        "2",
                        "1700",
                        r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":-1"##
                    )
                ),
                "'persist' must be a boolean".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same referral refusals fire at open of a hand-written
        // stored file (corners exemplar).
        let root = temporary("pnoise-ref-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (case, extra, needle) in [
            (
                "blank-source",
                trio_ref("1e-3", "2", "1700", r##","pnoiseInputSource":"  ""##),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                "derived-dc",
                trio_ref(
                    "1e-3",
                    "5",
                    "10000",
                    r##","pnoiseInputSource":"VLO","pnoiseConversionSideband":5"##,
                ),
                DERIVED_DC_CROSSING.to_string(),
            ),
            (
                "source-alone",
                r##","pnoiseInputSource":"VLO""##.to_string(),
                format!("'pnoiseInputSource' requires 'pnoisePeriod'; {GROUP_SUFFIX}"),
            ),
        ] {
            let name = format!("{case}-pnoise-ref-corners");
            let spec_text = templates[0].1.replace("__EXTRA__", &extra);
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(r#"{{"kind":"corners","spec":{spec_text}}}"#),
            )
            .unwrap();
            let error = ExperimentStore::open(&root, &name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn trajectory_steps_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        // Full valid mode extras with a raw steps text, so
        // wrong-type cases stay exact.
        let pac_steps = |harmonics: &str, steps: &str| {
            format!(
                r##","pacPeriod":1e-3,"pacHarmonics":{harmonics},"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2,"pacSteps":{steps}"##
            )
        };
        let pxf_steps = |harmonics: &str, steps: &str| {
            format!(
                r##","pxfPeriod":1e-3,"pxfHarmonics":{harmonics},"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2,"pxfSteps":{steps}"##
            )
        };
        let pnoise_steps = |harmonics: &str, steps: &str| {
            format!(
                r##","pnoisePeriod":1e-3,"pnoiseHarmonics":{harmonics},"pnoiseFreq":300,"pnoiseSteps":{steps}"##
            )
        };
        let valid_pxf_no_steps = r##","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2"##;
        let valid_pnoise_no_steps =
            r##","pnoisePeriod":1e-3,"pnoiseHarmonics":1,"pnoiseFreq":300"##;
        const PAC_GROUP_SUFFIX: &str = "pacPeriod, pacHarmonics, pacStartFrequency, \
             pacStopFrequency and pacPoints must be given together";
        const PXF_GROUP_SUFFIX: &str = "pxfPeriod, pxfHarmonics, pxfInputSources, \
             pxfStartFrequency, pxfStopFrequency and pxfPoints must be given together";
        const PNOISE_GROUP_SUFFIX: &str =
            "pnoisePeriod, pnoiseHarmonics and pnoiseFreq must be given together";
        const MUTUAL_DRIVEN_PAC_STEPS: &str = "'pssPeriod'/'pacPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pacPeriod/pacHarmonics/\
             pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource/pacSteps \
             must not be given together";
        const MUTUAL_DRIVEN_PXF_STEPS: &str = "'pssPeriod'/'pxfPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pxfPeriod/pxfHarmonics/\
             pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/pxfSteps \
             must not be given together";
        const MUTUAL_DRIVEN_PNOISE_STEPS: &str = "'pssPeriod'/'pnoisePeriod' are \
             mutually exclusive; pssPeriod/pssTimeStep and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseSteps must not be given \
             together";
        const MUTUAL_PAC_STEPS_PXF: &str = "'pacPeriod'/'pxfPeriod' are mutually \
             exclusive; pacPeriod/pacHarmonics/pacStartFrequency/pacStopFrequency/\
             pacPoints/pacInputSource/pacSteps and pxfPeriod/pxfHarmonics/\
             pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints must not \
             be given together";
        const MUTUAL_PAC_STEPS_PNOISE_STEPS: &str = "'pacPeriod'/'pnoisePeriod' are \
             mutually exclusive; pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource/pacSteps and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseSteps must not be given \
             together";
        const MUTUAL_PXF_STEPS_PNOISE: &str = "'pxfPeriod'/'pnoisePeriod' are mutually \
             exclusive; pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/\
             pxfStopFrequency/pxfPoints/pxfSteps and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given together";

        // Valid steps -- explicit 0 (floor-exempt at any harmonics),
        // the floor-exact 4H+1, and the 20000 cap boundary --
        // round-trip save/open on every kind with exact stored
        // texts preserved (explicit 0 stored verbatim); absent
        // stores no steps key at all (byte-identical legacy).
        let root = temporary("steps-keys-ok");
        for (kind, template) in templates {
            for (mode, extra, needle) in [
                ("pac-zero", pac_steps("10", "0"), r#""pacSteps":0"#),
                ("pac-floor", pac_steps("1", "5"), r#""pacSteps":5"#),
                ("pac-cap", pac_steps("1", "20000"), r#""pacSteps":20000"#),
                ("pxf-zero", pxf_steps("10", "0"), r#""pxfSteps":0"#),
                ("pxf-floor", pxf_steps("2", "9"), r#""pxfSteps":9"#),
                ("pxf-cap", pxf_steps("1", "20000"), r#""pxfSteps":20000"#),
                ("pnoise-zero", pnoise_steps("10", "0"), r#""pnoiseSteps":0"#),
                (
                    "pnoise-floor",
                    pnoise_steps("3", "13"),
                    r#""pnoiseSteps":13"#,
                ),
                (
                    "pnoise-cap",
                    pnoise_steps("1", "20000"),
                    r#""pnoiseSteps":20000"#,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {mode}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
                let name = format!("{kind}-steps-{mode}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {mode}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                assert!(text.contains(needle), "{kind} {mode}: {text}");
            }
            // Absent steps (and absent mode) store no steps key.
            let spec = parse(&template.replace("__EXTRA__", "")).unwrap();
            assert!(
                experiment_validate_spec(kind, &spec).is_ok(),
                "{kind} absent"
            );
            let name = format!("{kind}-steps-absent");
            ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
            let text =
                std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
            assert!(
                !text.contains("pacSteps")
                    && !text.contains("pxfSteps")
                    && !text.contains("pnoiseSteps"),
                "{kind} absent: {text}"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Steps alone is the mode grouping refusal (steps does not
        // join/satisfy the required group), including explicit 0
        // and steps alongside only the harmonics key.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r##","pacSteps":0"##.to_string(),
                    format!("'pacSteps' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pacHarmonics":1,"pacSteps":0"##.to_string(),
                    format!("'pacHarmonics' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pacSteps":null"##.to_string(),
                    format!("'pacSteps' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pxfSteps":0"##.to_string(),
                    format!("'pxfSteps' requires 'pxfPeriod'; {PXF_GROUP_SUFFIX}"),
                ),
                (
                    r##","pxfHarmonics":1,"pxfSteps":0"##.to_string(),
                    format!("'pxfHarmonics' requires 'pxfPeriod'; {PXF_GROUP_SUFFIX}"),
                ),
                (
                    r##","pnoiseSteps":0"##.to_string(),
                    format!("'pnoiseSteps' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
                ),
                (
                    r##","pnoiseHarmonics":1,"pnoiseSteps":0"##.to_string(),
                    format!("'pnoiseHarmonics' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
        }

        // Steps alone with a prior mode is the mutual refusal
        // (steps counts as mode presence, group spelling gains
        // the steps key), on every kind.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pacSteps":5"##.to_string(),
                    MUTUAL_DRIVEN_PAC_STEPS.to_string(),
                ),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pxfSteps":5"##.to_string(),
                    MUTUAL_DRIVEN_PXF_STEPS.to_string(),
                ),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pnoiseSteps":5"##.to_string(),
                    MUTUAL_DRIVEN_PNOISE_STEPS.to_string(),
                ),
                // Cross-mode: a PAC group carrying pacSteps is PAC
                // presence against PXF, and a lone pnoiseSteps is
                // PNoise presence against that PAC group.
                (
                    format!(r##"{}{valid_pxf_no_steps}"##, pac_steps("1", "5")),
                    MUTUAL_PAC_STEPS_PXF.to_string(),
                ),
                (
                    format!(r##"{},"pnoiseSteps":5"##, pac_steps("1", "5")),
                    MUTUAL_PAC_STEPS_PNOISE_STEPS.to_string(),
                ),
                (
                    format!(r##"{}{valid_pnoise_no_steps}"##, pxf_steps("1", "5")),
                    MUTUAL_PXF_STEPS_PNOISE.to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
        }

        // Wrong-typed / non-finite / negative / non-integer and
        // over-cap steps values are the named refusals per mode,
        // on every kind.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    pac_steps("1", r#""5""#),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "null"),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "true"),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "1.5"),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "-1"),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "1e999"),
                    "'pacSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pac_steps("1", "20001"),
                    "'pacSteps' must be between 0 and 20000, found '20001'".to_string(),
                ),
                (
                    pxf_steps("1", r#""5""#),
                    "'pxfSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pxf_steps("1", "null"),
                    "'pxfSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pxf_steps("1", "false"),
                    "'pxfSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pxf_steps("1", "1.5"),
                    "'pxfSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pxf_steps("1", "-200"),
                    "'pxfSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pxf_steps("1", "20001"),
                    "'pxfSteps' must be between 0 and 20000, found '20001'".to_string(),
                ),
                (
                    pnoise_steps("1", r#""5""#),
                    "'pnoiseSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pnoise_steps("1", "null"),
                    "'pnoiseSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pnoise_steps("1", "true"),
                    "'pnoiseSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pnoise_steps("1", "0.5"),
                    "'pnoiseSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pnoise_steps("1", "-1"),
                    "'pnoiseSteps' must be an unsigned 64-bit integer".to_string(),
                ),
                (
                    pnoise_steps("1", "20001"),
                    "'pnoiseSteps' must be between 0 and 20000, found '20001'".to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
        }

        // Floor: steps == 4H is refused, 4H+1 is valid (covered
        // above), per mode with that mode's harmonics.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    pac_steps("1", "4"),
                    "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '4'"
                        .to_string(),
                ),
                (
                    pac_steps("2", "8"),
                    "'pacSteps' must be 0 or at least 9 (4*pacHarmonics + 1), found '8'"
                        .to_string(),
                ),
                (
                    pac_steps("1", "1"),
                    "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '1'"
                        .to_string(),
                ),
                (
                    pxf_steps("2", "8"),
                    "'pxfSteps' must be 0 or at least 9 (4*pxfHarmonics + 1), found '8'"
                        .to_string(),
                ),
                (
                    pnoise_steps("3", "12"),
                    "'pnoiseSteps' must be 0 or at least 13 (4*pnoiseHarmonics + 1), \
                     found '12'"
                        .to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
        }

        // Ordering exemplars (corners): a PAC value error wins
        // over a PXF mutual exclusion; a PAC mutual exclusion
        // wins over PXF grouping; PXF grouping wins over a
        // PNoise mutual exclusion; a PXF steps error wins over a
        // PNoise mutual exclusion; steps floor/range errors win
        // over `persist`.
        let ordering: Vec<(String, String)> = vec![
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{}{valid_pxf_no_steps}}}"##,
                    pac_steps("1", "4")
                ),
                "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '4'".to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pacSteps":5,"pxfSteps":5}"#.to_string(),
                MUTUAL_DRIVEN_PAC_STEPS.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfSteps":0{valid_pnoise_no_steps}}}"##
                ),
                format!("'pxfSteps' requires 'pxfPeriod'; {PXF_GROUP_SUFFIX}"),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{}{valid_pnoise_no_steps}}}"##,
                    pxf_steps("1", "4")
                ),
                "'pxfSteps' must be 0 or at least 5 (4*pxfHarmonics + 1), found '4'".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    pac_steps("1", "4")
                ),
                "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '4'".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{},"persist":"yes"}}"##,
                    pnoise_steps("1", "20001")
                ),
                "'pnoiseSteps' must be between 0 and 20000, found '20001'".to_string(),
            ),
            // Existing mode values still precede the steps value:
            // a bad pacPeriod wins over a bad pacSteps.
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":"bad","pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2,"pacSteps":20001}"#.to_string(),
                "'pacPeriod' must be a finite number".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored
        // file; a valid steps spec opens (also covered above).
        let root = temporary("steps-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (name, extra, needle) in [
            (
                "pac-floor",
                pac_steps("1", "4"),
                "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '4'".to_string(),
            ),
            (
                "pxf-range",
                pxf_steps("1", "20001"),
                "'pxfSteps' must be between 0 and 20000, found '20001'".to_string(),
            ),
            (
                "pnoise-alone",
                r##","pnoiseSteps":0"##.to_string(),
                format!("'pnoiseSteps' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
            ),
        ] {
            let spec_text = templates[0].1.replace("__EXTRA__", &extra);
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(r#"{{"kind":"corners","spec":{spec_text}}}"#),
            )
            .unwrap();
            let error = ExperimentStore::open(&root, name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn autonomous_keys_are_validated_on_every_kind() {
        let templates: &[(&str, &str)] = &[
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"__EXTRA__}"#,
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]__EXTRA__}"#,
            ),
            (
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]__EXTRA__}"#,
            ),
            (
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"]__EXTRA__}"#,
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}__EXTRA__}"#,
            ),
        ];
        let valid_pac = r##","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2"##;
        let valid_pxf = r##","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2"##;
        let valid_pnoise = r##","pnoisePeriod":1e-3,"pnoiseHarmonics":1,"pnoiseFreq":300"##;
        const PAC_GROUP_SUFFIX: &str = "pacPeriod, pacHarmonics, pacStartFrequency, \
             pacStopFrequency and pacPoints must be given together";
        const PXF_GROUP_SUFFIX: &str = "pxfPeriod, pxfHarmonics, pxfInputSources, \
             pxfStartFrequency, pxfStopFrequency and pxfPoints must be given together";
        const PNOISE_GROUP_SUFFIX: &str =
            "pnoisePeriod, pnoiseHarmonics and pnoiseFreq must be given together";
        const PAC_AUTO_REQUIRED: &str = "'pacAutonomous' requires 'pacSteps'; \
             pacAutonomous is true while pacSteps is absent or 0, pacSteps must be \
             present and positive when pacAutonomous is true";
        const PXF_AUTO_REQUIRED: &str = "'pxfAutonomous' requires 'pxfSteps'; \
             pxfAutonomous is true while pxfSteps is absent or 0, pxfSteps must be \
             present and positive when pxfAutonomous is true";
        const PNOISE_AUTO_REQUIRED: &str = "'pnoiseAutonomous' requires 'pnoiseSteps'; \
             pnoiseAutonomous is true while pnoiseSteps is absent or 0, pnoiseSteps \
             must be present and positive when pnoiseAutonomous is true";
        const MUTUAL_DRIVEN_PAC_AUTO: &str = "'pssPeriod'/'pacPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pacPeriod/pacHarmonics/\
             pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource/\
             pacAutonomous must not be given together";
        const MUTUAL_NOISE_PAC_AUTO: &str = "'noiseFreq'/'pacPeriod' are mutually \
             exclusive; noiseFreq and pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource/pacAutonomous must not be \
             given together";
        const MUTUAL_DRIVEN_PXF_AUTO: &str = "'pssPeriod'/'pxfPeriod' are mutually \
             exclusive; pssPeriod/pssTimeStep and pxfPeriod/pxfHarmonics/\
             pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/\
             pxfAutonomous must not be given together";
        const MUTUAL_AC_PNOISE_AUTO: &str = "'acFreq'/'pnoisePeriod' are mutually \
             exclusive; acFreq and pnoisePeriod/pnoiseHarmonics/pnoiseFreq/\
             pnoiseAutonomous must not be given together";
        const MUTUAL_PAC_AUTO_STEPS_PXF: &str = "'pacPeriod'/'pxfPeriod' are mutually \
             exclusive; pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource/pacAutonomous/pacSteps and \
             pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/\
             pxfStopFrequency/pxfPoints must not be given together";
        const MUTUAL_PAC_PXF_AUTO_STEPS: &str = "'pacPeriod'/'pxfPeriod' are mutually \
             exclusive; pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource and pxfPeriod/pxfHarmonics/\
             pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/\
             pxfAutonomous/pxfSteps must not be given together";
        const MUTUAL_PXF_AUTO_STEPS_PNOISE: &str = "'pxfPeriod'/'pnoisePeriod' are \
             mutually exclusive; pxfPeriod/pxfHarmonics/pxfInputSources/\
             pxfStartFrequency/pxfStopFrequency/pxfPoints/pxfAutonomous/pxfSteps and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq must not be given together";
        const MUTUAL_PAC_PNOISE_AUTO: &str = "'pacPeriod'/'pnoisePeriod' are mutually \
             exclusive; pacPeriod/pacHarmonics/pacStartFrequency/\
             pacStopFrequency/pacPoints/pacInputSource and \
             pnoisePeriod/pnoiseHarmonics/pnoiseFreq/pnoiseAutonomous must not be \
             given together";
        const MUTUAL_PXF_PNOISE_AUTO: &str = "'pxfPeriod'/'pnoisePeriod' are mutually \
             exclusive; pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/\
             pxfStopFrequency/pxfPoints and pnoisePeriod/pnoiseHarmonics/\
             pnoiseFreq/pnoiseAutonomous must not be given together";
        const PAC_DC: &str = "'pacStartFrequency'/'pacStopFrequency' must not cross \
             DC at a sideband, found pacPeriod '1e-3', pacStartFrequency '1000' \
             and pacStopFrequency '1700': input frequency 1e3 Hz crosses DC at \
             sideband k = -1 (f_in + k*f0 = 0 within relative tolerance 1e-9, \
             f0 = 1e3 Hz, harmonics = 1)";
        const PXF_DC: &str = "'pxfStartFrequency'/'pxfStopFrequency' must not cross \
             DC at a sideband, found pxfPeriod '1e-3', pxfStartFrequency '1000' \
             and pxfStopFrequency '1700': input frequency 1e3 Hz crosses DC at \
             sideband k = -1 (f_in + k*f0 = 0 within relative tolerance 1e-9, \
             f0 = 1e3 Hz, harmonics = 1)";
        const PNOISE_DC: &str = "'pnoiseFreq' must not cross DC at a sideband, \
             found pnoisePeriod '1e-3' and pnoiseFreq '1000': output frequency \
             1e3 Hz crosses DC at sideband k = -1 (f_in + k*f0 = 0 within relative \
             tolerance 1e-9, f0 = 1e3 Hz, harmonics = 1)";
        const DERIVED_DC: &str = "'pnoiseConversionSideband' derived input \
             frequency must not cross DC at a sideband, found pnoisePeriod '1e-3', \
             pnoiseFreq '10000' and pnoiseConversionSideband '5': derived input \
             frequency 5e3 Hz crosses DC at sideband k = -5 (f_in + k*f0 = 0 within \
             relative tolerance 1e-9, f0 = 1e3 Hz, harmonics = 5)";
        let pac_crossing = r##","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":1000,"pacStopFrequency":1700,"pacPoints":2"##;
        let pxf_crossing = r##","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":1000,"pxfStopFrequency":1700,"pxfPoints":2"##;
        let pnoise_crossing = r##","pnoisePeriod":1e-3,"pnoiseHarmonics":1,"pnoiseFreq":1000"##;
        let derived_crossing = |auto: &str| {
            format!(
                r##","pnoisePeriod":1e-3,"pnoiseHarmonics":5,"pnoiseFreq":10000,"pnoiseInputSource":"VLO","pnoiseConversionSideband":5{auto},"pnoiseSteps":21"##
            )
        };

        // Valid round-trips on every kind: autonomous true with a
        // positive steps count, explicit false (with and without
        // steps 0), a floor-deferred autonomous count (steps 3 at
        // H=5 passes this validator; the core names the floor at
        // run), and absent legacy (no autonomous/steps key stored,
        // byte-identical descriptor-side keys untouched).
        let root = temporary("autonomous-keys-ok");
        for (kind, template) in templates {
            for (suffix, extra, needle) in [
                ("pac-absent", valid_pac.to_string(), r#""pacPoints":2"#),
                (
                    "pac-true-steps",
                    format!(r##"{valid_pac},"pacAutonomous":true,"pacSteps":5"##),
                    r#""pacAutonomous":true"#,
                ),
                (
                    "pac-true-source-steps",
                    format!(
                        r##"{valid_pac},"pacInputSource":"VPROBE","pacAutonomous":true,"pacSteps":5"##
                    ),
                    r#""pacAutonomous":true"#,
                ),
                (
                    "pac-false",
                    format!(r##"{valid_pac},"pacAutonomous":false"##),
                    r#""pacAutonomous":false"#,
                ),
                (
                    "pac-false-steps0",
                    format!(r##"{valid_pac},"pacAutonomous":false,"pacSteps":0"##),
                    r#""pacSteps":0"#,
                ),
                (
                    "pac-floor-deferred",
                    r##","pacPeriod":1e-3,"pacHarmonics":5,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2,"pacAutonomous":true,"pacSteps":3"##.to_string(),
                    r#""pacSteps":3"#,
                ),
                ("pxf-absent", valid_pxf.to_string(), r#""pxfPoints":2"#),
                (
                    "pxf-true-steps",
                    format!(r##"{valid_pxf},"pxfAutonomous":true,"pxfSteps":5"##),
                    r#""pxfAutonomous":true"#,
                ),
                (
                    "pxf-false",
                    format!(r##"{valid_pxf},"pxfAutonomous":false"##),
                    r#""pxfAutonomous":false"#,
                ),
                (
                    "pxf-false-steps0",
                    format!(r##"{valid_pxf},"pxfAutonomous":false,"pxfSteps":0"##),
                    r#""pxfSteps":0"#,
                ),
                (
                    "pxf-floor-deferred",
                    r##","pxfPeriod":1e-3,"pxfHarmonics":5,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2,"pxfAutonomous":true,"pxfSteps":3"##.to_string(),
                    r#""pxfSteps":3"#,
                ),
                (
                    "pnoise-absent",
                    valid_pnoise.to_string(),
                    r#""pnoiseFreq":300"#,
                ),
                (
                    "pnoise-true-steps",
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":true,"pnoiseSteps":5"##),
                    r#""pnoiseAutonomous":true"#,
                ),
                (
                    "pnoise-false",
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":false"##),
                    r#""pnoiseAutonomous":false"#,
                ),
                (
                    "pnoise-false-steps0",
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":false,"pnoiseSteps":0"##),
                    r#""pnoiseSteps":0"#,
                ),
                (
                    "pnoise-floor-deferred",
                    r##","pnoisePeriod":1e-3,"pnoiseHarmonics":5,"pnoiseFreq":300,"pnoiseAutonomous":true,"pnoiseSteps":3"##.to_string(),
                    r#""pnoiseSteps":3"#,
                ),
                (
                    "pnoise-ref-true-steps",
                    r##","pnoisePeriod":1e-3,"pnoiseHarmonics":2,"pnoiseFreq":1700,"pnoiseInputSource":"VLO","pnoiseAutonomous":true,"pnoiseSteps":9"##.to_string(),
                    r#""pnoiseAutonomous":true"#,
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {suffix}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
                let name = format!("{kind}-auto-{suffix}");
                ExperimentStore::save_new(&root, &name, kind, &spec).unwrap();
                let opened = ExperimentStore::open(&root, &name).unwrap();
                assert_eq!(opened.kind, *kind, "{kind} {suffix}");
                assert_eq!(
                    experiment_canonical_json(&opened.spec),
                    experiment_canonical_json(&spec),
                    "{kind} {suffix}"
                );
                let text =
                    std::fs::read_to_string(ExperimentStore::path(&root, &name).unwrap()).unwrap();
                assert!(text.contains(needle), "{kind} {suffix}: {text}");
                if suffix.ends_with("absent") {
                    assert!(
                        !text.contains("Autonomous") && !text.contains("Steps"),
                        "{kind} {suffix}: {text}"
                    );
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        // Grouping alone, bool wrong-types, true-without-steps and
        // true-with-steps-0 refusals on every kind.
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r##","pacAutonomous":true"##.to_string(),
                    format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pacAutonomous":false"##.to_string(),
                    format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pacAutonomous":null"##.to_string(),
                    format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pacAutonomous":true,"pacSteps":5"##.to_string(),
                    format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
                ),
                (
                    r##","pxfAutonomous":true"##.to_string(),
                    format!("'pxfAutonomous' requires 'pxfPeriod'; {PXF_GROUP_SUFFIX}"),
                ),
                (
                    r##","pxfAutonomous":false,"pxfSteps":5"##.to_string(),
                    format!("'pxfAutonomous' requires 'pxfPeriod'; {PXF_GROUP_SUFFIX}"),
                ),
                (
                    r##","pnoiseAutonomous":true"##.to_string(),
                    format!("'pnoiseAutonomous' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
                ),
                (
                    r##","pnoiseAutonomous":true,"pnoiseSteps":5"##.to_string(),
                    format!("'pnoiseAutonomous' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":1"##),
                    "'pacAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":"true""##),
                    "'pacAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":null"##),
                    "'pacAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":1"##),
                    "'pxfAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":"true""##),
                    "'pxfAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":null"##),
                    "'pxfAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":1"##),
                    "'pnoiseAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":"true""##),
                    "'pnoiseAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":null"##),
                    "'pnoiseAutonomous' must be a boolean".to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":true"##),
                    PAC_AUTO_REQUIRED.to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":true,"pacSteps":0"##),
                    PAC_AUTO_REQUIRED.to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":true"##),
                    PXF_AUTO_REQUIRED.to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":true,"pxfSteps":0"##),
                    PXF_AUTO_REQUIRED.to_string(),
                ),
                (
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":true"##),
                    PNOISE_AUTO_REQUIRED.to_string(),
                ),
                (
                    format!(r##"{valid_pnoise},"pnoiseAutonomous":true,"pnoiseSteps":0"##),
                    PNOISE_AUTO_REQUIRED.to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
                let directory = temporary("autonomous-keys-bad");
                let error = ExperimentStore::save_new(&directory, "bad", kind, &spec).unwrap_err();
                assert_eq!(error.to_string(), needle, "{kind} {extra}");
                assert!(
                    !ExperimentStore::root(&directory).exists(),
                    "{kind} {extra}"
                );
                std::fs::remove_dir_all(directory).unwrap();
            }
        }

        // Mutuals vs prior modes on every kind (autonomous counts
        // as mode presence; spellings gain the autonomous segment
        // in group order, steps last, legacy byte-identical when
        // the autonomous key is absent).
        for (kind, template) in templates {
            for (extra, needle) in [
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pacAutonomous":true"##
                        .to_string(),
                    MUTUAL_DRIVEN_PAC_AUTO.to_string(),
                ),
                (
                    r##","noiseFreq":1000,"pacAutonomous":true"##.to_string(),
                    MUTUAL_NOISE_PAC_AUTO.to_string(),
                ),
                (
                    r##","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pxfAutonomous":true"##
                        .to_string(),
                    MUTUAL_DRIVEN_PXF_AUTO.to_string(),
                ),
                (
                    r##","acFreq":1000,"pnoiseAutonomous":true"##.to_string(),
                    MUTUAL_AC_PNOISE_AUTO.to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pacAutonomous":true,"pacSteps":5{valid_pxf}"##),
                    MUTUAL_PAC_AUTO_STEPS_PXF.to_string(),
                ),
                (
                    format!(r##"{valid_pac}{valid_pxf},"pxfAutonomous":true,"pxfSteps":5"##),
                    MUTUAL_PAC_PXF_AUTO_STEPS.to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pxfAutonomous":true,"pxfSteps":5{valid_pnoise}"##),
                    MUTUAL_PXF_AUTO_STEPS_PNOISE.to_string(),
                ),
                (
                    format!(r##"{valid_pac},"pnoiseAutonomous":true"##),
                    MUTUAL_PAC_PNOISE_AUTO.to_string(),
                ),
                (
                    format!(r##"{valid_pxf},"pnoiseAutonomous":true"##),
                    MUTUAL_PXF_PNOISE_AUTO.to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
        }

        // DC-crossing pairs: a guess-crossing spec is refused when
        // autonomous is absent or explicit false, and accepted
        // when autonomous is true (the solved-period core guard
        // owns it), for PAC, PXF, PNoise output, and the PNoise
        // derived referral axis.
        for (kind, template) in templates {
            for (extra, needle) in [
                (pac_crossing.to_string(), PAC_DC.to_string()),
                (
                    format!(r##"{pac_crossing},"pacAutonomous":false"##),
                    PAC_DC.to_string(),
                ),
                (pxf_crossing.to_string(), PXF_DC.to_string()),
                (
                    format!(r##"{pxf_crossing},"pxfAutonomous":false"##),
                    PXF_DC.to_string(),
                ),
                (pnoise_crossing.to_string(), PNOISE_DC.to_string()),
                (
                    format!(r##"{pnoise_crossing},"pnoiseAutonomous":false"##),
                    PNOISE_DC.to_string(),
                ),
                (derived_crossing(""), DERIVED_DC.to_string()),
                (
                    derived_crossing(r##","pnoiseAutonomous":false"##),
                    DERIVED_DC.to_string(),
                ),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert_eq!(
                    experiment_validate_spec(kind, &spec).unwrap_err(),
                    needle,
                    "{kind} {extra}"
                );
            }
            for extra in [
                format!(r##"{pac_crossing},"pacAutonomous":true,"pacSteps":5"##),
                format!(r##"{pxf_crossing},"pxfAutonomous":true,"pxfSteps":5"##),
                format!(r##"{pnoise_crossing},"pnoiseAutonomous":true,"pnoiseSteps":5"##),
                derived_crossing(r##","pnoiseAutonomous":true"##),
            ] {
                let spec = parse(&template.replace("__EXTRA__", &extra)).unwrap();
                assert!(
                    experiment_validate_spec(kind, &spec).is_ok(),
                    "{kind} {extra}: {}",
                    experiment_validate_spec(kind, &spec).unwrap_err()
                );
            }
        }

        // Ordering exemplars (corners; verified against the
        // current chain, in which each mode validator runs whole
        // before the next mode's mutual exclusion): PAC mutual >
        // PXF grouping, PAC grouping (pacAutonomous alone) > PXF
        // mutual, grouping > autonomous shape, PAC values >
        // autonomous > steps > persist, the autonomous-required
        // error > a PXF mutual, PXF values > autonomous > steps >
        // PNoise mutual, and PNoise referral > autonomous > steps.
        // A floor-deferred autonomous spec reaches `persist`.
        let ordering: Vec<(String, String)> = vec![
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pssPeriod":1.25e-3,"pssTimeStep":2.5e-6,"pacAutonomous":true,"pxfPeriod":1e-3}"#.to_string(),
                MUTUAL_DRIVEN_PAC_AUTO.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacAutonomous":true{valid_pxf}}}"##
                ),
                format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacAutonomous":"true","persist":"yes"}"#.to_string(),
                format!("'pacAutonomous' requires 'pacPeriod'; {PAC_GROUP_SUFFIX}"),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":"bad","pacHarmonics":1,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2,"pacAutonomous":1,"pacSteps":20001,"persist":"yes"}"#.to_string(),
                "'pacPeriod' must be a finite number".to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":1e-3,"pacHarmonics":1,"pacStartFrequency":1700,"pacStopFrequency":300,"pacPoints":2,"pacAutonomous":1,"pacSteps":20001,"persist":"yes"}"#.to_string(),
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency', found pacStartFrequency '1700' \
                 and pacStopFrequency '300'"
                    .to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pac},"pacAutonomous":1,"pacSteps":20001,"persist":"yes"}}"##
                ),
                "'pacAutonomous' must be a boolean".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pac},"pacAutonomous":true,"pacSteps":0,"persist":"yes"}}"##
                ),
                PAC_AUTO_REQUIRED.to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pac},"pacAutonomous":true{valid_pxf}}}"##
                ),
                PAC_AUTO_REQUIRED.to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pacPeriod":1e-3,"pacHarmonics":5,"pacStartFrequency":300,"pacStopFrequency":1700,"pacPoints":2,"pacAutonomous":true,"pacSteps":3,"persist":"yes"}"#.to_string(),
                "'persist' must be a boolean".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pac},"pacAutonomous":false,"pacSteps":4,"persist":"yes"}}"##
                ),
                "'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1), found '4'"
                    .to_string(),
            ),
            (
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":"bad","pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2,"pxfAutonomous":1,"pxfSteps":20001}"#.to_string(),
                "'pxfPeriod' must be a finite number".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pxf},"pxfAutonomous":"true","pxfSteps":20001}}"##
                ),
                "'pxfAutonomous' must be a boolean".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","pxfPeriod":1e-3,"pxfHarmonics":1,"pxfInputSources":["VPROBE"],"pxfStartFrequency":300,"pxfStopFrequency":1700,"pxfPoints":2,"pxfSteps":4{valid_pnoise}}}"##
                ),
                "'pxfSteps' must be 0 or at least 5 (4*pxfHarmonics + 1), found '4'"
                    .to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pnoise},"pnoiseInputSource":"","pnoiseAutonomous":1,"pnoiseSteps":20001}}"##
                ),
                "'pnoiseInputSource' must be a non-blank string".to_string(),
            ),
            (
                format!(
                    r##"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"{valid_pnoise},"pnoiseAutonomous":1,"pnoiseSteps":20001}}"##
                ),
                "'pnoiseAutonomous' must be a boolean".to_string(),
            ),
        ];
        for (text, needle) in &ordering {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec("corners", &spec).unwrap_err(),
                *needle,
                "{text}"
            );
        }

        // The same refusals fire at open of a hand-written stored
        // file (corners exemplars).
        let root = temporary("autonomous-keys-corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        for (name, extra, needle) in [
            (
                "pac-auto-no-steps",
                format!(r##"{valid_pac},"pacAutonomous":true"##),
                PAC_AUTO_REQUIRED.to_string(),
            ),
            (
                "pxf-auto-bool",
                format!(r##"{valid_pxf},"pxfAutonomous":1"##),
                "'pxfAutonomous' must be a boolean".to_string(),
            ),
            (
                "pnoise-auto-alone",
                r##","pnoiseAutonomous":true"##.to_string(),
                format!("'pnoiseAutonomous' requires 'pnoisePeriod'; {PNOISE_GROUP_SUFFIX}"),
            ),
        ] {
            let spec_text = templates[0].1.replace("__EXTRA__", &extra);
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                format!(r#"{{"kind":"corners","spec":{spec_text}}}"#),
            )
            .unwrap();
            let error = ExperimentStore::open(&root, name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("invalid spec for kind 'corners': {needle}")),
                "{name}: {error}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn history_record(kind: &str) -> ExperimentHistoryRecord {
        ExperimentHistoryRecord {
            kind: kind.to_string(),
            schematic: "divider".to_string(),
            measure: "out".to_string(),
            setup: None,
            summary: parse(r#"{"failed":0,"summary":null}"#).unwrap(),
            input_hash: "0123456789abcdef".to_string(),
        }
    }

    #[test]
    fn history_append_allocates_seq_and_read_round_trips() {
        let root = temporary("history-append");
        assert_eq!(
            ExperimentStore::history_path(&root),
            ExperimentStore::root(&root).join("history.jsonl")
        );
        // A missing log reads empty and is not created by reading.
        assert_eq!(ExperimentStore::read_history(&root).unwrap(), Vec::new());
        assert!(!ExperimentStore::history_path(&root).exists());

        assert_eq!(
            ExperimentStore::append_history(&root, &history_record("corners")).unwrap(),
            1
        );
        let mut second = history_record("yield");
        second.setup = Some("saved-setup".to_string());
        assert_eq!(ExperimentStore::append_history(&root, &second).unwrap(), 2);

        // The log bytes: one compact line per record, in the documented
        // field order, summary member order preserved.
        assert_eq!(
            std::fs::read_to_string(ExperimentStore::history_path(&root)).unwrap(),
            concat!(
                "{\"seq\":1,\"kind\":\"corners\",\"schematic\":\"divider\",\"measure\":\"out\",",
                "\"setup\":null,\"summary\":{\"failed\":0,\"summary\":null},",
                "\"inputHash\":\"0123456789abcdef\"}\n",
                "{\"seq\":2,\"kind\":\"yield\",\"schematic\":\"divider\",\"measure\":\"out\",",
                "\"setup\":\"saved-setup\",\"summary\":{\"failed\":0,\"summary\":null},",
                "\"inputHash\":\"0123456789abcdef\"}\n",
            )
        );
        let records = ExperimentStore::read_history(&root).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[1].get("setup").and_then(JsonValue::as_str),
            Some("saved-setup")
        );
        // Ordered re-emission reproduces a writer-produced line exactly.
        assert_eq!(
            experiment_ordered_json(&records[0]),
            "{\"seq\":1,\"kind\":\"corners\",\"schematic\":\"divider\",\"measure\":\"out\",\
             \"setup\":null,\"summary\":{\"failed\":0,\"summary\":null},\
             \"inputHash\":\"0123456789abcdef\"}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_seq_allocation_stays_ahead_of_hand_renumbered_and_corrupt_logs() {
        let root = temporary("history-seq");
        let path = ExperimentStore::history_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let seed_record = |seq: u64| {
            format!(
                "{{\"seq\":{seq},\"kind\":\"corners\",\"schematic\":\"divider\",\
                 \"measure\":\"out\",\"setup\":null,\"summary\":{{}},\"inputHash\":\"00\"}}"
            )
        };

        // One hand-renumbered line at seq 7: next is max(1 line, 7) + 1.
        std::fs::write(&path, format!("{}\n", seed_record(7))).unwrap();
        assert_eq!(
            ExperimentStore::append_history(&root, &history_record("corners")).unwrap(),
            8
        );

        // A corrupt last line falls back to the non-empty line count:
        // two lines (one valid, one garbage) -> next seq 3.
        std::fs::write(&path, format!("{}\ngarbage\n", seed_record(5))).unwrap();
        assert_eq!(
            ExperimentStore::append_history(&root, &history_record("corners")).unwrap(),
            3
        );

        // A log without a trailing newline gains a separator newline, so
        // the new record does not merge into the last line.
        std::fs::write(&path, seed_record(1)).unwrap();
        assert_eq!(
            ExperimentStore::append_history(&root, &history_record("corners")).unwrap(),
            2
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], seed_record(1));
        assert!(lines[1].contains("\"seq\":2"), "{}", lines[1]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_read_names_corrupt_lines_with_the_physical_line_number() {
        let root = temporary("history-corrupt");
        let path = ExperimentStore::history_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let valid = "{\"seq\":1,\"kind\":\"corners\",\"schematic\":\"divider\",\"measure\":\"out\",\
                     \"setup\":null,\"summary\":{},\"inputHash\":\"00\"}";

        // Blank lines are ignored, not corrupt.
        std::fs::write(&path, format!("\n{valid}\n\n")).unwrap();
        assert_eq!(ExperimentStore::read_history(&root).unwrap().len(), 1);

        for (body, needle) in [
            (
                format!("{valid}\nnot json\n"),
                "invalid experiment history line 2",
            ),
            (
                format!("{valid}\n[1,2]\n"),
                "invalid experiment history line 2",
            ),
            (
                format!("{valid}\n{{\"seq\":0,\"kind\":\"corners\",\"schematic\":\"divider\"}}\n"),
                "invalid experiment history line 2",
            ),
            (
                format!("{valid}\n{{\"seq\":2,\"schematic\":\"divider\"}}\n"),
                "invalid experiment history line 2",
            ),
            (
                format!("{valid}\n{{\"seq\":2,\"kind\":\"corners\"}}\n"),
                "invalid experiment history line 2",
            ),
        ] {
            std::fs::write(&path, &body).unwrap();
            let error = ExperimentStore::read_history(&root).unwrap_err();
            assert!(error.to_string().contains(needle), "{error}");
            assert!(
                error.to_string().contains(&path.display().to_string()),
                "{error}"
            );
        }

        // The specific reasons ride along after the named prefix.
        std::fs::write(&path, format!("{valid}\n[1,2]\n")).unwrap();
        assert!(
            ExperimentStore::read_history(&root)
                .unwrap_err()
                .to_string()
                .contains("expected a JSON object")
        );
        std::fs::write(
            &path,
            format!("{valid}\n{{\"seq\":0,\"kind\":\"corners\",\"schematic\":\"divider\"}}\n"),
        )
        .unwrap();
        assert!(
            ExperimentStore::read_history(&root)
                .unwrap_err()
                .to_string()
                .contains("'seq' must be a positive integer")
        );

        // A history path that is a directory is a named read failure, and
        // appending onto it fails the same way (never silently).
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let error = ExperimentStore::read_history(&root).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot read experiment history '"),
            "{error}"
        );
        let error = ExperimentStore::append_history(&root, &history_record("corners")).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot read experiment history '"),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_descriptors_match_the_cli_spellings() {
        // Corners: values verbatim in input order.
        assert_eq!(
            experiment_history_corners_descriptor(
                "divider",
                "rval",
                &["1k".to_string(), "2k".to_string()],
                "out"
            ),
            r#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#
        );
        // Variations: input order, shared number spelling (0, not 0.0).
        let variations = vec![
            ExperimentHistoryVariation::Uniform {
                parameter: "rval".to_string(),
                low: 1000.0,
                high: 3000.0,
            },
            ExperimentHistoryVariation::Normal {
                parameter: "r2val".to_string(),
                mean: 2000.0,
                stddev: 0.0,
            },
        ];
        assert_eq!(
            experiment_history_variations_json(&variations),
            r#"{"parameter":"rval","uniform":{"low":1000,"high":3000}},{"parameter":"r2val","normal":{"mean":2000,"stddev":0}}"#
        );
        assert_eq!(
            experiment_history_montecarlo_descriptor("divider", "out", 42, 4, &variations),
            r#"{"kind":"montecarlo","schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}},{"parameter":"r2val","normal":{"mean":2000,"stddev":0}}]}"#
        );
        assert_eq!(
            experiment_history_yield_descriptor("divider", "out", 42, 4, &variations, 0.4, 0.6),
            r#"{"kind":"yield","schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}},{"parameter":"r2val","normal":{"mean":2000,"stddev":0}}],"spec":{"low":0.4,"high":0.6}}"#
        );
        // Optimize specs are sorted before hashing.
        assert_eq!(
            experiment_history_optimize_descriptor(
                "divider",
                "out",
                0.5,
                &[
                    "r2val=500:2000:1000".to_string(),
                    "rval=500:2000:1000".to_string()
                ],
                1000,
                1e-8,
            ),
            r#"{"kind":"optimize","schematic":"divider","measure":"out","target":0.5,"parameters":["r2val=500:2000:1000","rval=500:2000:1000"],"maxIterations":1000,"tolerance":0.00000001}"#
        );
        // Sensitivity parameters come from the sorted nominal map.
        let nominal: BTreeMap<String, f64> = BTreeMap::from([("rval".to_string(), 1000.0)]);
        assert_eq!(
            experiment_history_sensitivity_descriptor("divider", "out", &nominal, 1.0),
            r#"{"kind":"sensitivity","schematic":"divider","measure":"out","parameters":[{"parameter":"rval","nominal":1000}],"stepScale":1}"#
        );
        assert_eq!(experiment_history_number(0.0), "0");
        assert_eq!(experiment_history_number(2.5), "2.5");
        // The hash is the platform FNV-1a-64 of the descriptor bytes.
        assert_eq!(
            experiment_history_input_hash(""),
            icstudio_platform::evidence::fnv1a64(b"")
        );
    }
}
