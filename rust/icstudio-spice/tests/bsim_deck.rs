//! Acceptance tests for the BSIM4-subset text parser
//! (`parse_bsim4_model_card`) and its binder wiring through
//! `DeviceModel::Bsim4` package entries.
//!
//! The parser is a strict subset-unit text format (values in the units
//! documented on `Bsim4Subset`), not a general ngspice BSIM4 reader: real
//! Sky130 BSIM4 cards refuse wholesale, pinned below against the verbatim
//! first `.model` blocks of the Apache-2.0 Sky130 PDK files
//! `sky130_fd_pr__pfet_01v8.spice` (lines 42-127) and
//! `sky130_fd_pr__nfet_01v8.spice` (lines 48-133) in
//! `libs.tech/combined/continuous/models_fet/`. Census of each first
//! block (86 physical lines, `+` continuations, spaced `key = value`):
//! 254 key=value pairs, all distinct. Stage-b recount (identical for
//! both blocks): 15 map to subset fields by name (5.9%); LEVEL=54
//! routes (1); 4 geometry bounds (`LMIN`/`LMAX`/`WMIN`/`WMAX`, nonzero:
//! 8E-6/2.02E-5/7E-6/1.01E-3) and `BINUNIT=2` are now accepted and
//! stored; the nine `VTH0`/`K1`/`U0` binning coefficients
//! (`LVTH0`/`WVTH0`/`PVTH0`/`LK1`/`WK1`/`PK1`/`LU0`/`WU0`/`PU0`) are
//! absent (0 present) and `PMIN`/`PMAX`/`NOIMOD` are absent; of the 16
//! present selectors, 5 carry a provably-off accepted-zero value
//! (`IGCMOD`/`IGBMOD`/`TRNQSMOD`/`ACNQSMOD`/`RGATEMOD`, all `=0`) and
//! 10 refuse by name; `VERSION=4.5` refuses (no version declared);
//! the remaining 217 distinct parameters are unsupported -- far
//! outside the subset, so the strict parser still refuses the real
//! cards wholesale, now at `VERSION` (the first refused token as
//! written, after the accepted geometry bounds) instead of silently
//! dropping anything.

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage, MosfetKind};
use icstudio_netlist::SpiceParser;
use icstudio_spice::netlist::parse_bsim4_model_card;
use icstudio_spice::{Element, from_netlist_with_model_package};

/// A synthetic in-subset card exercising every mapped spelling at a
/// non-default value (LEVEL=54 routing, TNOM at the subset anchor).
const SUBSET_CARD: &str = ".model nsub nmos LEVEL=54 VTH0=0.45 K1=0.55 ETA0=0.06 \
    NFACTOR=1.35 U0=410 VSAT=9.5e4 LAMBDA=0.03 W=3e-6 L=1.5e-6 TOXE=2.1e-9 \
    PHI=0.62 TEMP=310.15 KT1=-0.0011 UTE=-1.6 UA=1e-9 RDS=25 CGSO=3e-10 \
    CGDO=2.5e-10 CJ=1.8e-3 PB=0.85 JUNCTION_LENGTH=2.5e-7 KF=4e-25 AF=1.8 TNOM=300.15 \
    BINUNIT=2 LMIN=8e-6 LMAX=2.02e-5 WMIN=7e-6 WMAX=1.01e-3 PMIN=0 PMAX=0 \
    LVTH0=0 WVTH0=0 PVTH0=0 LK1=0 WK1=0 PK1=0 LU0=0 WU0=0 PU0=0 \
    IGCMOD=0 IGBMOD=0 RBODYMOD=0 TRNQSMOD=0 ACNQSMOD=0 RGATEMOD=0";

fn subset_card() -> Bsim4Subset {
    parse_bsim4_model_card(SUBSET_CARD).unwrap().1
}

