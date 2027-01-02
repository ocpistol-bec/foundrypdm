//! Laser nesting routes.

use super::common::*;

#[derive(Deserialize)]
pub struct ParseGcodeReq {
    pub gcode: String,
}

/// POST /gcode/parse — read-only parse of G-code into a summary + 2.5D toolpath for visualization.
pub async fn parse_gcode_endpoint(
    Extension(authed): Extension<Authed>,
    Json(body): Json<ParseGcodeReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let _org = require_org(&authed);
    let summary = pdm_core::gcode::parse_gcode(&body.gcode);
    Ok(serde_json::json!({ "summary": summary }).into())
}

#[derive(Deserialize)]
pub struct NestPartReq {
    pub item_id: Uuid,
    /// Exact CAD version to nest; omitted → the item's newest flat pattern.
    pub file_version_id: Option<Uuid>,
    #[serde(default = "default_qty")]
    pub quantity: i32,
    /// Cut layer. "auto" (default) follows flat-pattern conventions:
    /// CUT/OUTLINE/contour layers are cut, BEND_*/mark/etch layers are
    /// marking. A specific layer name restricts cutting to that layer.
    pub layer_cut: Option<String>,
    pub layers_mark: Option<Vec<String>>,
    /// A plan of what each layer of the part's flat pattern does on this nest:
    /// "cut" (through), "blind" (needs `depth_mm`, a router cut that leaves
    /// material under it), "mark" (follows the part, not nested) or "ignore".
    /// Layer names are the file's own, case-sensitive. Layers the plan does
    /// not name fall back to the name-based detection; when the plan is
    /// absent, `layer_cut` / `layers_mark` apply instead.
    #[serde(default)]
    pub layer_roles: Option<Vec<pdm_core::NestLayerRole>>,
    /// Source unit override: "mm" | "in" | "unknown" (defer to the file).
    pub unit: Option<String>,
    /// Use a mirror of the original geometry for this line (default false).
    #[serde(default)]
    pub mirror: bool,
    /// Allow the solver to flip copies of this line (default false). A flipped copy is cut with
    /// the sheet's bottom face up, which is wrong for sheet with one good face, so flipping is
    /// something a line asks for.
    #[serde(default)]
    pub allow_mirror: bool,
    /// This part's grain preference: "along_length" | "along_width" | "any"
    /// (default "any"). Drives rotation restriction with the sheet grain.
    #[serde(default)]
    pub grain: Option<String>,
    /// Rotation increment in degrees (90 default => 0/90/180/270; 45 => 8;
    /// 180 => 0/180).
    #[serde(default = "default_step_angle")]
    pub step_angle: f64,
    /// Nesting priority (lower number placed first). Default 1.
    #[serde(default = "default_priority")]
    pub priority: i32,
    /// Part label drawn when the nest has "add part labels" on.
    #[serde(default)]
    pub label: Option<String>,
    /// Nest by the part's bounding box instead of its outline.
    #[serde(default)]
    pub use_bounding_box: bool,
    /// Request common-edge alignment (preference).
    #[serde(default)]
    pub common_edge: bool,
    /// Minimum placed quantity (preference; quantity is the primary demand).
    #[serde(default)]
    pub min_qty: i32,
    /// Filler copies on top of `quantity`, placed only where the sheets have space left.
    #[serde(default)]
    pub filler_qty: i32,
    /// A filler part: its copies only take the cut-outs and gaps the other parts leave, and
    /// `quantity` is the most copies placed. It never adds a sheet.
    #[serde(default)]
    pub filler: bool,
}

/// Filler parts only use leftover space, so a nest needs at least one ordinary part.
fn require_ordinary_part(parts: &[NestPartReq]) -> Result<(), AppError> {
    if parts.is_empty() {
        return Err(AppError(PdmError::BadRequest("no parts".into())));
    }
    if parts.iter().all(|p| p.filler) {
        return Err(AppError(PdmError::Validation(
            "a nest needs at least one part that is not a filler part".into(),
        )));
    }
    Ok(())
}

fn default_step_angle() -> f64 {
    90.0
}

fn default_priority() -> i32 {
    1
}

fn default_qty() -> i32 {
    1
}

fn default_true() -> bool {
    true
}

/// One sheet-size definition for a multi-size nest (dimensions in `units`).
#[derive(Deserialize)]
pub struct SheetDefReq {
    pub width_mm: f64,
    pub length_mm: f64,
    /// Number of physical sheets of this size; `None` = as many as needed.
    #[serde(default)]
    pub quantity: Option<i32>,
}

#[derive(Deserialize)]
pub struct CreateLaserNestReq {
    pub name: String,
    pub project_id: Option<Uuid>,
    pub machine_id: Option<Uuid>,
    pub material: Option<String>,
    pub thickness_mm: Option<f64>,
    /// The unit the user entered `stock_width_mm`, `stock_height_mm`,
    /// `edge_margin_mm` and `part_gap_mm` in: "mm" (default) or "in". All
    /// dimensions are stored internally in millimetres; "in" inputs are
    /// converted (×25.4) at create time. The org's nest defaults use the
    /// org's own units, not this field.
    #[serde(default)]
    pub units: Option<String>,
    /// Sheet width, in `units`. When omitted, the first sheet's width applies
    /// if `sheets` is sent, then the org's nest default `width`.
    #[serde(default)]
    pub stock_width_mm: Option<f64>,
    /// Sheet height, in `units`. When omitted, the first sheet's length
    /// applies if `sheets` is sent, then the org's nest default `length`.
    #[serde(default)]
    pub stock_height_mm: Option<f64>,
    /// Sheet-size definitions to work through in order. When present and
    /// non-empty, these (converted to mm) replace the single stock size;
    /// `stock_width_mm`/`stock_height_mm` then record the primary sheet.
    #[serde(default)]
    pub sheets: Vec<SheetDefReq>,
    /// Edge margin, in `units`. When omitted, the org's nest default
    /// `margin` applies, then 10 mm.
    pub edge_margin_mm: Option<f64>,
    /// Uniform part spacing (legacy): used for both axes when the separate
    /// `spacing_*_mm` values are absent. When omitted too, the org's
    /// `spacingX` and `spacingY` apply, then 5 mm.
    pub part_gap_mm: Option<f64>,
    /// Horizontal (x-axis) spacing between parts, in `units`. When omitted,
    /// `part_gap_mm` applies, then the org's `spacingX`, then 5 mm.
    pub spacing_x_mm: Option<f64>,
    /// Vertical (y-axis) spacing between parts, in `units`. When omitted,
    /// `part_gap_mm` applies, then the org's `spacingY`, then 5 mm.
    pub spacing_y_mm: Option<f64>,
    /// Sheet grain direction: "along_length" | "along_width" | "any". When
    /// omitted, the org's nest default `grainDirection` applies, then
    /// "along_length". Drives per-part rotation restriction.
    #[serde(default)]
    pub grain_direction: Option<String>,
    /// Which corner the fill starts from. When omitted, the org's nest
    /// default `nestingCorner` applies, then "lower_left".
    #[serde(default)]
    pub nesting_corner: Option<String>,
    /// Nesting origin offset from the stock lower-left corner, in `units`
    /// (default 0).
    #[serde(default)]
    pub origin_x_mm: Option<f64>,
    #[serde(default)]
    pub origin_y_mm: Option<f64>,
    /// Reference gap between sheets, in `units` (for the manifest/package).
    #[serde(default)]
    pub sheet_sheet_distance_mm: Option<f64>,
    /// Request a guillotine-cuttable layout (preference). When omitted, the
    /// org's nest default `guillotine` applies, then false.
    #[serde(default)]
    pub guillotine: Option<bool>,
    /// Draw part labels on the sheet DXF + preview. When omitted, the org's
    /// nest default `addPartLabels` applies, then false.
    #[serde(default)]
    pub add_part_labels: Option<bool>,
    /// Fill direction preference ("auto" default).
    #[serde(default)]
    pub fill_direction: Option<String>,
    /// Use automatic sheet origins (default true).
    #[serde(default = "default_true")]
    pub auto_sheet_origins: bool,
    /// Fill all requested sheets even if not needed (preference).
    #[serde(default)]
    pub fill_all_sheets: bool,
    /// Optimize part pairs (preference).
    #[serde(default)]
    pub optimized_pairs: bool,
    /// Seat remaining copies in the cut-outs of already-placed parts, which
    /// saves material (fewer sheets).
    #[serde(default)]
    pub nest_in_cutouts: bool,
    /// Source unit for part DXFs that declare no `$INSUNITS` and have no
    /// per-part override: "mm", "in", or "auto" (default — honour the file's
    /// `$INSUNITS`, falling back to mm when the file is unitless). When
    /// omitted, the org's nest default `partUnit` applies, then "mm".
    #[serde(default)]
    pub default_part_unit: Option<String>,
    pub allowed_rotations: Option<Vec<f64>>,
    pub seed: Option<i64>,
    #[serde(default)]
    pub parts: Vec<NestPartReq>,
    /// When set, parts that don't all share the same material/thickness are
    /// allowed in one run: the user was asked and confirmed to nest them
    /// together anyway.
    #[serde(default)]
    pub mixed_ok: bool,
}

#[derive(Deserialize)]
pub struct ListLaserNestsQuery {
    pub project_id: Option<Uuid>,
    pub limit: Option<i32>,
}

