//! A bounded projection of the current UI. No session cache of tap coordinates.
use anyhow::{ensure, Context, Result};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Exact comparisons against the fields returned by snapshot. Combine fields
/// to narrow a match. Role names use ASCII case-insensitive comparison.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Filter {
    id: Option<String>,
    role: Option<String>,
    label: Option<String>,
    value: Option<String>,
    actionable: Option<bool>,
    focused: Option<bool>,
}

impl Filter {
    pub(crate) fn validate(&self) -> Result<()> {
        let fields = [&self.id, &self.role, &self.label, &self.value];
        if fields.iter().all(|v| v.is_none()) && self.actionable.is_none() && self.focused.is_none()
        {
            return Err(crate::tool_error::invalid(
                "supply at least one selector field",
            ));
        }
        // A clipped field ends in a synthetic ellipsis at position 193.
        // It must never be treated as an exact match.
        for field in fields.into_iter().flatten() {
            if field.is_empty() || field.chars().count() > 192 {
                return Err(crate::tool_error::invalid(
                    "selector text must contain 1–192 characters",
                ));
            }
        }
        Ok(())
    }

    fn matches(&self, row: &Value) -> bool {
        let exact = |field: &Option<String>, key: &str| {
            field
                .as_deref()
                .is_none_or(|s| row[key].as_str() == Some(s))
        };
        exact(&self.id, "id")
            && exact(&self.label, "label")
            && exact(&self.value, "value")
            && self.role.as_deref().is_none_or(|s| {
                row["role"]
                    .as_str()
                    .is_some_and(|r| r.eq_ignore_ascii_case(s))
            })
            && self
                .actionable
                .is_none_or(|a| a == (row["action"] == true && row["disabled"] != true))
            && self.focused.is_none_or(|f| f == (row["focused"] == true))
    }
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selector {
    #[serde(flatten)]
    filter: Filter,
    /// Require exactly one match. Defaults to true unless occurrence is given.
    strict: Option<bool>,
    /// Pick this zero-based match in screen order. Incompatible with strict=true.
    occurrence: Option<usize>,
}

impl Selector {
    pub(crate) fn validate(&self) -> Result<()> {
        self.filter.validate()?;
        if self.strict == Some(true) && self.occurrence.is_some() {
            return Err(crate::tool_error::invalid(
                "choose strict or occurrence, not both",
            ));
        }
        Ok(())
    }
    pub(crate) fn strict(&self) -> bool {
        self.strict.unwrap_or(self.occurrence.is_none())
    }
}

/// Wait for a matching visible row, for its absence or for its enabled state.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Expectation {
    Visible(Filter),
    Absent(Filter),
    Enabled(Filter),
    Disabled(Filter),
}

impl Expectation {
    pub(crate) fn filter(&self) -> &Filter {
        match self {
            Self::Visible(f) | Self::Absent(f) | Self::Enabled(f) | Self::Disabled(f) => f,
        }
    }
    pub(crate) fn satisfied(&self, observation: &Value) -> Result<bool> {
        let found = observation["matches"] != 0;
        if matches!(self, Self::Absent(_)) {
            ensure!(
                found || observation["truncated"] != true,
                "cannot confirm absence from a truncated UI tree"
            );
            Ok(!found)
        } else {
            Ok(found)
        }
    }
}

/// An internal probe reads exactly the same tree as the returned page. It
/// never uses coordinates from a cached page or treats pagination as absence.
#[derive(Clone)]
pub(crate) enum Probe {
    Tap(Selector),
    Expect(Expectation),
    Scroll(Filter),
}

impl Probe {
    fn matches(&self, row: &Value) -> bool {
        match self {
            Self::Tap(s) => s.filter.matches(row),
            Self::Scroll(filter) => filter.matches(row),
            Self::Expect(e) => {
                e.filter().matches(row)
                    && match e {
                        Expectation::Enabled(_) => row["disabled"] != true,
                        Expectation::Disabled(_) => row["disabled"] == true,
                        _ => true,
                    }
            }
        }
    }
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Omit the elements if this page still matches the previous tag.
    pub(crate) previous: Option<String>,
    /// First matching element, zero based.
    offset: Option<usize>,
    /// Number to return, 1–250.
    limit: Option<usize>,
    /// Filter visible elements before applying offset and limit.
    selector: Option<Filter>,
    #[serde(skip)]
    pub(crate) probe: Option<Probe>,
}