#[test]
fn synthetic_subset_card_parses_all_mapped_fields() {
    let (name, card) = parse_bsim4_model_card(SUBSET_CARD).unwrap();
    assert_eq!(name, "nsub");
    assert_eq!(card.kind, MosfetKind::Nmos);
    assert_eq!(card.vth0, 0.45);
    assert_eq!(card.k1, 0.55);
    assert_eq!(card.eta0, 0.06);
    assert_eq!(card.nfactor, 1.35);
    assert_eq!(card.u0, 410.0);
    assert_eq!(card.vsat, 9.5e4);
    assert_eq!(card.lambda, 0.03);
    assert_eq!(card.width, 3.0e-6);
    assert_eq!(card.length, 1.5e-6);
    assert_eq!(card.toxe, 2.1e-9);
    assert_eq!(card.phi, 0.62);
    assert_eq!(card.temperature_k, 310.15);
    assert_eq!(card.kt1, -0.0011);
    assert_eq!(card.ute, -1.6);
    assert_eq!(card.ua, 1.0e-9);
    assert_eq!(card.rds, 25.0);
    assert_eq!(card.cgso, 3.0e-10);
    assert_eq!(card.cgdo, 2.5e-10);
    assert_eq!(card.cj, 1.8e-3);
    assert_eq!(card.pb, 0.85);
    assert_eq!(card.junction_length, 2.5e-7);
    assert_eq!(card.flicker_kf, Some(4.0e-25));
    assert_eq!(card.flicker_af, Some(1.8));
    // Stage-b declarations: stored verbatim, zero coefficients inert.
    assert_eq!(card.binunit, Some(2.0));
    assert_eq!(card.lmin, Some(8.0e-6));
    assert_eq!(card.lmax, Some(2.02e-5));
    assert_eq!(card.wmin, Some(7.0e-6));
    assert_eq!(card.wmax, Some(1.01e-3));
    assert_eq!(card.pmin, Some(0.0));
    assert_eq!(card.pmax, Some(0.0));
    assert_eq!(card.binning_refusal(), None);
    card.validate().unwrap();
}

#[test]
fn continuations_and_spaced_equals_parse() {
    // Real ngspice cards spell `key = value` with spaces around `=` and
    // continue physical lines with `+`; the subset parser accepts both.
    let text = ".model nsp nmos\n\
                + LEVEL = 54\n\
                + VTH0 = 0.51 U0 = 420\n\
                + TOXE = 2e-9, KF = 1e-24";
    let (name, card) = parse_bsim4_model_card(text).unwrap();
    assert_eq!(name, "nsp");
    assert_eq!(card.vth0, 0.51);
    assert_eq!(card.u0, 420.0);
    assert_eq!(card.toxe, 2.0e-9);
    assert_eq!(card.flicker_kf, Some(1.0e-24));
    // A second logical line is not silently merged into the card.
    let error =
        parse_bsim4_model_card(".model a nmos VTH0=0.4\n.model b nmos VTH0=0.5").unwrap_err();
    assert!(error.0.contains("one logical"), "{error}");
}

#[test]
fn unknown_parameters_are_named_in_textual_order() {
    // Level-1 voice, and the first unknown *as written* is named (ZZZ
    // precedes AAA in the card, so ZZZ is named, not AAA).
    let error =
        parse_bsim4_model_card(".model nsub nmos LEVEL=54 VTH0=0.45 ZZZ=1 AAA=2").unwrap_err();
    assert_eq!(
        error.0,
        "unsupported BSIM4 model parameter 'ZZZ' in model 'nsub'"
    );
    // PJ (no subset/BSIM4 junction-length spelling in the card evidence),
    // a binning coefficient for a non-core parameter (LVSAT), and a
    // binning scale (LMLT) are unknowns by the same rule: stage b
    // accepts only the VTH0/K1/U0 coefficient families (see
    // bsim_binning.rs), and LMIN/LVTH0 themselves now parse (above).
    for key in ["PJ", "LVSAT", "LMLT"] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos {key}=1")).unwrap_err();
        assert!(error.0.contains(&format!("'{key}'")), "{key}: {error}");
    }
    // Duplicates, malformed tokens, and expression values for mapped
    // parameters are named parse errors, never last-wins or evaluated.
    let error = parse_bsim4_model_card(".model nsub nmos VTH0=0.4 VTH0=0.5").unwrap_err();
    assert!(error.0.contains("duplicate"), "{error}");
    let error = parse_bsim4_model_card(".model nsub nmos VTH0").unwrap_err();
    assert!(error.0.contains("expected key=value"), "{error}");
    let error = parse_bsim4_model_card(".model nsub nmos CGSO={5e-11/sw_func}").unwrap_err();
    assert!(error.0.contains("CGSO="), "{error}");
}