/// Resolved, version-pinned source for one nest part.
pub(crate) struct PartSource {
    pub(crate) item_id: Uuid,
    pub(crate) file_version_id: Uuid,
    pub(crate) artifact_id: Option<Uuid>,
    pub(crate) dxf_sha: String,
    pub(crate) dxf_size: i64,
    pub(crate) part_number: String,
    pub(crate) revision_label: String,
    pub(crate) layer_cut: String,
    pub(crate) layers_mark: Vec<String>,
    /// The part line's layer-role plan; empty when the line relies on the
    /// name-based detection or the legacy `layer_cut` / `layers_mark`.
    pub(crate) layer_roles: Vec<pdm_core::NestLayerRole>,
    pub(crate) unit: String,
    pub(crate) mirror: bool,
    pub(crate) allow_mirror: bool,
    pub(crate) part_grain: String,
    pub(crate) step_angle: f64,
    pub(crate) priority: i32,
    pub(crate) label: String,
    pub(crate) use_bounding_box: bool,
    pub(crate) common_edge: bool,
    pub(crate) min_qty: i32,
    pub(crate) filler_qty: i32,
    pub(crate) material: Option<String>,
    pub(crate) thickness_mm: Option<f64>,
}

fn is_dxf_filename(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .map(|e| e.eq_ignore_ascii_case("dxf"))
        .unwrap_or(false)
}

/// Millimetres-per-unit factor for the nest's dimensional inputs (stock,
/// margin, gap). "in"/"inch" -> 25.4, otherwise 1.0.
fn stock_unit_factor(units: &Option<String>) -> f64 {
    match units
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("in") | Some("inch") | Some("inches") | Some("imperial") => 25.4,
        _ => 1.0,
    }
}

/// Where one nest margin or spacing value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueSource {
    /// The create request sent the value.
    Request,
    /// The org's nest defaults supplied the value.
    OrgNestDefaults,
    /// Neither the request nor the org set it, so the server fallback applies.
    ServerDefault,
}

impl ValueSource {
    /// The name shown in the create answer.
    fn label(self) -> &'static str {
        match self {
            ValueSource::Request => "request",
            ValueSource::OrgNestDefaults => "org nest defaults",
            ValueSource::ServerDefault => "server default",
        }
    }
}

/// The margin and spacing a new nest stores, in mm, with the source of each.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ResolvedSpacing {
    margin_mm: f64,
    gap_x_mm: f64,
    gap_y_mm: f64,
    part_gap_mm: f64,
    margin_from: ValueSource,
    spacing_x_from: ValueSource,
    spacing_y_from: ValueSource,
}

/// Picks the edge margin and the part spacing for a new nest. The request
/// wins over the org's nest defaults, and the org's defaults win over the
/// server fallbacks (10 mm margin, 5 mm spacing).
///
/// Order for spacing in X: the request's `spacing_x`, the request's legacy
/// `part_gap`, the org's `spacingX`, then 5 mm. Spacing in Y uses the same
/// order with `spacing_y` and `spacingY`. Request values are in
/// `req_unit_factor` millimetres per unit. Org values are in the org's
/// `units`, read with `stock_unit_factor`.
///
/// A value the org supplies must be finite and 0 or more. Only the values
/// the choice uses are checked. An error names the org setting to fix.
///
/// The stored `part_gap` is the request's `part_gap` when it is given. It is
/// 0 when both chosen spacings are 0, so the worker does not fall back to
/// 5 mm. Otherwise it is 5 mm.
fn resolve_nest_spacing(
    req_margin: Option<f64>,
    req_spacing_x: Option<f64>,
    req_spacing_y: Option<f64>,
    req_part_gap: Option<f64>,
    req_unit_factor: f64,
    org: Option<&pdm_core::NestDefaults>,
) -> Result<ResolvedSpacing, String> {
    let org_factor = stock_unit_factor(&org.and_then(|d| d.units.clone()));
    let org_value = |get: fn(&pdm_core::NestDefaults) -> Option<f64>,
                     name: &str|
     -> Result<Option<f64>, String> {
        match org.and_then(get) {
            Some(v) if v.is_finite() && v >= 0.0 => Ok(Some(v * org_factor)),
            Some(v) => Err(format!(
                "the org's nest defaults have {name} {v}: fix it in Settings"
            )),
            None => Ok(None),
        }
    };

    let (margin_mm, margin_from) = match req_margin {
        Some(m) => (m * req_unit_factor, ValueSource::Request),
        None => match org_value(|d| d.margin, "margin")? {
            Some(m) => (m, ValueSource::OrgNestDefaults),
            None => (10.0, ValueSource::ServerDefault),
        },
    };

    let req_gap = req_part_gap.map(|g| g * req_unit_factor);
    let (gap_x_mm, spacing_x_from) = match (req_spacing_x, req_gap) {
        (Some(s), _) => (s * req_unit_factor, ValueSource::Request),
        (None, Some(g)) => (g, ValueSource::Request),
        (None, None) => match org_value(|d| d.spacing_x, "spacing X")? {
            Some(s) => (s, ValueSource::OrgNestDefaults),
            None => (5.0, ValueSource::ServerDefault),
        },
    };
    let (gap_y_mm, spacing_y_from) = match (req_spacing_y, req_gap) {
        (Some(s), _) => (s * req_unit_factor, ValueSource::Request),
        (None, Some(g)) => (g, ValueSource::Request),
        (None, None) => match org_value(|d| d.spacing_y, "spacing Y")? {
            Some(s) => (s, ValueSource::OrgNestDefaults),
            None => (5.0, ValueSource::ServerDefault),
        },
    };

    let part_gap_mm = match req_gap {
        Some(g) => g,
        None if gap_x_mm == 0.0 && gap_y_mm == 0.0 => 0.0,
        None => 5.0,
    };

    Ok(ResolvedSpacing {
        margin_mm,
        gap_x_mm,
        gap_y_mm,
        part_gap_mm,
        margin_from,
        spacing_x_from,
        spacing_y_from,
    })
}

/// The choices a laser-nest create request makes. A `None` leaves the choice
/// to the org's nest defaults, then to the server default.
#[derive(Debug, Default)]
struct NestChoiceReq {
    /// Millimetres per unit of the request's own lengths.
    unit_factor: f64,
    /// Sheet width and height, in the request's units.
    stock_width: Option<f64>,
    stock_height: Option<f64>,
    /// The first `sheets` entry's width and length, in the request's units.
    first_sheet: Option<(f64, f64)>,
    margin: Option<f64>,
    spacing_x: Option<f64>,
    spacing_y: Option<f64>,
    part_gap: Option<f64>,
    grain: Option<String>,
    corner: Option<String>,
    guillotine: Option<bool>,
    add_part_labels: Option<bool>,
    part_unit: Option<String>,
}

/// Every value a new laser nest stores. Lengths are in mm. Each `*_from`
/// field says where its value came from.
#[derive(Debug)]
struct ResolvedNest {
    stock_width_mm: f64,
    stock_height_mm: f64,
    spacing: ResolvedSpacing,
    grain: String,
    corner: String,
    guillotine: bool,
    add_part_labels: bool,
    part_unit: String,
    sheet_width_from: ValueSource,
    sheet_height_from: ValueSource,
    grain_from: ValueSource,
    corner_from: ValueSource,
    guillotine_from: ValueSource,
    labels_from: ValueSource,
    part_unit_from: ValueSource,
}

impl ResolvedNest {
    /// The `sources` object of the create answer. Its keys are fixed.
    fn sources_json(&self) -> serde_json::Value {
        serde_json::json!({
            "margin": self.spacing.margin_from.label(),
            "spacing_x": self.spacing.spacing_x_from.label(),
            "spacing_y": self.spacing.spacing_y_from.label(),
            "sheet_width": self.sheet_width_from.label(),
            "sheet_height": self.sheet_height_from.label(),
            "grain": self.grain_from.label(),
            "corner": self.corner_from.label(),
            "guillotine": self.guillotine_from.label(),
            "labels": self.labels_from.label(),
            "part_unit": self.part_unit_from.label(),
        })
    }
}

/// Drops a blank string, so a blank value counts as not set.
fn set_text(v: Option<&str>) -> Option<&str> {
    v.filter(|s| !s.trim().is_empty())
}

/// The request's value when it is set, else the org's value, else nothing.
fn chosen<T>(req: Option<T>, org: Option<T>) -> (Option<T>, ValueSource) {
    match (req, org) {
        (Some(v), _) => (Some(v), ValueSource::Request),
        (None, Some(v)) => (Some(v), ValueSource::OrgNestDefaults),
        (None, None) => (None, ValueSource::ServerDefault),
    }
}

/// Picks one sheet dimension in mm. The request wins. Then the first sheet
/// applies, when `sheets` is sent. Then the org's size applies, and it must
/// be above 0. A size with no source is an error.
///
/// `names` is (the request field, the org setting, the label in messages).
fn sheet_dimension(
    req_value: Option<f64>,
    first_sheet: Option<f64>,
    org_value: Option<f64>,
    unit_factor: f64,
    org_factor: f64,
    names: (&str, &str, &str),
) -> Result<(f64, ValueSource), String> {
    let (field, setting, label) = names;
    if let Some(v) = req_value.or(first_sheet) {
        return Ok((v * unit_factor, ValueSource::Request));
    }
    match org_value {
        Some(v) if v.is_finite() && v > 0.0 => Ok((v * org_factor, ValueSource::OrgNestDefaults)),
        Some(v) => Err(format!(
            "the org's nest defaults have {setting} {v}: fix it in Settings"
        )),
        None => Err(format!(
            "no {label}: send {field}, or set the {setting} in the org's nest defaults in Settings"
        )),
    }
}