impl Snapshot {
    /// A tag compares the projected page. Suppression and probes do not
    /// contribute to that tag.
    pub(crate) fn same_projection(&self, other: &Self) -> bool {
        self.selector == other.selector
            && self.offset.unwrap_or_default() == other.offset.unwrap_or_default()
            && self.limit.unwrap_or(80) == other.limit.unwrap_or(80)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(selector) = &self.selector {
            selector.validate()?;
        }
        if !(1..=250).contains(&self.limit.unwrap_or(80)) {
            return Err(crate::tool_error::invalid("snapshot limit must be 1–250"));
        }
        Ok(())
    }

    pub(crate) fn page(
        &self,
        engine: &str,
        nodes: impl Iterator<Item = Value>,
        upstream_truncated: bool,
    ) -> Value {
        let offset = self.offset.unwrap_or_default();
        let limit = self.limit.unwrap_or(80);
        let mut elements = Vec::new();
        let mut count = 0usize;
        let mut matches = 0usize;
        let mut matched = None;
        let mut on_page = false;
        let occurrence = match &self.probe {
            Some(Probe::Tap(s)) => s.occurrence.unwrap_or_default(),
            _ => 0,
        };
        let mut more = false;
        // The visible list can move below the first page of a long tree.
        // Leave the public page tag unchanged for snapshot.previous.
        let mut screen = matches!(&self.probe, Some(Probe::Scroll(_))).then(DefaultHasher::new);
        for row in nodes {
            if let Some(hash) = &mut screen {
                row.hash(hash);
            }
            let mut selected = false;
            if self.probe.as_ref().is_some_and(|p| p.matches(&row)) {
                if matches == occurrence {
                    selected = true;
                    matched = Some(row.clone());
                }
                matches += 1;
            }
            if more || self.selector.as_ref().is_some_and(|f| !f.matches(&row)) {
                continue;
            }
            if count < offset {
                count += 1;
                continue;
            }
            if elements.len() == limit {
                more = true;
                if self.probe.is_none() {
                    break;
                }
            } else {
                on_page |= selected;
                elements.push(row);
            }
        }
        let mut page = json!({"engine":engine,"offset":offset});
        if more {
            page["next_offset"] = json!(offset.saturating_add(limit));
        }
        if upstream_truncated {
            page["truncated"] = json!(true);
        }
        page["elements"] = Value::Array(elements);
        let mut digest = DefaultHasher::new();
        page.hash(&mut digest);
        let tag = format!("{:016x}", digest.finish());
        if self.previous.as_deref() == Some(&tag) {
            page = json!({"tag":tag,"unchanged":true});
        } else {
            page["tag"] = Value::String(tag);
        }
        if self.probe.is_some() {
            let mut observation = json!({"matches":matches});
            if let Some(hash) = screen {
                observation["screen_tag"] = json!(format!("{:016x}", hash.finish()));
            }
            if matches!(self.probe, Some(Probe::Tap(_))) {
                observation["on_page"] = json!(on_page);
            }
            if let Some(row) = matched {
                observation["element"] = row;
            }
            if upstream_truncated {
                observation["truncated"] = json!(true);
            }
            page["observation"] = observation;
        }
        page
    }
}

fn field(row: &mut Value, key: &str, s: &str) {
    if s.is_empty() {
        return;
    }
    if let Some((end, _)) = s.char_indices().nth(192) {
        row[key] = Value::String(format!("{}…", &s[..end]));
        row["clipped"] = json!(true);
    } else {
        row[key] = Value::String(s.to_owned());
    }
}

pub(crate) fn element(
    role: &str,
    id: &str,
    label: &str,
    value: &str,
    actionable: bool,
    secure: bool,
) -> Option<Value> {
    if !actionable && id.is_empty() && label.is_empty() && value.is_empty() {
        return None;
    }
    let mut row = json!({});
    field(&mut row, "role", role);
    field(&mut row, "id", id);
    if secure {
        row["secure"] = json!(true);
    } else {
        if label != id {
            field(&mut row, "label", label);
        }
        if value != label && value != id {
            field(&mut row, "value", value);
        }
    }
    if actionable {
        row["action"] = json!(true);
    }
    Some(row)
}

pub(crate) fn android_bounds(bounds: &str) -> Option<[u16; 4]> {
    let (a, b) = bounds
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split_once("][")?;
    let pair = |s: &str| -> Option<(u16, u16)> {
        let (x, y) = s.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    };
    let ((x, y), (r, b)) = (pair(a)?, pair(b)?);
    (x < r && y < b).then_some([x, y, r, b])
}

pub(crate) fn android_center(bounds: &str) -> Option<(u16, u16)> {
    let [x, y, r, b] = android_bounds(bounds)?;
    Some((x + (r - x) / 2, y + (b - y) / 2))
}