#[test]
fn level_version_tnom_and_selector_bounds_are_pinned() {
    // LEVEL=54 is routing only; absent LEVEL also parses (the caller
    // chose this parser), keeping subset defaults.
    let (_, card) = parse_bsim4_model_card(".model nsub nmos VTH0=0.5").unwrap();
    assert_eq!(card.u0, Bsim4Subset::default().u0);
    for line in [
        ".model nsub nmos LEVEL=49 VTH0=0.5",
        ".model nsub nmos LEVEL=1 VTH0=0.5",
    ] {
        let error = parse_bsim4_model_card(line).unwrap_err();
        assert!(error.0.contains("LEVEL="), "{line}: {error}");
    }
    // The subset declares no BSIM4 version, so every VERSION refuses.
    for version in ["4.5", "4.7"] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 VERSION={version}"))
            .unwrap_err();
        assert!(
            error.0.contains(&format!("VERSION={version}"))
                && error.0.contains("declares no BSIM4 version"),
            "{version}: {error}"
        );
    }
    // TNOM is the subset's fixed nominal anchor (300.15 K), not a device
    // temperature to import: TNOM=300.15 parses (synthetic card above),
    // TNOM=30 (the Sky130 spelling) refuses by name.
    let error = parse_bsim4_model_card(".model nsub nmos TNOM=30").unwrap_err();
    assert!(
        error.0.contains("TNOM=30") && error.0.contains("300.15"),
        "{error}"
    );
    // Refused selectors refuse naming the parameter, its card value, and
    // the missing subset selector (full per-selector table in
    // bsim_binning.rs). IGCMOD=1 refuses as a nonzero provably-off
    // selector; BINUNIT is no longer in this class (below).
    for (key, value) in [
        ("CAPMOD", "2"),
        ("MOBMOD", "1"),
        ("FNOIMOD", "1"),
        ("NOIMOD", "0"),
        ("IGCMOD", "1"),
    ] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 {key}={value}"))
            .unwrap_err();
        assert!(
            error.0.contains(&format!("'{key}={value}'"))
                && error.0.contains(&format!("no {key} selector")),
            "{key}={value}: {error}"
        );
    }
    // BINUNIT: 1 and 2 are the accepted declared modes (stored
    // verbatim); every other value refuses by name.
    for value in [1.0, 2.0] {
        let (_, card) =
            parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 BINUNIT={value}")).unwrap();
        assert_eq!(card.binunit, Some(value));
    }
    for value in [0.0, 3.0] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 BINUNIT={value}"))
            .unwrap_err();
        assert!(error.0.contains(&format!("'BINUNIT={value}'")), "{error}");
    }
    // Provably-off selectors at 0 parse to the otherwise-equal card.
    for key in [
        "IGCMOD", "IGBMOD", "RBODYMOD", "TRNQSMOD", "ACNQSMOD", "RGATEMOD",
    ] {
        let (_, with) =
            parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 {key}=0")).unwrap();
        let (_, without) = parse_bsim4_model_card(".model nsub nmos LEVEL=54").unwrap();
        assert_eq!(with, without, "{key}=0 must store nothing");
    }
}

#[test]
fn pmos_cards_parse_and_invalid_cards_are_refused_by_name() {
    // The type token routes polarity exactly as in the Level-1 parser:
    // `pmos` sets `kind = Pmos`, and the conventional negative BSIM
    // `VTH0` spelling is stored as the positive threshold magnitude
    // (the Level-1 `VTO` rule), so both spellings parse identically.
    // (Mirrors and operating points are pinned in `bsim_pmos.rs`.)
    let (name, card) = parse_bsim4_model_card(".model psub pmos LEVEL=54 VTH0=-0.9").unwrap();
    assert_eq!(name, "psub");
    assert_eq!(card.kind, MosfetKind::Pmos);
    assert_eq!(card.vth0, 0.9);
    let (_, magnitude) = parse_bsim4_model_card(".model psub pmos LEVEL=54 VTH0=0.9").unwrap();
    assert_eq!(magnitude, card);
    let error = parse_bsim4_model_card(".model bjt npn VTH0=0.4").unwrap_err();
    assert!(
        error.0.contains("'npn'") && error.0.contains("expected NMOS or PMOS"),
        "{error}"
    );
    // Negative UA / zero U0 pass tokenisation but fail card validation,
    // in the Level-1 invalid-card voice naming the validate label.
    for line in [".model nsub nmos UA=-1e-9", ".model nsub nmos U0=0"] {
        let error = parse_bsim4_model_card(line).unwrap_err();
        assert!(
            error.0.contains("bsim4 model 'nsub' is not a valid card"),
            "{line}: {error}"
        );
    }
    let error = parse_bsim4_model_card(".model nsub nmos UA=-1e-9").unwrap_err();
    assert!(error.0.contains("UA"), "{error}");
}