/// Picks every value a new laser nest stores. For each value the request
/// wins, then the org's nest defaults, then the server default.
///
/// The org's lengths (sheet size, margin and spacing) are read in the org's
/// own `units`. The request's lengths are read with `unit_factor`. A sheet
/// size the request leaves out comes from the first sheet when `sheets` is
/// sent, and that size counts as "request".
///
/// Blank text counts as not set. Presence decides the source, so an unknown
/// grain, corner or part unit from the request still counts as "request",
/// and it takes the fixed value as before.
fn resolve_nest_choices(
    req: &NestChoiceReq,
    org: Option<&pdm_core::NestDefaults>,
) -> Result<ResolvedNest, String> {
    let spacing = resolve_nest_spacing(
        req.margin,
        req.spacing_x,
        req.spacing_y,
        req.part_gap,
        req.unit_factor,
        org,
    )?;
    let org_factor = stock_unit_factor(&org.and_then(|d| d.units.clone()));
    let (stock_width_mm, sheet_width_from) = sheet_dimension(
        req.stock_width,
        req.first_sheet.map(|s| s.0),
        org.and_then(|d| d.width),
        req.unit_factor,
        org_factor,
        ("stock_width_mm", "width", "sheet width"),
    )?;
    let (stock_height_mm, sheet_height_from) = sheet_dimension(
        req.stock_height,
        req.first_sheet.map(|s| s.1),
        org.and_then(|d| d.length),
        req.unit_factor,
        org_factor,
        ("stock_height_mm", "length", "sheet height"),
    )?;
    let (grain_in, grain_from) = chosen(
        set_text(req.grain.as_deref()),
        set_text(org.and_then(|d| d.grain_direction.as_deref())),
    );
    let (corner_in, corner_from) = chosen(
        set_text(req.corner.as_deref()),
        set_text(org.and_then(|d| d.nesting_corner.as_deref())),
    );
    let (guillotine_in, guillotine_from) = chosen(req.guillotine, org.and_then(|d| d.guillotine));
    let (labels_in, labels_from) = chosen(req.add_part_labels, org.and_then(|d| d.add_part_labels));
    let (part_unit_in, part_unit_from) = chosen(
        set_text(req.part_unit.as_deref()),
        set_text(org.and_then(|d| d.part_unit.as_deref())),
    );
    Ok(ResolvedNest {
        stock_width_mm,
        stock_height_mm,
        spacing,
        grain: sheet_grain_value(&grain_in.map(str::to_string)),
        corner: corner_value(&corner_in.map(str::to_string)),
        guillotine: guillotine_in.unwrap_or(false),
        add_part_labels: labels_in.unwrap_or(false),
        part_unit: default_part_unit_of(&part_unit_in.map(str::to_string)),
        sheet_width_from,
        sheet_height_from,
        grain_from,
        corner_from,
        guillotine_from,
        labels_from,
        part_unit_from,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod nest_spacing_tests {
    use super::{ResolvedSpacing, ValueSource, resolve_nest_spacing};

    fn org(set: impl FnOnce(&mut pdm_core::NestDefaults)) -> pdm_core::NestDefaults {
        let mut d = pdm_core::NestDefaults::default();
        set(&mut d);
        d
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn request_values_win_over_org_values() {
        let d = org(|d| {
            d.margin = Some(8.0);
            d.spacing_x = Some(6.0);
            d.spacing_y = Some(7.0);
        });
        let r = resolve_nest_spacing(Some(3.0), Some(1.0), Some(2.0), None, 1.0, Some(&d)).unwrap();
        assert!(close(r.margin_mm, 3.0));
        assert!(close(r.gap_x_mm, 1.0));
        assert!(close(r.gap_y_mm, 2.0));
        assert!(close(r.part_gap_mm, 5.0));
        assert_eq!(r.margin_from, ValueSource::Request);
        assert_eq!(r.spacing_x_from, ValueSource::Request);
        assert_eq!(r.spacing_y_from, ValueSource::Request);
    }

    #[test]
    fn org_values_apply_in_millimetres() {
        let d = org(|d| {
            d.units = Some("mm".into());
            d.margin = Some(4.0);
            d.spacing_x = Some(1.5);
            d.spacing_y = Some(2.5);
        });
        let r = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap();
        assert!(close(r.margin_mm, 4.0));
        assert!(close(r.gap_x_mm, 1.5));
        assert!(close(r.gap_y_mm, 2.5));
        assert!(close(r.part_gap_mm, 5.0));
        assert_eq!(r.margin_from, ValueSource::OrgNestDefaults);
        assert_eq!(r.spacing_x_from, ValueSource::OrgNestDefaults);
        assert_eq!(r.spacing_y_from, ValueSource::OrgNestDefaults);
    }

    #[test]
    fn org_values_apply_in_inches() {
        let d = org(|d| {
            d.units = Some("in".into());
            d.margin = Some(0.5);
            d.spacing_x = Some(0.1);
            d.spacing_y = Some(0.2);
        });
        let r = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap();
        assert!(close(r.margin_mm, 12.7));
        assert!(close(r.gap_x_mm, 2.54));
        assert!(close(r.gap_y_mm, 5.08));
        assert!(close(r.part_gap_mm, 5.0));
    }

    #[test]
    fn request_values_use_request_units() {
        let r = resolve_nest_spacing(Some(0.4), Some(0.1), Some(0.2), None, 25.4, None).unwrap();
        assert!(close(r.margin_mm, 10.16));
        assert!(close(r.gap_x_mm, 2.54));
        assert!(close(r.gap_y_mm, 5.08));
        assert!(close(r.part_gap_mm, 5.0));
    }

    #[test]
    fn legacy_part_gap_wins_over_org_spacing() {
        let d = org(|d| {
            d.spacing_x = Some(6.0);
            d.spacing_y = Some(7.0);
        });
        let r = resolve_nest_spacing(None, None, None, Some(2.0), 1.0, Some(&d)).unwrap();
        assert!(close(r.gap_x_mm, 2.0));
        assert!(close(r.gap_y_mm, 2.0));
        assert!(close(r.part_gap_mm, 2.0));
        assert_eq!(r.spacing_x_from, ValueSource::Request);
        assert_eq!(r.spacing_y_from, ValueSource::Request);
        assert_eq!(r.margin_from, ValueSource::ServerDefault);

        let inches = resolve_nest_spacing(None, None, None, Some(0.1), 25.4, None).unwrap();
        assert!(close(inches.gap_x_mm, 2.54));
        assert!(close(inches.part_gap_mm, 2.54));
    }

    #[test]
    fn server_defaults_apply_when_nothing_is_set() {
        let expected = ResolvedSpacing {
            margin_mm: 10.0,
            gap_x_mm: 5.0,
            gap_y_mm: 5.0,
            part_gap_mm: 5.0,
            margin_from: ValueSource::ServerDefault,
            spacing_x_from: ValueSource::ServerDefault,
            spacing_y_from: ValueSource::ServerDefault,
        };
        let none = resolve_nest_spacing(None, None, None, None, 1.0, None).unwrap();
        assert_eq!(none, expected);
        let empty = pdm_core::NestDefaults::default();
        let blank = resolve_nest_spacing(None, None, None, None, 1.0, Some(&empty)).unwrap();
        assert_eq!(blank, expected);
    }

    #[test]
    fn zero_chosen_spacing_stores_zero_part_gap() {
        let r = resolve_nest_spacing(None, Some(0.0), Some(0.0), None, 1.0, None).unwrap();
        assert!(close(r.gap_x_mm, 0.0));
        assert!(close(r.gap_y_mm, 0.0));
        assert!(close(r.part_gap_mm, 0.0));

        let d = org(|d| {
            d.spacing_x = Some(0.0);
            d.spacing_y = Some(0.0);
        });
        let from_org = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap();
        assert!(close(from_org.part_gap_mm, 0.0));
        assert_eq!(from_org.spacing_x_from, ValueSource::OrgNestDefaults);
    }

    #[test]
    fn one_nonzero_spacing_keeps_part_gap_at_five() {
        let r = resolve_nest_spacing(None, Some(0.0), Some(2.0), None, 1.0, None).unwrap();
        assert!(close(r.part_gap_mm, 5.0));
    }

    #[test]
    fn org_zero_margin_is_valid() {
        let d = org(|d| d.margin = Some(0.0));
        let r = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap();
        assert!(close(r.margin_mm, 0.0));
        assert_eq!(r.margin_from, ValueSource::OrgNestDefaults);
    }

    #[test]
    fn org_negative_value_is_refused_with_its_name() {
        let d = org(|d| d.margin = Some(-1.0));
        let msg = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap_err();
        assert!(msg.contains("margin -1"), "message: {msg}");
        assert!(msg.contains("fix it in Settings"), "message: {msg}");

        let d = org(|d| d.spacing_x = Some(-2.0));
        let msg = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap_err();
        assert!(msg.contains("spacing X -2"), "message: {msg}");
    }

    #[test]
    fn org_value_not_finite_is_refused() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let d = org(|d| d.spacing_y = Some(bad));
            let msg = resolve_nest_spacing(None, None, None, None, 1.0, Some(&d)).unwrap_err();
            assert!(msg.contains("spacing Y"), "message: {msg}");
        }
    }

    #[test]
    fn unused_org_value_is_not_checked() {
        let d = org(|d| {
            d.margin = Some(-1.0);
            d.spacing_x = Some(-2.0);
        });
        let r = resolve_nest_spacing(Some(3.0), Some(1.0), None, None, 1.0, Some(&d)).unwrap();
        assert!(close(r.margin_mm, 3.0));
        assert!(close(r.gap_x_mm, 1.0));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod nest_choice_tests {
    use super::{
        CreateLaserNestReq, NestChoiceReq, ResolvedNest, ValueSource, resolve_nest_choices,
    };

    fn org(set: impl FnOnce(&mut pdm_core::NestDefaults)) -> pdm_core::NestDefaults {
        let mut d = pdm_core::NestDefaults::default();
        set(&mut d);
        d
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// A request in mm that sends nothing but the unit.
    fn bare() -> NestChoiceReq {
        NestChoiceReq {
            unit_factor: 1.0,
            ..Default::default()
        }
    }

    /// A request in mm with a sheet size and nothing else.
    fn sized(width: f64, height: f64) -> NestChoiceReq {
        NestChoiceReq {
            stock_width: Some(width),
            stock_height: Some(height),
            ..bare()
        }
    }

    /// The ten sources in the order of the `sources` object.
    fn sources(n: &ResolvedNest) -> Vec<ValueSource> {
        vec![
            n.spacing.margin_from,
            n.spacing.spacing_x_from,
            n.spacing.spacing_y_from,
            n.sheet_width_from,
            n.sheet_height_from,
            n.grain_from,
            n.corner_from,
            n.guillotine_from,
            n.labels_from,
            n.part_unit_from,
        ]
    }

    #[test]
    fn request_values_win_over_org_values() {
        let d = org(|d| {
            d.units = Some("in".into());
            d.width = Some(96.0);
            d.length = Some(48.0);
            d.margin = Some(8.0);
            d.spacing_x = Some(6.0);
            d.spacing_y = Some(7.0);
            d.grain_direction = Some("along_width".into());
            d.nesting_corner = Some("upper_right".into());
            d.guillotine = Some(true);
            d.add_part_labels = Some(true);
            d.part_unit = Some("in".into());
        });
        let r = NestChoiceReq {
            margin: Some(3.0),
            spacing_x: Some(1.0),
            spacing_y: Some(2.0),
            grain: Some("any".into()),
            corner: Some("lower_right".into()),
            guillotine: Some(false),
            add_part_labels: Some(false),
            part_unit: Some("mm".into()),
            ..sized(300.0, 200.0)
        };
        let n = resolve_nest_choices(&r, Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 300.0));
        assert!(close(n.stock_height_mm, 200.0));
        assert!(close(n.spacing.margin_mm, 3.0));
        assert!(close(n.spacing.gap_x_mm, 1.0));
        assert!(close(n.spacing.gap_y_mm, 2.0));
        assert_eq!(n.grain, "any");
        assert_eq!(n.corner, "lower_right");
        assert!(!n.guillotine);
        assert!(!n.add_part_labels);
        assert_eq!(n.part_unit, "mm");
        assert_eq!(sources(&n), vec![ValueSource::Request; 10]);
    }

    #[test]
    fn guillotine_false_in_request_wins_over_org_true() {
        let d = org(|d| d.guillotine = Some(true));
        let r = NestChoiceReq {
            guillotine: Some(false),
            ..sized(600.0, 400.0)
        };
        let n = resolve_nest_choices(&r, Some(&d)).unwrap();
        assert!(!n.guillotine);
        assert_eq!(n.guillotine_from, ValueSource::Request);

        let n = resolve_nest_choices(&sized(600.0, 400.0), Some(&d)).unwrap();
        assert!(n.guillotine);
        assert_eq!(n.guillotine_from, ValueSource::OrgNestDefaults);
    }

    #[test]
    fn org_defaults_apply_when_request_leaves_choices_out() {
        let d = org(|d| {
            d.units = Some("mm".into());
            d.width = Some(1200.0);
            d.length = Some(600.0);
            d.margin = Some(4.0);
            d.spacing_x = Some(1.5);
            d.spacing_y = Some(2.5);
            d.grain_direction = Some("along_width".into());
            d.nesting_corner = Some("upper_left".into());
            d.guillotine = Some(true);
            d.add_part_labels = Some(true);
            d.part_unit = Some("in".into());
        });
        let n = resolve_nest_choices(&bare(), Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 1200.0));
        assert!(close(n.stock_height_mm, 600.0));
        assert!(close(n.spacing.margin_mm, 4.0));
        assert!(close(n.spacing.gap_x_mm, 1.5));
        assert!(close(n.spacing.gap_y_mm, 2.5));
        assert_eq!(n.grain, "along_width");
        assert_eq!(n.corner, "upper_left");
        assert!(n.guillotine);
        assert!(n.add_part_labels);
        assert_eq!(n.part_unit, "in");
        assert_eq!(sources(&n), vec![ValueSource::OrgNestDefaults; 10]);
    }

    #[test]
    fn server_defaults_apply_when_request_and_org_leave_choices_out() {
        let n = resolve_nest_choices(&sized(600.0, 400.0), None).unwrap();
        assert!(close(n.spacing.margin_mm, 10.0));
        assert!(close(n.spacing.gap_x_mm, 5.0));
        assert!(close(n.spacing.gap_y_mm, 5.0));
        assert_eq!(n.grain, "along_length");
        assert_eq!(n.corner, "lower_left");
        assert!(!n.guillotine);
        assert!(!n.add_part_labels);
        assert_eq!(n.part_unit, "mm");
        // The sheet size came from the request. The other values fell back.
        assert_eq!(
            sources(&n),
            vec![
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
                ValueSource::Request,
                ValueSource::Request,
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
                ValueSource::ServerDefault,
            ]
        );
    }

    #[test]
    fn blank_org_text_counts_as_unset() {
        let d = org(|d| {
            d.grain_direction = Some("  ".into());
            d.nesting_corner = Some(String::new());
            d.part_unit = Some(" ".into());
        });
        let n = resolve_nest_choices(&sized(600.0, 400.0), Some(&d)).unwrap();
        assert_eq!(n.grain, "along_length");
        assert_eq!(n.corner, "lower_left");
        assert_eq!(n.part_unit, "mm");
        assert_eq!(n.grain_from, ValueSource::ServerDefault);
        assert_eq!(n.corner_from, ValueSource::ServerDefault);
        assert_eq!(n.part_unit_from, ValueSource::ServerDefault);
    }

    #[test]
    fn unknown_request_text_keeps_request_source() {
        let r = NestChoiceReq {
            grain: Some("sideways".into()),
            ..sized(600.0, 400.0)
        };
        let n = resolve_nest_choices(&r, None).unwrap();
        assert_eq!(n.grain, "along_length");
        assert_eq!(n.grain_from, ValueSource::Request);
    }

    #[test]
    fn org_sheet_size_in_inches_is_scaled() {
        let d = org(|d| {
            d.units = Some("in".into());
            d.width = Some(96.0);
            d.length = Some(48.0);
        });
        let n = resolve_nest_choices(&bare(), Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 2438.4));
        assert!(close(n.stock_height_mm, 1219.2));
        assert_eq!(n.sheet_width_from, ValueSource::OrgNestDefaults);
        assert_eq!(n.sheet_height_from, ValueSource::OrgNestDefaults);

        // The request's own lengths still use the request's units.
        let n = resolve_nest_choices(&sized(100.0, 50.0), Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 100.0));
        assert!(close(n.stock_height_mm, 50.0));
    }

    #[test]
    fn first_sheet_fills_missing_stock_size() {
        let d = org(|d| {
            d.width = Some(1000.0);
            d.length = Some(500.0);
        });
        let r = NestChoiceReq {
            unit_factor: 25.4,
            first_sheet: Some((48.0, 96.0)),
            ..Default::default()
        };
        let n = resolve_nest_choices(&r, Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 1219.2));
        assert!(close(n.stock_height_mm, 2438.4));
        assert_eq!(n.sheet_width_from, ValueSource::Request);
        assert_eq!(n.sheet_height_from, ValueSource::Request);

        // A stock width from the request still wins over the first sheet.
        let r = NestChoiceReq {
            stock_width: Some(20.0),
            ..r
        };
        let n = resolve_nest_choices(&r, Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 508.0));
    }

    #[test]
    fn missing_sheet_size_without_org_size_is_refused() {
        let msg = resolve_nest_choices(&bare(), None).unwrap_err();
        assert!(msg.contains("no sheet width"), "message: {msg}");
        assert!(msg.contains("stock_width_mm"), "message: {msg}");
        assert!(msg.contains("Settings"), "message: {msg}");

        let r = NestChoiceReq {
            stock_width: Some(600.0),
            ..bare()
        };
        let msg = resolve_nest_choices(&r, None).unwrap_err();
        assert!(msg.contains("no sheet height"), "message: {msg}");
        assert!(msg.contains("stock_height_mm"), "message: {msg}");
        assert!(msg.contains("length"), "message: {msg}");
    }

    #[test]
    fn org_sheet_size_must_be_finite_and_above_zero() {
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            let d = org(|d| d.width = Some(bad));
            let msg = resolve_nest_choices(&bare(), Some(&d)).unwrap_err();
            assert!(msg.contains("have width"), "message: {msg}");
            assert!(msg.contains("fix it in Settings"), "message: {msg}");

            // The request sends the width, so only the height uses the org.
            let d = org(|d| d.length = Some(bad));
            let r = NestChoiceReq {
                stock_width: Some(600.0),
                ..bare()
            };
            let msg = resolve_nest_choices(&r, Some(&d)).unwrap_err();
            assert!(msg.contains("have length"), "message: {msg}");
            assert!(msg.contains("fix it in Settings"), "message: {msg}");
        }
    }

    #[test]
    fn unused_org_sheet_size_is_not_checked() {
        let d = org(|d| {
            d.width = Some(-5.0);
            d.length = Some(f64::NAN);
        });
        let n = resolve_nest_choices(&sized(600.0, 400.0), Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 600.0));
        assert!(close(n.stock_height_mm, 400.0));

        // With `sheets` sent, the org's sizes are not used at all.
        let r = NestChoiceReq {
            first_sheet: Some((600.0, 400.0)),
            ..bare()
        };
        let n = resolve_nest_choices(&r, Some(&d)).unwrap();
        assert!(close(n.stock_width_mm, 600.0));
        assert!(close(n.stock_height_mm, 400.0));
    }

    #[test]
    fn sources_json_has_the_ten_keys() {
        let n = resolve_nest_choices(&sized(600.0, 400.0), None).unwrap();
        let j = n.sources_json();
        let obj = j.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "corner",
                "grain",
                "guillotine",
                "labels",
                "margin",
                "part_unit",
                "sheet_height",
                "sheet_width",
                "spacing_x",
                "spacing_y",
            ]
        );
        assert_eq!(j["sheet_width"], "request");
        assert_eq!(j["margin"], "server default");
    }

    #[test]
    fn absent_choices_stay_none_in_the_request() {
        let req: CreateLaserNestReq = serde_json::from_str(r#"{"name":"n"}"#).unwrap();
        assert!(req.stock_width_mm.is_none());
        assert!(req.stock_height_mm.is_none());
        assert!(req.guillotine.is_none());
        assert!(req.add_part_labels.is_none());

        let req: CreateLaserNestReq =
            serde_json::from_str(r#"{"name":"n","guillotine":false,"add_part_labels":true}"#)
                .unwrap();
        assert_eq!(req.guillotine, Some(false));
        assert_eq!(req.add_part_labels, Some(true));
    }
}

/// The nest-level default part source unit (a concrete "mm"/"in"). Files that
/// declare `$INSUNITS` are still honoured first; this only applies to
/// unit-less files. Defaults to mm.
fn default_part_unit_of(v: &Option<String>) -> String {
    match v
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("in") | Some("inch") | Some("inches") | Some("imperial") => "in".into(),
        _ => "mm".into(),
    }
}