/// Converts a rectangle in source units to `[x, y, width, height]` in native
/// screenshot pixels, the space of the element's `x` and `y`. The rectangle is
/// clipped to 0–65535 on both axes. Returns None for a non-finite, empty or
/// fully clipped rectangle.
pub(crate) fn pixel_bounds(x: f64, y: f64, w: f64, h: f64, scale: f64) -> Option<[u16; 4]> {
    if ![x, y, w, h, scale].iter().all(|v| v.is_finite()) || w <= 0. || h <= 0. || scale <= 0. {
        return None;
    }
    let edge = |v: f64| (v * scale).round().clamp(0., 65535.) as u16;
    let (left, top, right, bottom) = (edge(x), edge(y), edge(x + w), edge(y + h));
    (left < right && top < bottom).then_some([left, top, right - left, bottom - top])
}

pub fn xml(xml: &str, scale: Option<f64>, options: &Snapshot) -> Result<Value> {
    let doc = roxmltree::Document::parse(xml).context("invalid UI hierarchy")?;
    let nodes = doc
        .descendants()
        .filter(|n| n.is_element())
        .filter_map(|n| {
            let get = |key: &str| n.attribute(key).unwrap_or_default();
            if get("visible") == "false" || get("displayed") == "false" {
                return None;
            }
            let (mut row, center, bounds) = if let Some(scale) = scale {
                let role = get("type")
                    .strip_prefix("XCUIElementType")
                    .unwrap_or(get("type"));
                let action = matches!(
                    role,
                    "Button"
                        | "Link"
                        | "Cell"
                        | "TextField"
                        | "SecureTextField"
                        | "Switch"
                        | "Slider"
                        | "Key"
                        | "TextView"
                );
                let secure = role == "SecureTextField";
                let id = if secure { "" } else { get("name") };
                let row = element(role, id, get("label"), get("value"), action, secure)?;
                let coordinate = |origin: &str, extent: &str| -> Option<u16> {
                    let start = get(origin).parse::<f64>().ok()?;
                    let len = get(extent).parse::<f64>().ok()?;
                    let pixel = ((start + len / 2.) * scale).round();
                    (len > 0. && (0.0..=65535.).contains(&pixel)).then_some(pixel as u16)
                };
                let number = |key: &str| get(key).parse::<f64>().ok();
                let bounds = number("x")
                    .zip(number("y"))
                    .zip(number("width").zip(number("height")))
                    .and_then(|((x, y), (w, h))| pixel_bounds(x, y, w, h, scale));
                let center = coordinate("x", "width").zip(coordinate("y", "height"));
                (row, center, bounds)
            } else {
                let role = get("class").rsplit('.').next().unwrap_or_default();
                let action =
                    get("clickable") == "true" || get("scrollable") == "true" || role == "EditText";
                let row = element(
                    role,
                    get("resource-id"),
                    get("text"),
                    get("content-desc"),
                    action,
                    get("password") == "true",
                )?;
                let bounds = android_bounds(get("bounds")).map(|[x, y, r, b]| [x, y, r - x, b - y]);
                (row, android_center(get("bounds")), bounds)
            };
            if let Some((x, y)) = center {
                row["x"] = json!(x);
                row["y"] = json!(y);
            }
            if let Some(bounds) = bounds {
                row["bounds"] = json!(bounds);
            }
            if get("enabled") == "false" {
                row["disabled"] = json!(true);
            }
            for key in ["checked", "selected", "focused"] {
                if get(key) == "true" {
                    row[key] = json!(true);
                }
            }
            Some(row)
        });
    Ok(options.page(
        if scale.is_some() { "appium" } else { "android" },
        nodes,
        false,
    ))
}