/// Verbatim first `.model` block of Sky130 `sky130_fd_pr__pfet_01v8.spice`
/// (line 42; 86 physical lines of the file's 48 binned blocks). Its type
/// token is `pmos`, now accepted by the parser (it sets the card's
/// `kind`), and stage b accepts the following geometry bounds
/// (`LMIN`/`LMAX`/`WMIN`/`WMAX`), so the census-pinned refusal fires at
/// the first refused token as written -- `VERSION = 4.5`, exactly as in
/// the nfet block below.
const SKY130_PFET_01V8_FIRST_MODEL: &str = r#".model pshort_model.1 pmos
+ level = 54 lmin = 8E-6 lmax = 2.02E-5 wmin = 7E-6
+ wmax = 1.01E-3 version = 4.5
+ binunit = 2 mobmod = 0 capmod = 2
+ rdsmod = 0 igcmod = 0 igbmod = 0
+ rbodymod = 1 trnqsmod = 0 acnqsmod = 0
+ fnoimod = 1 tnoimod = 1 diomod = 1
+ tempmod = 0 permod = 1 geomod = 0
+ rgatemod = 0 epsrox = 3.9 toxe = 4.23E-9
+ toxm = 4.23E-9 dtox = 0 xj = 1.5E-7
+ ndep = 1.7E17 ngate = 9.999999999999999E22 nsd = 1E20
+ rsh = {swx_nrds} rshg = 0.1 phin = 0
+ wint = {7.3039E-9+sw_activecd} wl = 0 wln = 1
+ ww = 0 wwn = 1 wwl = 0
+ lint = {-1.3994E-8-sw_polycd} ll = 0 lln = 1
+ lw = 0 lwn = 1 lwl = 0
+ llc = 0 lwc = 0 lwlc = 0
+ wlc = 0 wwc = 0 wwlc = 0
+ dwg = -5.722E-9 dwb = -1.7864E-8 xl = 0
+ xw = 0 dmcg = 0 dmdg = 0
+ dmcgt = 0 xgw = 0 xgl = 0
+ ngcon = 1 vth0 = -1.05955351 k1 = 0.43448553
+ k2 = 0.019777346 k3 = -15.845 k3b = 2
+ w0 = 0 lpe0 = 0 lpeb = 0
+ vbm = -3 dvtp0 = 0 dvtp1 = 0
+ dvt0 = 4.4955 dvt1 = 0.294 dvt2 = 0.015
+ dvt0w = -4.9772 dvt1w = 1.1472E6 dvt2w = -8.96E-3
+ vfbsdoff = 0 u0 = 0.0104766 ua = -5.6585471E-10
+ ub = 9.3302446E-19 uc = -6.6549964E-11 ud = 0
+ up = 0 lp = 1 eu = 1.67
+ vsat = 1.603125E5 a0 = 1.23682 ags = 0.2261248
+ b0 = 0 b1 = 0 keta = 5.1290095E-3
+ a1 = 0 a2 = 0.9995 rdsw = 547.88
+ rdswmin = 0 rdw = 0 rdwmin = 0
+ rsw = 0 rswmin = 0 prwb = -0.32348
+ prwg = 0.1376 wr = 1 voff = -0.25706245
+ voffl = 0 minv = 0 nfactor = 1.3376708
+ eta0 = 0.08 etab = -0.07 dsub = 0.56
+ cit = 1E-5 cdsc = 1.3E-4 cdscb = 7.8E-4
+ cdscd = 0 pclm = 1.5228006E-3 pdiblc1 = 0.39
+ pdiblc2 = 2.9632464E-3 pdiblcb = -0.025 drout = 0.56
+ pscbe1 = 8E8 pscbe2 = 9.3760948E-9 pvag = 0
+ delta = 0.01 fprout = 0 pdits = 0
+ pditsl = 0 pditsd = 0 lambda = 0
+ vtl = 0 lc = 5E-9 xn = 3
+ alpha0 = 1E-10 alpha1 = 1E-10 beta0 = 4.6464006
+ aigbacc = 0.43 bigbacc = 0.054 cigbacc = 0.075
+ nigbacc = 1 aigbinv = 0.35 bigbinv = 0.03
+ cigbinv = 6E-3 eigbinv = 1.1 nigbinv = 3
+ aigc = 0.43 bigc = 0.054 cigc = 0.075
+ aigsd = 0.43 bigsd = 0.054 cigsd = 0.075
+ dlcig = 0 nigc = 1 poxedge = 1
+ pigcd = 1 ntox = 1 toxref = 4.23E-9
+ agidl = 1E-10 bgidl = 1.181082E9 cgidl = 300
+ egidl = 0.1 noia = 1.5E42 noib = 0
+ noic = 0 em = 4.1E7 af = 1
+ ef = 1 kf = 0 lintnoi = -2E-7
+ tnoia = 2.5E7 tnoib = 0 ntnoi = 1
+ rnoia = 0.69 rnoib = 0.34 xpart = 0
+ cgso = {5.248925E-11/sw_func_tox_lv_ratio} cgdo = {5.248925E-11/sw_func_tox_lv_ratio} cgbo = {0/sw_func_tox_lv_ratio}
+ ckappas = 0.6 cf = 1.2E-11 clc = 1E-7
+ cle = 0.6 dlc = -3E-9 dwc = 0
+ vfbcv = -0.14469 noff = 3.9 voffcv = -0.10701
+ acde = 0.8 moin = 18.13 cgsl = {9.548271750000001E-12/sw_func_tox_lv_ratio}
+ cgdl = {9.548271750000001E-12/sw_func_tox_lv_ratio} ijthsrev = 0.1 ijthsfwd = 0.1
+ xjbvs = 1 bvs = 12.69 jss = 2.1483E-5
+ jsws = 8.040000000000001E-10 cjs = {sw_psd_nw_cj} mjs = 0.34629
+ mjsws = 0.29781 cjsws = {9.888891999999999E-11*sw_func_psd_nw_cj} cjswgs = {2.39155046E-10*sw_func_psd_nw_cj}
+ mjswgs = 0.9274 pbs = 0.6587 pbsws = 0.7418
+ pbswgs = 1.4338 xrcrg1 = 12 xrcrg2 = 1
+ rbpb = 50 rbpd = 50 rbps = 50
+ rbdb = 50 rbsb = 50 gbmin = 1E-12
+ tnom = 30 ute = -0.33954 kt1 = -0.4485
+ kt1l = 0 kt2 = -7.5706E-3 ua1 = 1.6104E-9
+ ub1 = -5.609E-19 uc1 = -1.0858E-10 at = 9.09E4
+ prt = 0 njs = 1.3632 xtis = 5.2
+ tpb = 2.0386E-3 tpbsw = 1.246E-3 tpbswg = 0
+ tcj = 1.2407E-3 tcjsw = 3.7357E-4 tcjswg = 2E-12
+ tvoff = 0 tvfbsdoff = 0 saref = 3E-6
+ sbref = 3E-6 wlod = 0 ku0 = 4.5E-8
+ kvsat = 0.5 kvth0 = 3.29E-8 tku0 = 0
+ llodku0 = 0 wlodku0 = 1 llodvth = 0
+ wlodvth = 1 lku0 = 0 wku0 = 2.5E-7
+ pku0 = 0 lkvth0 = 0 wkvth0 = 2E-7
+ pkvth0 = 0 stk2 = 0 lodk2 = 1
+ steta0 = 0 lodeta0 = 1"#;