/// Resolve the exact flat-pattern DXF + metadata for a requested nest part.
pub(crate) async fn resolve_part_source(
    state: &AppState,
    org: Uuid,
    req: &NestPartReq,
) -> Result<PartSource, AppError> {
    let item = pdm_db::get_item(&state.pool, req.item_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {}", req.item_id))))?;
    let spec = pdm_db::get_item_sheet_metal(&state.pool, org, req.item_id).await?;

    // Router parts follow the head by default even while its DXF is pending.
    let selected_version = match req.file_version_id {
        None if pdm_db::is_onshape_router_part(&state.pool, org, req.item_id).await? => {
            let file = pdm_db::get_file(&state.pool, req.item_id)
                .await?
                .ok_or_else(|| AppError(PdmError::Validation("item has no file".into())))?;
            let head = pdm_db::get_head_version(&state.pool, file.id)
                .await?
                .ok_or_else(|| AppError(PdmError::Validation("item has no version".into())))?;
            Some(head.id)
        }
        explicit => explicit,
    };
    // An explicit version, the newest artifact, or the legacy pointer.
    let (version_id, dxf_sha, dxf_size, unit, artifact_id): (
        Uuid,
        String,
        i64,
        String,
        Option<Uuid>,
    ) = if let Some(v) = selected_version {
        // The version must be one of this item's (and so this organization's).
        let source = pdm_db::version_source(&state.pool, org, v)
            .await?
            .filter(|source| source.item_id == req.item_id)
            .ok_or_else(|| AppError(PdmError::NotFound(format!("version {v}"))))?;
        // Prefer a revision-bound artifact for this version.
        if let Some(art) =
            pdm_db::latest_flat_pattern_artifact(&state.pool, org, req.item_id, v).await?
        {
            (v, art.sha256, art.size_bytes, art.unit, Some(art.id))
        } else if is_dxf_filename(&source.filename) {
            // The version itself is a DXF.
            let version = pdm_db::get_version(&state.pool, v)
                .await?
                .ok_or_else(|| AppError(PdmError::NotFound(format!("version {v}"))))?;
            let blob = pdm_db::get_blob_by_id(&state.pool, version.blob_id)
                .await?
                .ok_or_else(|| AppError(PdmError::Validation("version has no blob".into())))?;
            (
                v,
                blob.sha256,
                blob.size_bytes,
                req.unit.clone().unwrap_or_else(|| "unknown".into()),
                None,
            )
        } else {
            return Err(AppError(PdmError::Validation(
                "the selected version has no flat-pattern DXF".into(),
            )));
        }
    } else if let Some(art) = pdm_db::list_flat_pattern_artifacts(&state.pool, org, req.item_id)
        .await?
        .into_iter()
        .next()
    {
        (
            art.file_version_id,
            art.sha256,
            art.size_bytes,
            art.unit,
            Some(art.id),
        )
    } else if let Some(sha) = spec.as_ref().and_then(|s| s.flat_pattern_sha.clone()) {
        let file = pdm_db::get_file(&state.pool, req.item_id)
            .await?
            .ok_or_else(|| AppError(PdmError::Validation("item has no file".into())))?;
        let head = pdm_db::get_head_version(&state.pool, file.id)
            .await?
            .ok_or_else(|| AppError(PdmError::Validation("item has no version".into())))?;
        // POST /sheet-metal takes this sha from the client: only this organization's blobs.
        let size = pdm_db::get_blob_by_sha(&state.pool, org, &sha)
            .await?
            .map(|b| b.size_bytes)
            .ok_or_else(|| {
                AppError(PdmError::Validation(
                    "the flat-pattern DXF is not in this organization".into(),
                ))
            })?;
        (head.id, sha, size, "unknown".into(), None)
    } else if let Some(head) = head_dxf_version(&state.pool, org, req.item_id).await? {
        // The item's head version is itself a DXF flat pattern.
        let blob = pdm_db::get_blob_by_id(&state.pool, head.blob_id)
            .await?
            .ok_or_else(|| AppError(PdmError::Validation("version has no blob".into())))?;
        (
            head.id,
            blob.sha256,
            blob.size_bytes,
            req.unit.clone().unwrap_or_else(|| "unknown".into()),
            None,
        )
    } else {
        return Err(AppError(PdmError::Validation(
            "no flat-pattern DXF for this part; generate or attach one first".into(),
        )));
    };

    let version = pdm_db::get_version(&state.pool, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("version".into())))?;
    let revision_label = format!("V{}-R{}", version.version, version.revision);

    Ok(PartSource {
        item_id: req.item_id,
        file_version_id: version_id,
        artifact_id,
        dxf_sha,
        dxf_size,
        part_number: item.part_number,
        revision_label,
        layer_cut: req
            .layer_cut
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| pdm_nesting::part::LAYER_CUT_AUTO.to_string()),
        layers_mark: req.layers_mark.clone().unwrap_or_default(),
        layer_roles: validate_layer_roles(&req.layer_roles)?,
        unit: req.unit.clone().unwrap_or(unit),
        mirror: req.mirror,
        allow_mirror: req.allow_mirror,
        part_grain: grain_value(req.grain.as_deref()),
        step_angle: req.step_angle,
        priority: req.priority,
        label: req.label.clone().unwrap_or_default(),
        use_bounding_box: req.use_bounding_box,
        common_edge: req.common_edge,
        min_qty: req.min_qty,
        filler_qty: req.filler_qty.max(0),
        material: spec.as_ref().and_then(|s| s.material.clone()),
        thickness_mm: spec.as_ref().and_then(|s| s.thickness_mm),
    })
}