pub fn guest(tree: Value, options: &Snapshot) -> Result<Value> {
    let nodes = tree["elements"]
        .as_array()
        .context("missing vphoned UI elements")?
        .iter()
        .filter(|n| n["visible"] != false)
        .filter_map(|n| {
            let get = |key: &str| n[key].as_str().unwrap_or_default();
            let role = get("role");
            let secure = role.to_ascii_lowercase().contains("secure") || n["secure"] == true;
            // vphoned activation coordinates are in points. QMP takes pixels.
            let mut row = element(
                role,
                get("identifier"),
                get("label"),
                get("value"),
                n["clickable"] == true,
                secure,
            )?;
            if n["enabled"] == false {
                row["disabled"] = json!(true);
            }
            Some(row)
        });
    Ok(options.page("vphone", nodes, tree["truncated"] == true))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_page_and_change_detection() -> Result<()> {
        let input = r#"<hierarchy><node visible="false" text="hidden"/><node class="android.widget.Button" bounds="[10,40][31,60]" clickable="true" resource-id="ok" text="Go"/><node class="android.widget.EditText" password="true" text="secret"/></hierarchy>"#;
        let mut opts = Snapshot {
            limit: Some(1),
            ..Default::default()
        };
        let page = xml(input, None, &opts)?;
        assert_eq!(
            page["elements"][0],
            json!({"role":"Button","id":"ok","label":"Go","action":true,"x":20,"y":50,"bounds":[10,40,21,20]})
        );
        assert_eq!(page["next_offset"], 1);
        opts.previous = Some(page["tag"].as_str().unwrap().to_string());
        assert_eq!(xml(input, None, &opts)?["unchanged"], true);
        assert_eq!(
            xml(&input.replace("Go", "Next"), None, &opts)?["elements"][0]["label"],
            "Next"
        );
        opts.offset = Some(1);
        let next = xml(input, None, &opts)?;
        assert_eq!(next["elements"][0]["secure"], true);
        assert!(!next.to_string().contains("secret"));
        assert!(next.get("next_offset").is_none());
        Ok(())
    }
    #[test]
    fn native_coordinates_are_not_interchangeable() -> Result<()> {
        let opts = Snapshot::default();
        let sim = xml(
            r#"<node type="XCUIElementTypeButton" x="1" y="12" width="12" height="8" name="go"/>"#,
            Some(3.),
            &opts,
        )?;
        assert_eq!(sim["elements"][0]["x"], 21);
        assert_eq!(sim["elements"][0]["y"], 48);
        assert_eq!(sim["elements"][0]["bounds"], json!([3, 36, 36, 24]));
        let phone = guest(
            json!({"elements":[{"identifier":"go","label":"Go","x":7,"y":16,"role":"button","clickable":true}],"truncated":true}),
            &opts,
        )?;
        assert_eq!(phone["elements"][0]["id"], "go");
        assert!(phone["elements"][0].get("x").is_none());
        assert!(phone["elements"][0].get("bounds").is_none());
        assert_eq!(phone["truncated"], true);
        assert!(android_center("[0,2][4294967295,3]").is_none());
        Ok(())
    }

    #[test]
    fn bounds_share_the_center_pixel_space_and_stay_bounded() -> Result<()> {
        let opts = Snapshot::default();
        let rows = |input: &str, scale| -> Result<Vec<Value>> {
            Ok(xml(input, scale, &opts)?["elements"]
                .as_array()
                .unwrap()
                .clone())
        };
        // Android: [left,top][right,bottom] becomes [x, y, width, height].
        let android = rows(
            r#"<hierarchy><node text="A" bounds="[0,0][1080,2400]"/><node text="B" bounds="[5,5][5,9]"/><node text="C" bounds="[-1,0][4,4]"/><node text="D" bounds="[0,0][65535,65535]"/><node text="E"/></hierarchy>"#,
            None,
        )?;
        assert_eq!(android[0]["bounds"], json!([0, 0, 1080, 2400]));
        assert_eq!(
            (android[0]["x"].clone(), android[0]["y"].clone()),
            (json!(540), json!(1200))
        );
        for empty in &android[1..3] {
            assert!(
                empty.get("bounds").is_none() && empty.get("x").is_none(),
                "{empty}"
            );
        }
        assert_eq!(android[3]["bounds"], json!([0, 0, 65535, 65535]));
        assert!(android[4].get("bounds").is_none());
        // Appium: points times scale, with partially visible rectangles clipped
        // at zero and degenerate or non-numeric rectangles left out.
        let appium = rows(
            r#"<hierarchy><node type="XCUIElementTypeCell" name="half" x="-10" y="20.5" width="30" height="10"/><node type="XCUIElementTypeButton" name="off" x="-40" y="0" width="30" height="10"/><node type="XCUIElementTypeButton" name="flat" x="1" y="1" width="0" height="10"/><node type="XCUIElementTypeButton" name="nan" x="NaN" y="1" width="4" height="4"/><node type="XCUIElementTypeButton" name="huge" x="0" y="0" width="1e9" height="2"/></hierarchy>"#,
            Some(3.),
        )?;
        assert_eq!(appium[0]["bounds"], json!([0, 62, 60, 30]));
        assert_eq!(appium[0]["x"], 15);
        for row in &appium[1..4] {
            assert!(row.get("bounds").is_none(), "{row}");
        }
        assert_eq!(appium[4]["bounds"], json!([0, 0, 65535, 6]));
        assert!(appium[4].get("x").is_none());
        assert_eq!(pixel_bounds(1.2, 2.6, 3.4, 4.4, 1.), Some([1, 3, 4, 4]));
        assert_eq!(pixel_bounds(1., 1., 1., 1., f64::INFINITY), None);
        assert_eq!(pixel_bounds(1., 1., 1., 1., 0.), None);
        Ok(())
    }
}