/// Verbatim first `.model` block of Sky130 `sky130_fd_pr__nfet_01v8.spice`
/// (line 48; 86 physical lines). Census per the file header: 254
/// distinct parameters, 15 mapped by name (5.9%), 4 geometry bounds +
/// `BINUNIT=2` + 5 accepted-zero selectors newly stored, 0 of the 9
/// core binning coefficients present, 10 selectors + `VERSION`
/// refused by name, 217 otherwise unsupported; the first refused
/// token as written is `VERSION` (after the accepted geometry bounds).
const SKY130_NFET_01V8_FIRST_MODEL: &str = r#".model nshort_model.1 nmos
+ level = 54 lmin = 8E-6 lmax = 2.02E-5 wmin = 7E-6
+ wmax = 1.01E-3 version = 4.5
+ binunit = 2 mobmod = 0 capmod = 2
+ rdsmod = 0 igcmod = 0 igbmod = 0
+ rbodymod = 1 trnqsmod = 0 acnqsmod = 0
+ fnoimod = 1 tnoimod = 1 diomod = 1
+ tempmod = 0 permod = 1 geomod = 0
+ rgatemod = 0 epsrox = 3.9 toxe = 4.148E-9
+ toxm = 4.148E-9 dtox = 0 xj = 1.5E-7
+ ndep = 1.7E17 ngate = 9.999999999999999E22 nsd = 1E20
+ rsh = {swx_nrds} rshg = 0.1 phin = 0
+ wint = {2.1859E-8+sw_activecd} wl = 0 wln = 1
+ ww = 0 wwn = 1 wwl = 0
+ lint = {1.1932E-8-sw_polycd} ll = 0 lln = 1
+ lw = 0 lwn = 1 lwl = 0
+ llc = 0 lwc = 0 lwlc = 0
+ wlc = 0 wwc = 0 wwlc = 0
+ dwg = 0 dwb = 0 xl = 0
+ xw = 0 dmcg = 0 dmdg = 0
+ dmcgt = 0 xgw = 0 xgl = 0
+ ngcon = 1 vth0 = 0.5190093 k1 = 0.54086565
+ k2 = -0.026724591 k3 = 2 k3b = 0.54
+ w0 = 0 lpe0 = 1.0325E-7 lpeb = -7.082E-8
+ vbm = -3 dvtp0 = 0 dvtp1 = 0
+ dvt0 = 0 dvt1 = 0.53 dvt2 = -0.032
+ dvt0w = -3.58 dvt1w = 1.6706E6 dvt2w = 0.068
+ vfbsdoff = 0 u0 = 0.0318614 ua = -7.586635699999999E-10
+ ub = 1.674192E-18 uc = 4.9242E-11 ud = 0
+ up = 0 lp = 1 eu = 1.67
+ vsat = 8E4 a0 = 1.334619 ags = 0.4051693
+ b0 = 0 b1 = 2.1073424E-24 keta = -8.7946E-3
+ a1 = 0 a2 = 0.42385546 rdsw = 65.968
+ rdswmin = 0 rdw = 0 rdwmin = 0
+ rsw = 0 rswmin = 0 prwb = 0
+ prwg = 0.021507 wr = 1 voff = -0.1052686
+ voffl = 5.8197729E-9 minv = 0 nfactor = 2.63331
+ eta0 = 0.08 etab = -0.07 dsub = 0.56
+ cit = 0 cdsc = 0 cdscb = 0
+ cdscd = 5.4E-3 pclm = 0.026316 pdiblc1 = 0.39
+ pdiblc2 = 3.0734587E-3 pdiblcb = -0.025 drout = 0.56
+ pscbe1 = 7.5467416E8 pscbe2 = 1E-12 pvag = 0
+ delta = 0.01 fprout = 0 pdits = 0
+ pditsl = 0 pditsd = 0 lambda = 0
+ vtl = 0 lc = 5E-9 xn = 3
+ alpha0 = 3E-8 alpha1 = 0.85 beta0 = 13.86
+ aigbacc = 1 bigbacc = 0 cigbacc = 0
+ nigbacc = 0 aigbinv = 0.35 bigbinv = 0.03
+ cigbinv = 6E-3 eigbinv = 1.1 nigbinv = 0
+ aigc = 0.43 bigc = 0.054 cigc = 0.075
+ aigsd = 0.43 bigsd = 0.054 cigsd = 0.075
+ dlcig = 0 nigc = 0 poxedge = 1
+ pigcd = 1 ntox = 1 toxref = 4.148E-9
+ agidl = 0 bgidl = 2.3E9 cgidl = 0.5
+ egidl = 0.8 noia = 2.5E42 noib = 0
+ noic = 0 em = 4.1E7 af = 1
+ ef = 0.84 kf = 0 lintnoi = -1E-7
+ tnoia = 1.5E7 tnoib = 9.9E6 ntnoi = 1
+ rnoia = 0.94 rnoib = 0.26 xpart = 0
+ cgso = {2.449068E-10/sw_func_tox_lv_ratio} cgdo = {2.449068E-10/sw_func_tox_lv_ratio} cgbo = {1E-13/sw_func_tox_lv_ratio}
+ ckappas = 0.6 cf = 1.4067E-12 clc = 1E-7
+ cle = 0.6 dlc = 9.87908E-9 dwc = 0
+ vfbcv = -1 noff = 3.4037 voffcv = -0.17287
+ acde = 0.4 moin = 6.9 cgsl = {0/sw_func_tox_lv_ratio}
+ cgdl = {0/sw_func_tox_lv_ratio} ijthsrev = 0.1 ijthsfwd = 0.1
+ xjbvs = 1 bvs = 11.7 jss = 2.75E-3
+ jsws = 6E-10 cjs = {sw_nsd_pw_cj} mjs = 0.44
+ mjsws = 9E-4 cjsws = {3.67354204E-11*sw_func_nsd_pw_cj} cjswgs = {2.38232788E-10*sw_func_nsd_pw_cj}
+ mjswgs = 0.8 pbs = 0.729 pbsws = 0.2
+ pbswgs = 0.95578 xrcrg1 = 12 xrcrg2 = 1
+ rbpb = 50 rbpd = 50 rbps = 50
+ rbdb = 50 rbsb = 50 gbmin = 1E-12
+ tnom = 30 ute = -1.8134 kt1 = -0.31303
+ kt1l = 0 kt2 = -0.045313337 ua1 = 3.7602E-10
+ ub1 = -6.3962E-19 uc1 = 1.5829713E-11 at = 1.4E5
+ prt = 0 njs = 1.2928 xtis = 2
+ tpb = 1.2287E-3 tpbsw = 0 tpbswg = 0
+ tcj = 7.92E-4 tcjsw = 1E-5 tcjswg = 0
+ tvoff = 0 tvfbsdoff = 0 saref = 3E-6
+ sbref = 3E-6 wlod = 0 ku0 = -2.7E-8
+ kvsat = 0.2 kvth0 = 9.8E-9 tku0 = 0
+ llodku0 = 0 wlodku0 = 1 llodvth = 0
+ wlodvth = 1 lku0 = 0 wku0 = 0
+ pku0 = 0 lkvth0 = 0 wkvth0 = 2E-7
+ pkvth0 = 0 stk2 = 0 lodk2 = 1
+ steta0 = 0 lodeta0 = 1"#;