/// Normalise a part line's layer-role plan: reject unknown roles, blind
/// entries without a positive depth (mm), and layers named more than once.
/// An absent plan comes back empty (the worker keeps the legacy behaviour).
fn validate_layer_roles(
    roles: &Option<Vec<pdm_core::NestLayerRole>>,
) -> Result<Vec<pdm_core::NestLayerRole>, AppError> {
    let Some(roles) = roles else {
        return Ok(Vec::new());
    };
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in roles {
        if r.layer.trim().is_empty() {
            return Err(AppError(PdmError::Validation(
                "a layer role needs a layer name".into(),
            )));
        }
        let key = r.layer.trim().to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            return Err(AppError(PdmError::Validation(format!(
                "layer {} appears more than once in the layer roles",
                key
            ))));
        }
        if !r.is_valid() {
            return Err(AppError(PdmError::Validation(format!(
                "layer {}: the role must be cut, blind, mark or ignore, and a blind layer \
                 needs a positive depth in mm",
                r.layer
            ))));
        }
    }
    Ok(roles
        .iter()
        .map(|r| pdm_core::NestLayerRole {
            layer: r.layer.trim().to_string(),
            ..r.clone()
        })
        .collect())
}

/// Normalise a part grain direction to the stored canonical form (default
/// "any": no preference).
fn grain_value(v: Option<&str>) -> String {
    match v.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("along_width") | Some("across") | Some("width") => "along_width".into(),
        Some("along_length") | Some("length") => "along_length".into(),
        _ => "any".into(),
    }
}

/// Normalise the sheet grain direction (default "along_length").
fn sheet_grain_value(v: &Option<String>) -> String {
    match v
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("along_width") | Some("across") | Some("width") => "along_width".into(),
        Some("any") => "any".into(),
        _ => "along_length".into(),
    }
}

/// Normalise the nesting corner (default "lower_left").
fn corner_value(v: &Option<String>) -> String {
    match v
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("lower_right") | Some("bottom_right") => "lower_right".into(),
        Some("upper_left") | Some("top_left") => "upper_left".into(),
        Some("upper_right") | Some("top_right") => "upper_right".into(),
        _ => "lower_left".into(),
    }
}

/// The item's head version, if its file is a DXF flat pattern.
async fn head_dxf_version(
    pool: &sqlx::PgPool,
    _org: Uuid,
    item_id: Uuid,
) -> Result<Option<pdm_core::FileVersion>, AppError> {
    let file = match pdm_db::get_file(pool, item_id).await? {
        Some(f) => f,
        None => return Ok(None),
    };
    if !is_dxf_filename(&file.filename) {
        return Ok(None);
    }
    pdm_db::get_head_version(pool, file.id)
        .await
        .map_err(AppError)
}

/// One nest part for the rebuilt-design lookup: item, source version, DXF sha, part number.
type RebuiltPartLine = (Uuid, Uuid, String, String);

/// The rebuilt-design texts by (item, version, DXF sha). See `pdm_db::flat_pattern_rebuilt_texts`.
type RebuiltTexts = std::collections::HashMap<(Uuid, Uuid, String), (Vec<String>, Vec<String>)>;

/// The texts of one nest part: (all of SolidCraft's texts, the texts about a changed body).
/// Both lists are empty when SolidCraft rebuilt nothing for this flat pattern.
fn rebuilt_texts_of(
    texts: &RebuiltTexts,
    item_id: Uuid,
    version_id: Uuid,
    dxf_sha: &str,
) -> (Vec<String>, Vec<String>) {
    texts
        .get(&(item_id, version_id, dxf_sha.to_string()))
        .cloned()
        .unwrap_or_default()
}

/// Read the rebuilt-design texts for the nest part lines of one request.
async fn rebuilt_texts_for_lines(
    state: &AppState,
    org: Uuid,
    lines: &[RebuiltPartLine],
) -> Result<RebuiltTexts, PdmError> {
    let keys: Vec<(Uuid, Uuid, String)> = lines
        .iter()
        .map(|(item_id, version_id, sha, _)| (*item_id, *version_id, sha.clone()))
        .collect();
    pdm_db::flat_pattern_rebuilt_texts(&state.pool, org, &keys).await
}

/// The parts of a nest that SolidCraft rebuilt with a changed body: one entry per (item,
/// version), in part order. A part whose texts are about a sketch only is left out.
fn rebuilt_nest_parts_of(
    texts: &RebuiltTexts,
    lines: &[RebuiltPartLine],
) -> Vec<pdm_core::RebuiltNestPart> {
    let mut out: Vec<pdm_core::RebuiltNestPart> = Vec::new();
    for (item_id, version_id, sha, part_number) in lines {
        if out
            .iter()
            .any(|p| p.item_id == *item_id && p.file_version_id == *version_id)
        {
            continue;
        }
        let (rebuilt_differently, rebuilt_bodies) =
            rebuilt_texts_of(texts, *item_id, *version_id, sha);
        if rebuilt_bodies.is_empty() {
            continue;
        }
        out.push(pdm_core::RebuiltNestPart {
            item_id: *item_id,
            file_version_id: *version_id,
            part_number: part_number.clone(),
            rebuilt_differently,
            rebuilt_bodies,
        });
    }
    out
}

/// Preflight: resolve every part and report structured readiness without creating
/// the run.
pub async fn validate_laser_nest(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateLaserNestReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    require_ordinary_part(&body.parts)?;
    let mut problems: Vec<serde_json::Value> = Vec::new();
    let mut parts = Vec::new();
    for p in &body.parts {
        match resolve_part_source(&state, org, p).await {
            Ok(src) => parts.push(src),
            Err(e) => problems.push(serde_json::json!({
                "item_id": p.item_id,
                "problem": e.0.to_string(),
            })),
        }
    }
    // Mixed-material / thickness check.
    let materials: Vec<&Option<String>> = parts.iter().map(|p| &p.material).collect();
    let thickness: Vec<Option<f64>> = parts.iter().map(|p| p.thickness_mm).collect();
    let material_ok = materials
        .windows(2)
        .all(|w| w[0].as_deref() == w[1].as_deref());
    let thickness_ok = thickness.windows(2).all(|w| w[0] == w[1]);
    // The same rule as the create: the nest's thickness is the entered one, else its first part's.
    if body.thickness_mm.is_none() && parts.first().is_some_and(|p| p.thickness_mm.is_none()) {
        for p in &parts {
            if pdm_db::is_onshape_router_part(&state.pool, org, p.item_id).await? {
                problems.push(serde_json::json!({
                    "item_id": p.item_id,
                    "problem": "a router nest needs a sheet thickness: enter the thickness, or set it on the part's sheet-metal spec",
                }));
                break;
            }
        }
    }
    // SolidCraft rebuilt the design of some parts with another body shape. The PDM warns
    // about them and does not refuse the nest, so `ok` and `problems` do not change.
    let lines: Vec<RebuiltPartLine> = parts
        .iter()
        .map(|p| {
            (
                p.item_id,
                p.file_version_id,
                p.dxf_sha.clone(),
                p.part_number.clone(),
            )
        })
        .collect();
    let rebuilt = rebuilt_texts_for_lines(&state, org, &lines).await?;
    Ok(serde_json::json!({
        "ok": problems.is_empty() && material_ok && thickness_ok,
        "problems": problems,
        "mixed_material": !material_ok,
        "mixed_thickness": !thickness_ok,
        "material": body.material.clone().or_else(|| parts.first().and_then(|p| p.material.clone())),
        "thickness_mm": body.thickness_mm.or_else(|| parts.first().and_then(|p| p.thickness_mm)),
        "parts": parts.iter().zip(body.parts.iter()).map(|(p, req)| {
            let (rebuilt_differently, rebuilt_bodies) =
                rebuilt_texts_of(&rebuilt, p.item_id, p.file_version_id, &p.dxf_sha);
            serde_json::json!({
                "item_id": p.item_id,
                "part_number": p.part_number,
                "revision": p.revision_label,
                "file_version_id": p.file_version_id,
                "dxf_sha": p.dxf_sha,
                "quantity": req.quantity,
                "filler": req.filler,
                "unit": p.unit,
                "rebuilt_differently": rebuilt_differently,
                "rebuilt_bodies": rebuilt_bodies,
            })
        }).collect::<Vec<_>>(),
        "rebuilt_parts": rebuilt_nest_parts_of(&rebuilt, &lines),
    })
    .into())
}