#[test]
fn real_sky130_cards_refuse_with_census_pinned_errors() {
    // Stage-b pin: the geometry bounds before VERSION are now accepted
    // and stored, so the wholesale refusal of the real cards fires at
    // VERSION (the subset declares no BSIM4 version) -- still a named
    // refusal of the whole card, never a partial application.
    let error = parse_bsim4_model_card(SKY130_PFET_01V8_FIRST_MODEL).unwrap_err();
    assert_eq!(
        error.0,
        "unsupported VERSION=4.5 in BSIM4 model 'pshort_model.1': \
         the BSIM4-subset card declares no BSIM4 version and is not BSIM4-conformant, \
         so no VERSION value can be accepted for it; omit VERSION"
    );
    let error = parse_bsim4_model_card(SKY130_NFET_01V8_FIRST_MODEL).unwrap_err();
    assert_eq!(
        error.0,
        "unsupported VERSION=4.5 in BSIM4 model 'nshort_model.1': \
         the BSIM4-subset card declares no BSIM4 version and is not BSIM4-conformant, \
         so no VERSION value can be accepted for it; omit VERSION"
    );
}

/// Structural deck for the binder end-to-end check. The structural parser
/// has no `.model` support (it rejects the directive), so -- exactly as
/// for Level-1 cards -- the `.model` line is extracted with
/// `parse_bsim4_model_card` and bound by name through a model package.
const DRIVER: &str = "bsim4 deck driver\n\
    .subckt driver in out vdd vss\n\
    RD vdd out 10k\n\
    M1 out in vss vss nsub w=2u l=1u\n\
    .ends driver\n";

fn drive(circuit: &mut icstudio_spice::Circuit) {
    let vdd = circuit.node("vdd");
    let vss = circuit.node("vss");
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VSS", vss, ground, 0.0);
    circuit.voltage_source("VIN", input, ground, 1.2);
}

#[test]
fn deck_model_binds_like_the_programmatic_package() {
    let netlist = SpiceParser::parse(DRIVER).unwrap();

    // Package equivalent with the subset card written out literally.
    let literal = Bsim4Subset {
        kind: MosfetKind::Nmos,
        vth0: 0.45,
        k1: 0.55,
        eta0: 0.06,
        nfactor: 1.35,
        u0: 410.0,
        vsat: 9.5e4,
        lambda: 0.03,
        width: 3.0e-6,
        length: 1.5e-6,
        toxe: 2.1e-9,
        phi: 0.62,
        temperature_k: 310.15,
        kt1: -0.0011,
        ute: -1.6,
        ua: 1.0e-9,
        rds: 25.0,
        cgso: 3.0e-10,
        cgdo: 2.5e-10,
        cj: 1.8e-3,
        pb: 0.85,
        junction_length: 2.5e-7,
        flicker_kf: Some(4.0e-25),
        flicker_af: Some(1.8),
        binunit: Some(2.0),
        lmin: Some(8.0e-6),
        lmax: Some(2.02e-5),
        wmin: Some(7.0e-6),
        wmax: Some(1.01e-3),
        pmin: Some(0.0),
        pmax: Some(0.0),
        lvth0: 0.0,
        wvth0: 0.0,
        pvth0: 0.0,
        lk1: 0.0,
        wk1: 0.0,
        pk1: 0.0,
        lu0: 0.0,
        wu0: 0.0,
        pu0: 0.0,
    };
    assert_eq!(subset_card(), literal);

    let mut bound = {
        let (name, card) = parse_bsim4_model_card(SUBSET_CARD).unwrap();
        let package =
            DeviceModelPackage::new("deck_bsim4", false, vec![(name, DeviceModel::Bsim4(card))])
                .unwrap();
        from_netlist_with_model_package(&netlist, &package).unwrap()
    };
    let mut programmatic = {
        let package = DeviceModelPackage::new(
            "programmatic_bsim4",
            false,
            vec![("nsub".to_string(), DeviceModel::Bsim4(literal))],
        )
        .unwrap();
        from_netlist_with_model_package(&netlist, &package).unwrap()
    };

    // The bound element carries the parsed card, with the instance w/l
    // overriding the card W/L (the pre-existing package binder rule).
    let bound_card = bound
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Bsim4Mosfet { card, .. } => Some(*card),
            _ => None,
        })
        .expect("the netlist MOSFET is bound as a BSIM4 device");
    assert_eq!(bound_card.width, 2.0e-6);
    assert_eq!(bound_card.length, 1.0e-6);
    assert_eq!(bound_card.vth0, 0.45);

    drive(&mut bound);
    drive(&mut programmatic);
    let bound_point = bound.operating_point().unwrap();
    let programmatic_point = programmatic.operating_point().unwrap();
    // Same binder, same card values: the operating points are identical.
    assert_eq!(
        bound_point.voltage("out").unwrap(),
        programmatic_point.voltage("out").unwrap()
    );
    for index in 0..3 {
        assert_eq!(
            bound_point.branch_current(index),
            programmatic_point.branch_current(index),
            "branch {index}"
        );
    }
    assert!(bound_point.voltage("out").unwrap() < 1.8);
}