pub async fn create_laser_nest(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateLaserNestReq>,
) -> Result<Response, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_ordinary_part(&body.parts)?;
    // Interpret the dimensional inputs in the user's chosen unit; store mm.
    let um = stock_unit_factor(&body.units);
    let org_defaults = pdm_db::get_org_nest_defaults(&state.pool, org).await?;
    let origin_x = body.origin_x_mm.map(|v| v * um).unwrap_or(0.0);
    let origin_y = body.origin_y_mm.map(|v| v * um).unwrap_or(0.0);
    let sheet_sheet_distance = body.sheet_sheet_distance_mm.map(|v| v * um).unwrap_or(0.0);
    let fill_direction = body.fill_direction.clone().unwrap_or_else(|| "auto".into());
    // Sheet-size definitions (mm). Empty = the legacy single stock size.
    let sheet_defs: Vec<pdm_core::SheetDef> = if body.sheets.is_empty() {
        vec![]
    } else {
        for s in &body.sheets {
            if s.width_mm <= 0.0 || s.length_mm <= 0.0 {
                return Err(AppError(PdmError::BadRequest(
                    "each sheet definition needs positive width and length".into(),
                )));
            }
            if let Some(q) = s.quantity
                && q < 1
            {
                return Err(AppError(PdmError::BadRequest(
                    "sheet quantity must be at least 1 (or omitted for 'as many as needed')".into(),
                )));
            }
        }
        body.sheets
            .iter()
            .map(|s| pdm_core::SheetDef {
                width_mm: s.width_mm * um,
                length_mm: s.length_mm * um,
                quantity: s.quantity,
            })
            .collect()
    };
    // Each choice the request leaves out comes from the org's nest defaults,
    // then from the server default. A sheet size with no source is refused.
    let choices = NestChoiceReq {
        unit_factor: um,
        stock_width: body.stock_width_mm,
        stock_height: body.stock_height_mm,
        first_sheet: body.sheets.first().map(|s| (s.width_mm, s.length_mm)),
        margin: body.edge_margin_mm,
        spacing_x: body.spacing_x_mm,
        spacing_y: body.spacing_y_mm,
        part_gap: body.part_gap_mm,
        grain: body.grain_direction.clone(),
        corner: body.nesting_corner.clone(),
        guillotine: body.guillotine,
        add_part_labels: body.add_part_labels,
        part_unit: body.default_part_unit.clone(),
    };
    let resolved_nest = resolve_nest_choices(&choices, org_defaults.as_ref())
        .map_err(|msg| AppError(PdmError::Validation(msg)))?;
    let spacing = resolved_nest.spacing;
    let sources = resolved_nest.sources_json();
    let mut resolved: Vec<PartSource> = Vec::new();
    for p in &body.parts {
        resolved.push(resolve_part_source(&state, org, p).await?);
    }
    // Mixed material/thickness within one run is rejected unless the user
    // confirmed to nest the different parts together anyway (mixed_ok).
    if !body.mixed_ok {
        for w in resolved.windows(2) {
            if w[0].material != w[1].material {
                return Err(AppError(PdmError::Validation(
                    "all parts in a nest must share the same material (use separate runs)".into(),
                )));
            }
            if w[0].thickness_mm != w[1].thickness_mm {
                return Err(AppError(PdmError::Validation(
                    "all parts in a nest must share the same thickness (use separate runs)".into(),
                )));
            }
        }
    }
    // SolidCraft rebuilt the design of some parts with another body shape. The PDM warns
    // about them and does not refuse the nest. The read runs before the nest is written.
    let lines: Vec<RebuiltPartLine> = resolved
        .iter()
        .map(|p| {
            (
                p.item_id,
                p.file_version_id,
                p.dxf_sha.clone(),
                p.part_number.clone(),
            )
        })
        .collect();
    let rebuilt = rebuilt_texts_for_lines(&state, org, &lines).await?;
    let rebuilt_parts = rebuilt_nest_parts_of(&rebuilt, &lines);
    let material = body
        .material
        .clone()
        .or_else(|| resolved.first().and_then(|p| p.material.clone()));
    let thickness = body
        .thickness_mm
        .or_else(|| resolved.first().and_then(|p| p.thickness_mm));
    if thickness.is_none() {
        for p in &resolved {
            if pdm_db::is_onshape_router_part(&state.pool, org, p.item_id).await? {
                return Err(AppError(PdmError::Validation(
                    "a router nest needs a sheet thickness: enter the thickness, or set it on the part's sheet-metal spec".into(),
                )));
            }
        }
    }

    let params = pdm_db::LaserNestParams {
        name: body.name,
        project_id: body.project_id,
        machine_id: body.machine_id,
        material,
        thickness_mm: thickness,
        stock_width_mm: resolved_nest.stock_width_mm,
        stock_height_mm: resolved_nest.stock_height_mm,
        edge_margin_mm: spacing.margin_mm,
        part_gap_mm: spacing.part_gap_mm,
        spacing_x_mm: spacing.gap_x_mm,
        spacing_y_mm: spacing.gap_y_mm,
        grain_direction: resolved_nest.grain,
        nesting_corner: resolved_nest.corner,
        origin_x_mm: origin_x,
        origin_y_mm: origin_y,
        sheet_sheet_distance_mm: sheet_sheet_distance,
        guillotine: resolved_nest.guillotine,
        add_part_labels: resolved_nest.add_part_labels,
        fill_direction,
        auto_sheet_origins: body.auto_sheet_origins,
        fill_all_sheets: body.fill_all_sheets,
        optimized_pairs: body.optimized_pairs,
        nest_in_cutouts: body.nest_in_cutouts,
        sheet_defs,
        chord_tol_mm: pdm_nesting::part::DEFAULT_CHORD_TOL,
        join_tol_mm: pdm_nesting::part::DEFAULT_JOIN_TOL,
        default_part_unit: resolved_nest.part_unit,
        // Empty = derive rotations from the grain settings.
        allowed_rotations: body.allowed_rotations.clone().unwrap_or_default(),
        time_budget_sec: 600,
        attempt_limit_sec: 60,
        max_sheets: 16,
        seed: body.seed,
        solver_version: Some("sparrow 0.3.0 / jagua-rs 2.0.0".into()),
        engine_build: Some("pinned sparrow b8ef033".into()),
        created_by: Some(user.id),
        parent_nest_id: None,
    };
    let part_inputs: Vec<pdm_db::LaserNestPartInput> = resolved
        .iter()
        .zip(body.parts.iter())
        .enumerate()
        .map(|(ordinal, (src, req))| pdm_db::LaserNestPartInput {
            item_id: src.item_id,
            file_version_id: src.file_version_id,
            artifact_id: src.artifact_id,
            dxf_sha: src.dxf_sha.clone(),
            dxf_size: src.dxf_size,
            part_number: src.part_number.clone(),
            revision_label: Some(src.revision_label.clone()),
            quantity: req.quantity.max(1),
            layer_cut: src.layer_cut.clone(),
            layers_mark: src.layers_mark.clone(),
            layer_roles: if src.layer_roles.is_empty() {
                None
            } else {
                Some(src.layer_roles.clone())
            },
            unit: src.unit.clone(),
            mirror: src.mirror,
            allow_mirror: src.allow_mirror,
            part_grain: src.part_grain.clone(),
            step_angle: src.step_angle,
            priority: src.priority,
            label: src.label.clone(),
            use_bounding_box: src.use_bounding_box,
            common_edge: src.common_edge,
            min_qty: src.min_qty,
            filler_qty: src.filler_qty,
            filler: req.filler,
            ordinal: ordinal as i32,
        })
        .collect();

    let (nest, job) =
        pdm_db::create_laser_nest_run(&state.pool, org, &params, &part_inputs).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "laser_nest.create",
        "laser_nest",
        None,
        Some(serde_json::json!(nest.id)),
    )
    .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "nest": nest,
            "job": job,
            "sources": sources,
            "rebuilt_parts": rebuilt_parts,
        })),
    )
        .into_response())
}

pub async fn list_laser_nests(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ListLaserNestsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let nests =
        pdm_db::list_laser_nests(&state.pool, org, q.project_id, q.limit.unwrap_or(50)).await?;
    // Each nest carries its rebuilt parts. SolidCraft rebuilt their designs with another body
    // shape. The PDM warns and does not refuse.
    let ids: Vec<Uuid> = nests.iter().map(|n| n.id).collect();
    let mut rebuilt = pdm_db::laser_nest_rebuilt_parts(&state.pool, org, &ids).await?;
    let mut rows = Vec::with_capacity(nests.len());
    for nest in &nests {
        let mut row =
            serde_json::to_value(nest).map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
        row["rebuilt_parts"] = serde_json::json!(rebuilt.remove(&nest.id).unwrap_or_default());
        rows.push(row);
    }
    Ok(serde_json::json!({ "nests": rows }).into())
}

pub async fn get_laser_nest(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let detail = pdm_db::get_laser_nest_detail(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    let mut out =
        serde_json::to_value(&detail).map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    // The mounting holes the run placed on each sheet, from the run's manifest (nests from
    // before it kept none have none). A manifest that cannot be read leaves the detail
    // without them: the sheet DXFs and the pull are unaffected.
    if let Some(sha) = &detail.nest.manifest_sha
        && let Ok(Some(blob)) = pdm_db::get_blob_by_sha(&state.pool, org, sha).await
        && let Ok(data) = state.store.get_by_sha(&blob.sha256).await
        && let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(&data)
        && let (Some(msheets), Some(sheets)) =
            (manifest["sheets"].as_array(), out["sheets"].as_array_mut())
    {
        for sheet in sheets.iter_mut() {
            let index = sheet["sheet_index"].as_i64().unwrap_or(-1);
            let mount = msheets
                .iter()
                .find(|m| m["sheet_index"].as_i64() == Some(index))
                .and_then(|m| (!m["mounts"].is_null()).then(|| m["mounts"].clone()));
            if let Some(mount) = mount {
                sheet["mounts"] = mount;
            }
        }
    }
    // SolidCraft rebuilt the design of some parts with another body shape. The PDM warns
    // about them and does not refuse. Each part entry carries its own texts.
    let lines: Vec<RebuiltPartLine> = detail
        .parts
        .iter()
        .map(|p| {
            (
                p.item_id,
                p.file_version_id,
                p.dxf_sha.clone(),
                p.part_number.clone(),
            )
        })
        .collect();
    let rebuilt = rebuilt_texts_for_lines(&state, org, &lines).await?;
    if let Some(parts) = out["parts"].as_array_mut() {
        for (entry, p) in parts.iter_mut().zip(detail.parts.iter()) {
            let (rebuilt_differently, rebuilt_bodies) =
                rebuilt_texts_of(&rebuilt, p.item_id, p.file_version_id, &p.dxf_sha);
            entry["rebuilt_differently"] = serde_json::json!(rebuilt_differently);
            entry["rebuilt_bodies"] = serde_json::json!(rebuilt_bodies);
        }
    }
    out["rebuilt_parts"] = serde_json::json!(rebuilt_nest_parts_of(&rebuilt, &lines));
    Ok(serde_json::json!({ "detail": out }).into())
}

/// POST /laser-nests/{id}/cancel — cancel a queued/running nest.
pub async fn cancel_laser_nest(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let nest = pdm_db::get_laser_nest(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    if !matches!(nest.status.as_str(), "queued" | "running") {
        return Err(AppError(PdmError::Conflict(format!(
            "nest is {}/can't be cancelled",
            nest.status
        ))));
    }
    let nest = pdm_db::set_laser_nest_status(&state.pool, org, id, "cancelled", None)
        .await?
        .ok_or_else(|| AppError(PdmError::Conflict("nest already terminal".into())))?;
    // Its queued run settles at once; its running run is ended by the worker's
    // watchdog, which kills the solver and settles the job (the nest row is
    // already cancelled, so the settle is a no-op for it).
    let nest_id = id.to_string();
    let _ = sqlx::query(
        "UPDATE jobs SET status = 'cancelled', cancel_requested = false, last_error = '',
                 progress = NULL, progress_note = 'Ended', updated_at = now()
          WHERE org_id = $1 AND kind = 'laser.nest' AND status = 'queued'
            AND payload->>'nest_id' = $2",
    )
    .bind(org)
    .bind(&nest_id)
    .execute(&state.pool)
    .await;
    let _ = sqlx::query(
        "UPDATE jobs SET cancel_requested = true, progress_note = 'Ending…', updated_at = now()
          WHERE org_id = $1 AND kind = 'laser.nest' AND status = 'running'
            AND payload->>'nest_id' = $2",
    )
    .bind(org)
    .bind(&nest_id)
    .execute(&state.pool)
    .await;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "laser_nest.cancel",
        "laser_nest",
        None,
        Some(serde_json::json!(id)),
    )
    .await?;
    Ok(serde_json::json!({ "nest": nest }).into())
}

/// POST /laser-nests/{id}/rerun — a new linked run from the same source parts.
pub async fn rerun_laser_nest(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let parent = pdm_db::get_laser_nest(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    let parts = pdm_db::list_laser_nest_parts(&state.pool, id, org).await?;
    let params = pdm_db::LaserNestParams {
        name: format!("{} (rerun)", parent.name),
        project_id: parent.project_id,
        machine_id: parent.machine_id,
        material: parent.material.clone(),
        thickness_mm: parent.thickness_mm,
        stock_width_mm: parent.stock_width_mm,
        stock_height_mm: parent.stock_height_mm,
        edge_margin_mm: parent.edge_margin_mm,
        part_gap_mm: parent.part_gap_mm,
        spacing_x_mm: parent.spacing_x_mm,
        spacing_y_mm: parent.spacing_y_mm,
        grain_direction: parent.grain_direction.clone(),
        nesting_corner: parent.nesting_corner.clone(),
        origin_x_mm: parent.origin_x_mm,
        origin_y_mm: parent.origin_y_mm,
        sheet_sheet_distance_mm: parent.sheet_sheet_distance_mm,
        guillotine: parent.guillotine,
        add_part_labels: parent.add_part_labels,
        fill_direction: parent.fill_direction.clone(),
        auto_sheet_origins: parent.auto_sheet_origins,
        fill_all_sheets: parent.fill_all_sheets,
        optimized_pairs: parent.optimized_pairs,
        nest_in_cutouts: parent.nest_in_cutouts,
        sheet_defs: parent.sheet_defs.0.clone(),
        chord_tol_mm: parent.chord_tol_mm,
        join_tol_mm: parent.join_tol_mm,
        default_part_unit: parent.default_part_unit.clone(),
        allowed_rotations: parent.allowed_rotations.0.clone(),
        time_budget_sec: parent.time_budget_sec,
        attempt_limit_sec: parent.attempt_limit_sec,
        max_sheets: parent.max_sheets,
        seed: None,
        solver_version: parent.solver_version.clone(),
        engine_build: parent.engine_build.clone(),
        created_by: Some(user.id),
        parent_nest_id: Some(parent.id),
    };
    let inputs: Vec<pdm_db::LaserNestPartInput> = parts
        .iter()
        .map(|p| pdm_db::LaserNestPartInput {
            item_id: p.item_id,
            file_version_id: p.file_version_id,
            artifact_id: p.artifact_id,
            dxf_sha: p.dxf_sha.clone(),
            dxf_size: p.dxf_size,
            part_number: p.part_number.clone(),
            revision_label: p.revision_label.clone(),
            quantity: p.quantity,
            layer_cut: p.layer_cut.clone(),
            layers_mark: p.layers_mark.0.clone(),
            layer_roles: p.layer_roles.as_ref().map(|j| j.0.clone()),
            unit: p.unit.clone(),
            mirror: p.mirror,
            allow_mirror: p.allow_mirror,
            part_grain: p.part_grain.clone(),
            step_angle: p.step_angle,
            priority: p.priority,
            label: p.label.clone(),
            use_bounding_box: p.use_bounding_box,
            common_edge: p.common_edge,
            min_qty: p.min_qty,
            filler_qty: p.filler_qty,
            filler: p.filler,
            ordinal: p.ordinal,
        })
        .collect();
    let (nest, job) = pdm_db::create_laser_nest_run(&state.pool, org, &params, &inputs).await?;
    // SolidCraft rebuilt the design of some parts with another body shape. The PDM warns
    // about them and does not refuse. The rerun exists already, so a failed read gives no
    // list and the detail still shows the parts.
    let rebuilt_parts = match pdm_db::laser_nest_rebuilt_parts(&state.pool, org, &[nest.id]).await {
        Ok(mut map) => map.remove(&nest.id).unwrap_or_default(),
        Err(e) => {
            tracing::warn!(nest = %nest.id, error = %e, "rerun: rebuilt parts not read");
            Vec::new()
        }
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "laser_nest.rerun",
        "laser_nest",
        None,
        Some(serde_json::json!(nest.id)),
    )
    .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "nest": nest,
            "job": job,
            "rebuilt_parts": rebuilt_parts,
        })),
    )
        .into_response())
}

/// GET /laser-nests/{id}/sheets/{index}/dxf — download one sheet's DXF.
pub async fn download_laser_nest_sheet_dxf(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, index)): Path<(Uuid, i32)>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let nest = pdm_db::get_laser_nest(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    let sheet = pdm_db::get_laser_nest_sheet(&state.pool, id, org, index)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("sheet".into())))?;
    let sha = sheet
        .dxf_sha
        .ok_or_else(|| AppError(PdmError::NotFound("sheet DXF not produced".into())))?;
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &sha)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("sheet DXF blob".into())))?;
    let (size, body) = crate::blob_download::stored_body(&state.store, &blob.sha256).await?;
    let safe: String = nest
        .name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | ' ') {
                '_'
            } else {
                c
            }
        })
        .collect();
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/dxf")
        .header("content-length", size.to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"{safe}-sheet{index}.dxf\""),
        )
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))
}

/// GET /laser-nests/{id}/sheets/{index}/preview — one sheet's SVG preview.
pub async fn download_laser_nest_sheet_preview(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, index)): Path<(Uuid, i32)>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    pdm_db::get_laser_nest(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    let sheet = pdm_db::get_laser_nest_sheet(&state.pool, id, org, index)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("sheet".into())))?;
    let sha = sheet
        .preview_sha
        .ok_or_else(|| AppError(PdmError::NotFound("sheet preview not produced".into())))?;
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &sha)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("preview blob".into())))?;
    let (size, body) = crate::blob_download::stored_body(&state.store, &blob.sha256).await?;
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "image/svg+xml")
        .header("content-length", size.to_string())
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))
}

/// GET /laser-nests/{id}/package — ZIP of every sheet's DXF + preview + manifest.
pub async fn download_laser_nest_package(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let nest = pdm_db::get_laser_nest(&state.pool, id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("laser nest".into())))?;
    if nest.status != "completed" {
        return Err(AppError(PdmError::Conflict(format!(
            "nest is {}/; only completed nests export",
            nest.status
        ))));
    }
    let sheets = pdm_db::list_laser_nest_sheets(&state.pool, id, org).await?;
    let safe: String = nest
        .name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | ' ') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut manifest_lines = vec![format!("{safe} laser nest — {} sheets", sheets.len())];
    for sheet in &sheets {
        if let Some(sha) = &sheet.dxf_sha {
            let blob = pdm_db::get_blob_by_sha(&state.pool, org, sha)
                .await?
                .ok_or_else(|| AppError(PdmError::NotFound("sheet DXF blob".into())))?;
            let data = state
                .store
                .get_by_sha(&blob.sha256)
                .await
                .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
            let name = format!("{safe}-sheet{}.dxf", sheet.sheet_index);
            zip.start_file(&name, zip::write::FileOptions::<()>::default())
                .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
            std::io::Write::write_all(&mut zip, &data)
                .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
            manifest_lines.push(format!(
                "{} ({} bytes) — {} placements",
                name,
                data.len(),
                sheet.placed_count
            ));
        }
        if let Some(sha) = &sheet.preview_sha {
            let blob = pdm_db::get_blob_by_sha(&state.pool, org, sha)
                .await?
                .ok_or_else(|| AppError(PdmError::NotFound("preview blob".into())))?;
            let data = state
                .store
                .get_by_sha(&blob.sha256)
                .await
                .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
            let name = format!("{safe}-sheet{}.svg", sheet.sheet_index);
            zip.start_file(&name, zip::write::FileOptions::<()>::default())
                .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
            std::io::Write::write_all(&mut zip, &data)
                .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
        }
    }
    // The run's full manifest (settings, parts with their item and version, every placement),
    // when the run recorded one; nests from before it was kept have none.
    if let Some(sha) = &nest.manifest_sha {
        let blob = pdm_db::get_blob_by_sha(&state.pool, org, sha)
            .await?
            .ok_or_else(|| AppError(PdmError::NotFound("nest manifest blob".into())))?;
        let data = state
            .store
            .get_by_sha(&blob.sha256)
            .await
            .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
        std::io::Write::write_all(&mut zip, &data)
            .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
        manifest_lines.push("manifest.json — settings, parts and placements".to_string());
    }
    let manifest = manifest_lines.join("\n");
    zip.start_file("MANIFEST.txt", zip::write::FileOptions::<()>::default())
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    std::io::Write::write_all(&mut zip, manifest.as_bytes())
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    let buf = zip
        .finish()
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?
        .into_inner();
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/zip")
        .header("content-length", buf.len().to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"{safe}-nest-{stamp}.zip\""),
        )
        .body(axum::body::Body::from(buf))
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))
}
