//! Pure domain models, validation, fenced-block scanning, and plain-text fallback rendering for
//! rich chat content (`chart`, `datatable`, `html-preview`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::CoreError;

/// Default schema version for `ChartSpec` and `DataTableSpec`.
pub const DEFAULT_RICH_SPEC_VERSION: u32 = 1;

/// Plain-text placeholder used when an `html-preview` block is degraded.
pub const HTML_PREVIEW_FALLBACK_TEXT: &str = "[HTML 内容，请在 BotSeat 中查看]";

/// Plain-text placeholder used when a `chart` or `datatable` block fails to parse or validate.
pub const INVALID_RICH_BLOCK_FALLBACK_TEXT: &str = "[内容无法解析，请在 BotSeat 中查看]";

fn default_spec_version() -> u32 {
    DEFAULT_RICH_SPEC_VERSION
}

/// Supported chart types for `chart` blocks and `presentation` chart blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartType {
    Bar,
    Hbar,
    Line,
    Area,
    Pie,
    Donut,
    Scatter,
    Radar,
    Funnel,
    Gauge,
    Stat,
}

impl ChartType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Hbar => "hbar",
            Self::Line => "line",
            Self::Area => "area",
            Self::Pie => "pie",
            Self::Donut => "donut",
            Self::Scatter => "scatter",
            Self::Radar => "radar",
            Self::Funnel => "funnel",
            Self::Gauge => "gauge",
            Self::Stat => "stat",
        }
    }
}

/// Single-series datum item (`bar`, `hbar`, `pie`, `donut`, `funnel`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartDatum {
    pub label: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Multi-series entry (`bar`, `line`, `area`, `radar`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartSeries {
    pub name: String,
    pub values: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_indexes: Option<Vec<usize>>,
}

/// Point item for `scatter` charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScatterPoint {
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<bool>,
}

/// Axis indicator for `radar` charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadarIndicator {
    pub name: String,
    pub max: f64,
}

/// Value or delta inside a `stat` tile item (accepts number or string).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StatValue {
    Number(f64),
    Text(String),
}

impl StatValue {
    pub fn display_text(&self) -> String {
        match self {
            Self::Number(n) => format_number(*n),
            Self::Text(s) => s.clone(),
        }
    }
}

/// Semantic tone for `stat` delta values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeltaTone {
    Auto,
    Positive,
    Negative,
    Neutral,
}

impl DeltaTone {
    /// Normalize model-supplied delta tone strings (case-insensitive with common synonyms).
    /// Unknown values return `None` so stat rendering falls back to auto inference instead of failing.
    pub fn from_loose_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "positive" | "success" | "good" | "up" | "green" | "increase" | "higher" => {
                Some(Self::Positive)
            }
            "negative" | "danger" | "error" | "warning" | "warn" | "bad" | "down" | "red"
            | "decrease" | "lower" => Some(Self::Negative),
            "neutral" | "info" | "muted" | "default" | "flat" | "gray" | "grey" => {
                Some(Self::Neutral)
            }
            _ => None,
        }
    }
}

fn deserialize_loose_delta_tone<'de, D>(deserializer: D) -> Result<Option<DeltaTone>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(Value::as_str)
        .and_then(DeltaTone::from_loose_str))
}

/// Metric card item used by both `chart` (`type: "stat"`) and `presentation` (`stat_tiles`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatItem {
    pub label: String,
    pub value: StatValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<StatValue>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_loose_delta_tone"
    )]
    pub delta_tone: Option<DeltaTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Declarative chart specification shared across `chart` fenced blocks and `presentation` blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartSpec {
    #[serde(default = "default_spec_version")]
    pub version: u32,
    #[serde(rename = "type")]
    pub chart_type: ChartType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,

    // Single-series (`bar`, `hbar`, `pie`, `donut`, `funnel`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<ChartDatum>>,

    // Multi-series (`bar`, `line`, `area`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<ChartSeries>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<bool>,

    // Scatter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<ScatterPoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_label: Option<String>,

    // Radar
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indicators: Option<Vec<RadarIndicator>>,

    // Gauge
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    // Stat tiles
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<StatItem>>,
}

/// Supported cell types for `DataTableSpec` columns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataTableCellType {
    #[default]
    Text,
    Number,
    Currency,
    Percent,
    Progress,
    Ratio,
    Badge,
    Delta,
}

/// Optional column text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
}

/// Semantic badge or progress tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SemanticTone {
    Neutral,
    Success,
    Warning,
    Danger,
    Info,
    Accent,
}

impl SemanticTone {
    /// Normalize model-supplied badge/progress tone strings (case-insensitive with common synonyms).
    pub fn from_loose_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "neutral" | "muted" | "default" | "gray" | "grey" => Some(Self::Neutral),
            "success" | "positive" | "ok" | "good" | "green" => Some(Self::Success),
            "warning" | "warn" | "amber" | "yellow" | "caution" => Some(Self::Warning),
            "danger" | "negative" | "error" | "err" | "critical" | "fail" | "failed" | "red" => {
                Some(Self::Danger)
            }
            "info" | "primary" | "blue" => Some(Self::Info),
            "accent" => Some(Self::Accent),
            _ => None,
        }
    }
}

/// Column definition inside a `DataTableSpec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTableColumn {
    pub key: String,
    pub label: String,
    #[serde(rename = "type", default)]
    pub col_type: DataTableCellType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<ColumnAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

/// Declarative rich data table specification shared across `datatable` blocks and `presentation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTableSpec {
    #[serde(default = "default_spec_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub columns: Vec<DataTableColumn>,
    pub rows: Vec<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footnote: Option<String>,
}

/// Supported rich fenced block kinds in assistant Markdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichBlockKind {
    Chart,
    DataTable,
    HtmlPreview,
}

impl RichBlockKind {
    pub fn from_lang(lang: &str) -> Option<Self> {
        match lang.trim().to_ascii_lowercase().as_str() {
            "chart" => Some(Self::Chart),
            "datatable" => Some(Self::DataTable),
            "html-preview" => Some(Self::HtmlPreview),
            _ => None,
        }
    }

    pub fn as_lang(self) -> &'static str {
        match self {
            Self::Chart => "chart",
            Self::DataTable => "datatable",
            Self::HtmlPreview => "html-preview",
        }
    }
}

/// Segment produced when scanning Markdown for rich fenced code blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichMarkdownSegment {
    Markdown(String),
    RichBlock {
        kind: RichBlockKind,
        content: String,
        closed: bool,
    },
}

fn rich_error(field: &str, message: impl Into<String>) -> CoreError {
    CoreError::validation("rich_spec_invalid", message)
        .with_details(serde_json::json!({ "field": field }))
}

/// Remove trailing commas before `}` or `]` outside JSON string literals.
/// Keeps the behavior identical between Rust and TypeScript parsers.
pub fn strip_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }

        if b == b',' {
            let mut lookahead = i + 1;
            while lookahead < len && matches!(bytes[lookahead], b' ' | b'\t' | b'\r' | b'\n') {
                lookahead += 1;
            }
            if lookahead < len && matches!(bytes[lookahead], b'}' | b']') {
                i += 1;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Parse and validate a `ChartSpec` from a JSON string (tolerating trailing commas).
pub fn parse_chart_spec_str(raw: &str) -> Result<ChartSpec, CoreError> {
    let cleaned = strip_trailing_commas(raw);
    let value: Value = serde_json::from_str(&cleaned)
        .map_err(|e| rich_error("chart", format!("invalid chart JSON: {e}")))?;
    parse_chart_spec_value(&value)
}

/// Parse and validate a `ChartSpec` from a `serde_json::Value`.
pub fn parse_chart_spec_value(value: &Value) -> Result<ChartSpec, CoreError> {
    let obj = value
        .as_object()
        .ok_or_else(|| rich_error("chart", "chart spec must be a JSON object"))?;
    if obj.contains_key("option") {
        return Err(rich_error(
            "option",
            "native ECharts option passthrough is not supported; use ChartSpec fields or html-preview",
        ));
    }
    let spec: ChartSpec = serde_json::from_value(value.clone())
        .map_err(|e| rich_error("chart", format!("invalid chart spec: {e}")))?;
    validate_chart_spec(&spec)?;
    Ok(spec)
}

/// Validate a `ChartSpec` according to the hard schema constraints.
pub fn validate_chart_spec(spec: &ChartSpec) -> Result<(), CoreError> {
    if let Some(h) = spec.height
        && (!h.is_finite() || h <= 0.0)
    {
        return Err(rich_error(
            "height",
            "height must be a positive finite number",
        ));
    }

    match spec.chart_type {
        ChartType::Bar => {
            let has_multi = spec.categories.is_some() || spec.series.is_some();
            if has_multi {
                validate_multi_series(spec)?;
            } else {
                validate_single_series(spec)?;
            }
        }
        ChartType::Hbar | ChartType::Pie | ChartType::Donut | ChartType::Funnel => {
            validate_single_series(spec)?;
        }
        ChartType::Line | ChartType::Area => {
            validate_multi_series(spec)?;
        }
        ChartType::Scatter => {
            let points = spec
                .points
                .as_ref()
                .filter(|p| !p.is_empty())
                .ok_or_else(|| rich_error("points", "scatter chart requires non-empty points"))?;
            for (idx, pt) in points.iter().enumerate() {
                if !pt.x.is_finite() || !pt.y.is_finite() {
                    return Err(rich_error(
                        &format!("points[{idx}]"),
                        format!("scatter point {idx} must have finite x and y values"),
                    ));
                }
            }
        }
        ChartType::Radar => {
            let indicators = spec
                .indicators
                .as_ref()
                .filter(|ind| !ind.is_empty())
                .ok_or_else(|| {
                    rich_error("indicators", "radar chart requires non-empty indicators")
                })?;
            for (idx, ind) in indicators.iter().enumerate() {
                if ind.name.trim().is_empty() {
                    return Err(rich_error(
                        &format!("indicators[{idx}].name"),
                        format!("radar indicator {idx} name must not be empty"),
                    ));
                }
                if !ind.max.is_finite() {
                    return Err(rich_error(
                        &format!("indicators[{idx}].max"),
                        format!("radar indicator {idx} max must be finite"),
                    ));
                }
            }
            let series = spec
                .series
                .as_ref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| rich_error("series", "radar chart requires non-empty series"))?;
            for (idx, s) in series.iter().enumerate() {
                if s.values.len() != indicators.len() {
                    return Err(rich_error(
                        &format!("series[{idx}].values"),
                        format!(
                            "series[{idx}].values length {} does not match indicators length {}",
                            s.values.len(),
                            indicators.len()
                        ),
                    ));
                }
                for (v_idx, v) in s.values.iter().enumerate() {
                    if !v.is_finite() {
                        return Err(rich_error(
                            &format!("series[{idx}].values[{v_idx}]"),
                            format!("series[{idx}].values[{v_idx}] must be finite"),
                        ));
                    }
                }
            }
        }
        ChartType::Gauge => {
            let val = spec
                .value
                .ok_or_else(|| rich_error("value", "gauge chart requires numeric value"))?;
            if !val.is_finite() {
                return Err(rich_error("value", "gauge value must be finite"));
            }
            if let Some(min) = spec.min
                && !min.is_finite()
            {
                return Err(rich_error("min", "gauge min must be finite"));
            }
            if let Some(max) = spec.max
                && !max.is_finite()
            {
                return Err(rich_error("max", "gauge max must be finite"));
            }
        }
        ChartType::Stat => {
            let items = spec
                .items
                .as_ref()
                .filter(|i| !i.is_empty())
                .ok_or_else(|| rich_error("items", "stat chart requires non-empty items"))?;
            validate_stat_items(items)?;
        }
    }

    Ok(())
}

/// Validate a slice of `StatItem`s (shared between `chart` stat type and `presentation` `stat_tiles`).
pub fn validate_stat_items(items: &[StatItem]) -> Result<(), CoreError> {
    if items.is_empty() {
        return Err(rich_error("items", "stat items must not be empty"));
    }
    for (idx, item) in items.iter().enumerate() {
        if item.label.trim().is_empty() {
            return Err(rich_error(
                &format!("items[{idx}].label"),
                format!("stat item {idx} label must not be empty"),
            ));
        }
        if let StatValue::Number(n) = item.value
            && !n.is_finite()
        {
            return Err(rich_error(
                &format!("items[{idx}].value"),
                format!("stat item {idx} value must be finite"),
            ));
        }
        if let Some(StatValue::Number(d)) = item.delta
            && !d.is_finite()
        {
            return Err(rich_error(
                &format!("items[{idx}].delta"),
                format!("stat item {idx} delta must be finite"),
            ));
        }
    }
    Ok(())
}

fn validate_single_series(spec: &ChartSpec) -> Result<(), CoreError> {
    let data = spec
        .data
        .as_ref()
        .filter(|d| !d.is_empty())
        .ok_or_else(|| {
            rich_error(
                "data",
                format!(
                    "{} chart requires non-empty data array",
                    spec.chart_type.as_str()
                ),
            )
        })?;
    for (idx, datum) in data.iter().enumerate() {
        if datum.label.trim().is_empty() {
            return Err(rich_error(
                &format!("data[{idx}].label"),
                format!("data[{idx}].label must not be empty"),
            ));
        }
        if !datum.value.is_finite() {
            return Err(rich_error(
                &format!("data[{idx}].value"),
                format!("data[{idx}].value must be finite"),
            ));
        }
    }
    Ok(())
}

fn validate_multi_series(spec: &ChartSpec) -> Result<(), CoreError> {
    let categories = spec
        .categories
        .as_ref()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| {
            rich_error(
                "categories",
                format!(
                    "{} chart requires non-empty categories array",
                    spec.chart_type.as_str()
                ),
            )
        })?;
    let series = spec
        .series
        .as_ref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            rich_error(
                "series",
                format!(
                    "{} chart requires non-empty series array",
                    spec.chart_type.as_str()
                ),
            )
        })?;
    for (idx, s) in series.iter().enumerate() {
        if s.values.len() != categories.len() {
            return Err(rich_error(
                &format!("series[{idx}].values"),
                format!(
                    "series[{idx}].values length {} does not match categories length {}",
                    s.values.len(),
                    categories.len()
                ),
            ));
        }
        for (v_idx, v) in s.values.iter().enumerate() {
            if !v.is_finite() {
                return Err(rich_error(
                    &format!("series[{idx}].values[{v_idx}]"),
                    format!("series[{idx}].values[{v_idx}] must be finite"),
                ));
            }
        }
    }
    Ok(())
}

/// Parse and validate a `DataTableSpec` from a JSON string (tolerating trailing commas).
pub fn parse_datatable_spec_str(raw: &str) -> Result<DataTableSpec, CoreError> {
    let cleaned = strip_trailing_commas(raw);
    let value: Value = serde_json::from_str(&cleaned)
        .map_err(|e| rich_error("datatable", format!("invalid datatable JSON: {e}")))?;
    parse_datatable_spec_value(&value)
}

/// Parse and validate a `DataTableSpec` from a `serde_json::Value`.
pub fn parse_datatable_spec_value(value: &Value) -> Result<DataTableSpec, CoreError> {
    if !value.is_object() {
        return Err(rich_error(
            "datatable",
            "datatable spec must be a JSON object",
        ));
    }
    let spec: DataTableSpec = serde_json::from_value(value.clone())
        .map_err(|e| rich_error("datatable", format!("invalid datatable spec: {e}")))?;
    validate_datatable_spec(&spec)?;
    Ok(spec)
}

/// Validate a `DataTableSpec` (unique column keys, non-empty columns, valid cell shapes).
pub fn validate_datatable_spec(spec: &DataTableSpec) -> Result<(), CoreError> {
    if spec.columns.is_empty() {
        return Err(rich_error(
            "columns",
            "datatable requires at least one column",
        ));
    }
    let mut keys = BTreeSet::new();
    for (idx, col) in spec.columns.iter().enumerate() {
        let key = col.key.trim();
        if key.is_empty() {
            return Err(rich_error(
                &format!("columns[{idx}].key"),
                format!("columns[{idx}].key must not be empty"),
            ));
        }
        if !keys.insert(key.to_owned()) {
            return Err(rich_error(
                &format!("columns[{idx}].key"),
                format!("duplicate column key '{key}'"),
            ));
        }
    }

    for (r_idx, row) in spec.rows.iter().enumerate() {
        for col in &spec.columns {
            let Some(val) = row.get(&col.key) else {
                continue;
            };
            if val.is_null() {
                continue;
            }
            validate_cell_value(col.col_type, val, r_idx, &col.key)?;
        }
    }

    Ok(())
}

fn validate_cell_value(
    col_type: DataTableCellType,
    val: &Value,
    row_idx: usize,
    col_key: &str,
) -> Result<(), CoreError> {
    let field = format!("rows[{row_idx}].{col_key}");
    match col_type {
        DataTableCellType::Text => {
            if !(val.is_string() || val.is_number() || val.is_boolean()) {
                return Err(rich_error(
                    &field,
                    format!("{field} must be a scalar text value"),
                ));
            }
        }
        DataTableCellType::Number
        | DataTableCellType::Currency
        | DataTableCellType::Percent
        | DataTableCellType::Delta => {
            let Some(n) = val.as_f64() else {
                return Err(rich_error(&field, format!("{field} must be a number")));
            };
            if !n.is_finite() {
                return Err(rich_error(&field, format!("{field} must be finite")));
            }
        }
        DataTableCellType::Progress => match val {
            Value::Number(num) => {
                if !num.as_f64().is_some_and(f64::is_finite) {
                    return Err(rich_error(
                        &field,
                        format!("{field} progress must be finite"),
                    ));
                }
            }
            Value::Object(obj) => {
                let Some(v) = obj.get("value").and_then(Value::as_f64) else {
                    return Err(rich_error(
                        &field,
                        format!("{field} progress object requires numeric value"),
                    ));
                };
                if !v.is_finite() {
                    return Err(rich_error(&field, format!("{field}.value must be finite")));
                }
                if let Some(tone) = obj.get("tone")
                    && !(tone.is_null() || tone.is_string())
                {
                    return Err(rich_error(&field, format!("{field}.tone must be a string")));
                }
            }
            _ => {
                return Err(rich_error(
                    &field,
                    format!("{field} progress must be a number or {{value, tone?}} object"),
                ));
            }
        },
        DataTableCellType::Ratio => {
            let Some(arr) = val.as_array() else {
                return Err(rich_error(
                    &field,
                    format!("{field} ratio must be a [used, total] array"),
                ));
            };
            if arr.len() != 2 {
                return Err(rich_error(
                    &field,
                    format!("{field} ratio must contain exactly 2 numbers"),
                ));
            }
            let used = arr[0].as_f64();
            let total = arr[1].as_f64();
            if !matches!((used, total), (Some(u), Some(t)) if u.is_finite() && t.is_finite()) {
                return Err(rich_error(
                    &field,
                    format!("{field} ratio elements must be finite numbers"),
                ));
            }
        }
        DataTableCellType::Badge => match val {
            Value::String(_) => {}
            Value::Object(obj) => {
                if obj.get("text").and_then(Value::as_str).is_none() {
                    return Err(rich_error(
                        &field,
                        format!("{field} badge object requires string text"),
                    ));
                }
                if let Some(tone) = obj.get("tone")
                    && !(tone.is_null() || tone.is_string())
                {
                    return Err(rich_error(&field, format!("{field}.tone must be a string")));
                }
            }
            _ => {
                return Err(rich_error(
                    &field,
                    format!("{field} badge must be a string or {{text, tone?}} object"),
                ));
            }
        },
    }
    Ok(())
}

/// Scan Markdown text into interleaved normal Markdown segments and rich fenced blocks
/// (`chart`, `datatable`, `html-preview`).
///
/// Follows CommonMark fenced code block rules:
/// - Recognizes backtick (`` ` ``) and tilde (`~`) fences of length >= 3 (with up to 3 leading spaces).
/// - Closing fence must use the same character with length >= opening fence length.
/// - Non-rich fenced code blocks (such as ```` ```markdown ```` examples) are kept verbatim as
///   `Markdown` segments so nested example fences inside them are never misidentified.
pub fn scan_rich_markdown(markdown: &str) -> Vec<RichMarkdownSegment> {
    let mut segments: Vec<RichMarkdownSegment> = Vec::new();
    let mut markdown_buf = String::new();

    let mut pos = 0;
    let total_len = markdown.len();

    while pos < total_len {
        let line_start = pos;
        let line_end = match markdown[pos..].find('\n') {
            Some(rel) => pos + rel + 1,
            None => total_len,
        };
        let raw_line = &markdown[line_start..line_end];
        let line_no_eol = strip_eol(raw_line);

        if let Some((fence_char, fence_len, info)) = parse_opening_fence(line_no_eol) {
            let lang = info.split_whitespace().next().unwrap_or_default();
            let rich_kind = RichBlockKind::from_lang(lang);

            let mut body_start = line_end;
            let mut cursor = line_end;
            let mut closing_line_start: Option<usize> = None;
            let mut after_closing = total_len;

            while cursor < total_len {
                let next_end = match markdown[cursor..].find('\n') {
                    Some(rel) => cursor + rel + 1,
                    None => total_len,
                };
                let candidate = strip_eol(&markdown[cursor..next_end]);
                if is_closing_fence(candidate, fence_char, fence_len) {
                    closing_line_start = Some(cursor);
                    after_closing = next_end;
                    break;
                }
                cursor = next_end;
            }

            if let Some(kind) = rich_kind {
                if !markdown_buf.is_empty() {
                    segments.push(RichMarkdownSegment::Markdown(std::mem::take(
                        &mut markdown_buf,
                    )));
                }
                if body_start > total_len {
                    body_start = total_len;
                }
                let (content, closed) = match closing_line_start {
                    Some(end_idx) => (markdown[body_start..end_idx].to_owned(), true),
                    None => (markdown[body_start..total_len].to_owned(), false),
                };
                segments.push(RichMarkdownSegment::RichBlock {
                    kind,
                    content,
                    closed,
                });
                pos = if closed { after_closing } else { total_len };
            } else {
                // Non-rich fenced block: keep verbatim including opening and closing fences.
                let block_end = if closing_line_start.is_some() {
                    after_closing
                } else {
                    total_len
                };
                markdown_buf.push_str(&markdown[line_start..block_end]);
                pos = block_end;
            }
        } else {
            markdown_buf.push_str(raw_line);
            pos = line_end;
        }
    }

    if !markdown_buf.is_empty() {
        segments.push(RichMarkdownSegment::Markdown(markdown_buf));
    }

    segments
}

fn strip_eol(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn parse_opening_fence(line: &str) -> Option<(char, usize, &str)> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = rest.bytes().take_while(|&b| b == first as u8).count();
    if fence_len < 3 {
        return None;
    }
    let info = &rest[fence_len..];
    // Per CommonMark, backtick fence info strings cannot contain backticks.
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, fence_len, info.trim()))
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let rest = &line[leading_spaces..];
    let fence_len = rest.bytes().take_while(|&b| b == fence_char as u8).count();
    if fence_len < min_len {
        return false;
    }
    rest[fence_len..].bytes().all(|b| b == b' ' || b == b'\t')
}

/// Render Markdown containing `chart`, `datatable`, or `html-preview` fenced blocks into readable
/// plain text suitable for external messaging connectors, notifications, and push payloads.
pub fn render_plain_fallback(markdown: &str) -> String {
    let segments = scan_rich_markdown(markdown);
    if !segments
        .iter()
        .any(|s| matches!(s, RichMarkdownSegment::RichBlock { .. }))
    {
        return markdown.to_owned();
    }

    let mut parts: Vec<String> = Vec::with_capacity(segments.len());
    for seg in segments {
        match seg {
            RichMarkdownSegment::Markdown(text) => {
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            RichMarkdownSegment::RichBlock {
                kind,
                content,
                closed,
            } => {
                let replacement = match kind {
                    RichBlockKind::HtmlPreview => HTML_PREVIEW_FALLBACK_TEXT.to_owned(),
                    RichBlockKind::Chart => {
                        if !closed {
                            INVALID_RICH_BLOCK_FALLBACK_TEXT.to_owned()
                        } else {
                            match parse_chart_spec_str(&content) {
                                Ok(spec) => chart_fallback_text(&spec),
                                Err(_) => INVALID_RICH_BLOCK_FALLBACK_TEXT.to_owned(),
                            }
                        }
                    }
                    RichBlockKind::DataTable => {
                        if !closed {
                            INVALID_RICH_BLOCK_FALLBACK_TEXT.to_owned()
                        } else {
                            match parse_datatable_spec_str(&content) {
                                Ok(spec) => datatable_fallback_text(&spec),
                                Err(_) => INVALID_RICH_BLOCK_FALLBACK_TEXT.to_owned(),
                            }
                        }
                    }
                };
                parts.push(replacement);
            }
        }
    }

    let mut result = String::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            let prev_ends_nl = result.ends_with('\n');
            let next_starts_nl = part.starts_with('\n');
            if !prev_ends_nl && !next_starts_nl {
                result.push('\n');
            }
        }
        result.push_str(part);
    }
    result
}

/// Returns true when an MCP tool name is a recognized outbound message/notification sender whose
/// text fields should degrade rich fenced blocks (`Spec 016` §2.3.5). Arbitrary MCP tools are left
/// completely untouched.
pub fn is_recognized_outbound_message_tool(tool_name: &str) -> bool {
    let lower = tool_name.trim().to_ascii_lowercase();
    let short = lower.rsplit(':').next().unwrap_or(lower.as_str());
    matches!(
        short,
        "deliver_message"
            | "send_message"
            | "deliver_notification"
            | "send_text"
            | "send_direct_message"
            | "post_message"
            | "reply_message"
            | "send_reply"
    )
}

/// Degrade top-level outbound text fields (`text`, `body`, `content`, `message`) inside a JSON
/// payload object before sending through an external messaging transport.
pub fn degrade_outbound_payload(payload: &Value) -> Value {
    let Some(obj) = payload.as_object() else {
        return payload.clone();
    };
    let mut next = obj.clone();
    for key in ["text", "body", "content", "message"] {
        if let Some(raw) = next.get(key).and_then(Value::as_str) {
            let degraded = render_plain_fallback(raw);
            if degraded != raw {
                next.insert(key.to_owned(), Value::String(degraded));
            }
        }
    }
    Value::Object(next)
}

/// Degrade text fields ONLY when `tool_name` is a recognized outbound messaging/notification tool;
/// leaves all other MCP tool arguments verbatim.
pub fn degrade_recognized_mcp_tool_args(tool_name: &str, args: &Value) -> Value {
    if !is_recognized_outbound_message_tool(tool_name) {
        return args.clone();
    }
    degrade_outbound_payload(args)
}

/// Convert a validated `ChartSpec` into a readable "title + label: value" text list.
pub fn chart_fallback_text(spec: &ChartSpec) -> String {
    let mut lines = Vec::new();
    if let Some(title) = spec
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(sub) = spec
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("{title}（{sub}）"));
        } else {
            lines.push(title.to_owned());
        }
    }

    let unit = spec.unit.as_deref();
    match spec.chart_type {
        ChartType::Stat => {
            if let Some(items) = &spec.items {
                lines.push(stat_tiles_fallback_text(items));
            }
        }
        ChartType::Gauge => {
            if let Some(val) = spec.value {
                let label = spec
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("当前值");
                let min = spec.min.unwrap_or(0.0);
                let max = spec.max.unwrap_or(100.0);
                lines.push(format!(
                    "- {label}：{}（范围 {}–{}）",
                    format_value_with_unit(val, unit),
                    format_number(min),
                    format_number(max)
                ));
            }
        }
        ChartType::Scatter => {
            if let Some(points) = &spec.points {
                for (idx, pt) in points.iter().enumerate() {
                    let label = pt
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("#{}", idx + 1));
                    let group_suffix = pt
                        .group
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|g| format!(" [{g}]"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "- {label}{group_suffix}：({}, {})",
                        format_number(pt.x),
                        format_number(pt.y)
                    ));
                }
            }
        }
        ChartType::Radar => {
            if let (Some(indicators), Some(series)) = (&spec.indicators, &spec.series) {
                for s in series {
                    if series.len() > 1 {
                        lines.push(format!("{}:", s.name));
                    }
                    for (ind, val) in indicators.iter().zip(s.values.iter()) {
                        lines.push(format!(
                            "- {}：{} / {}",
                            ind.name,
                            format_value_with_unit(*val, unit),
                            format_number(ind.max)
                        ));
                    }
                }
            }
        }
        _ => {
            if let Some(data) = &spec.data {
                for datum in data {
                    let note_suffix = datum
                        .note
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|n| format!("（{n}）"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "- {}：{}{note_suffix}",
                        datum.label,
                        format_value_with_unit(datum.value, unit)
                    ));
                }
            } else if let (Some(categories), Some(series)) = (&spec.categories, &spec.series) {
                if series.len() == 1 {
                    let s = &series[0];
                    for (cat, val) in categories.iter().zip(s.values.iter()) {
                        lines.push(format!("- {cat}：{}", format_value_with_unit(*val, unit)));
                    }
                } else {
                    for s in series {
                        lines.push(format!("{}:", s.name));
                        for (cat, val) in categories.iter().zip(s.values.iter()) {
                            lines
                                .push(format!("  - {cat}：{}", format_value_with_unit(*val, unit)));
                        }
                    }
                }
            }
        }
    }

    lines.join("\n")
}

/// Convert `StatItem` entries into a readable "label: value" text list.
pub fn stat_tiles_fallback_text(items: &[StatItem]) -> String {
    items
        .iter()
        .map(|item| {
            let mut val_text = item.value.display_text();
            if let Some(unit) = item
                .unit
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if unit == "%" {
                    val_text.push('%');
                } else {
                    val_text.push(' ');
                    val_text.push_str(unit);
                }
            }
            let delta_suffix = item
                .delta
                .as_ref()
                .map(|d| {
                    let text = match d {
                        StatValue::Number(n) if *n > 0.0 => format!("+{}", format_number(*n)),
                        StatValue::Number(n) => format_number(*n),
                        StatValue::Text(s) => s.clone(),
                    };
                    format!("（{text}）")
                })
                .unwrap_or_default();
            let note_suffix = item
                .note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|n| format!(" - {n}"))
                .unwrap_or_default();
            format!("- {}：{val_text}{delta_suffix}{note_suffix}", item.label)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Convert a validated `DataTableSpec` into a Markdown table.
pub fn datatable_fallback_text(spec: &DataTableSpec) -> String {
    let mut lines = Vec::new();
    if let Some(title) = spec
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(title.to_owned());
    }

    let headers: Vec<String> = spec
        .columns
        .iter()
        .map(|c| escape_md_cell(&c.label))
        .collect();
    lines.push(format!("| {} |", headers.join(" | ")));

    let separators: Vec<&str> = spec
        .columns
        .iter()
        .map(|c| match effective_align(c) {
            ColumnAlign::Left => "---",
            ColumnAlign::Center => ":---:",
            ColumnAlign::Right => "---:",
        })
        .collect();
    lines.push(format!("| {} |", separators.join(" | ")));

    for row in &spec.rows {
        let cells: Vec<String> = spec
            .columns
            .iter()
            .map(|col| {
                let raw = row.get(&col.key);
                escape_md_cell(&format_table_cell(col, raw))
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
    }

    if let Some(note) = spec
        .footnote
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(note.to_owned());
    }

    lines.join("\n")
}

fn effective_align(col: &DataTableColumn) -> ColumnAlign {
    if let Some(align) = col.align {
        return align;
    }
    match col.col_type {
        DataTableCellType::Number
        | DataTableCellType::Currency
        | DataTableCellType::Percent
        | DataTableCellType::Delta
        | DataTableCellType::Ratio => ColumnAlign::Right,
        _ => ColumnAlign::Left,
    }
}

fn format_table_cell(col: &DataTableColumn, val: Option<&Value>) -> String {
    let Some(val) = val else {
        return String::new();
    };
    if val.is_null() {
        return String::new();
    }
    match col.col_type {
        DataTableCellType::Text => match val {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
        DataTableCellType::Number => val
            .as_f64()
            .map(|n| format_value_with_unit(n, col.unit.as_deref()))
            .unwrap_or_default(),
        DataTableCellType::Currency => val
            .as_f64()
            .map(|n| format_currency(n, col.currency.as_deref().unwrap_or("CNY")))
            .unwrap_or_default(),
        DataTableCellType::Percent => val
            .as_f64()
            .map(|n| format!("{}%", format_number(n)))
            .unwrap_or_default(),
        DataTableCellType::Progress => match val {
            Value::Number(n) => n
                .as_f64()
                .map(|v| format!("{}%", format_number(v)))
                .unwrap_or_default(),
            Value::Object(obj) => obj
                .get("value")
                .and_then(Value::as_f64)
                .map(|v| format!("{}%", format_number(v)))
                .unwrap_or_default(),
            _ => String::new(),
        },
        DataTableCellType::Ratio => {
            if let Some(arr) = val.as_array()
                && arr.len() == 2
                && let (Some(used), Some(total)) = (arr[0].as_f64(), arr[1].as_f64())
            {
                let fmt = |v: f64| {
                    if let Some(cur) = col.currency.as_deref() {
                        format_currency(v, cur)
                    } else {
                        format_value_with_unit(v, col.unit.as_deref())
                    }
                };
                if total == 0.0 {
                    fmt(used)
                } else {
                    format!("{} / {}", fmt(used), fmt(total))
                }
            } else {
                String::new()
            }
        }
        DataTableCellType::Badge => match val {
            Value::String(s) => s.clone(),
            Value::Object(obj) => obj
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            _ => String::new(),
        },
        DataTableCellType::Delta => val
            .as_f64()
            .map(|n| {
                let prefix = if n > 0.0 { "+" } else { "" };
                format!("{prefix}{}", format_value_with_unit(n, col.unit.as_deref()))
            })
            .unwrap_or_default(),
    }
}

fn escape_md_cell(text: &str) -> String {
    text.replace('\r', "")
        .replace('\n', " ")
        .replace('|', "\\|")
}

fn format_value_with_unit(value: f64, unit: Option<&str>) -> String {
    let num = format_number(value);
    match unit.map(str::trim).filter(|s| !s.is_empty()) {
        Some("%") => format!("{num}%"),
        Some(u) => format!("{num} {u}"),
        None => num,
    }
}

fn format_currency(value: f64, currency: &str) -> String {
    let negative = value < 0.0;
    let abs = value.abs();
    let num = format_number_grouped(abs);
    let sign = if negative { "-" } else { "" };
    match currency.trim().to_ascii_uppercase().as_str() {
        "CNY" | "RMB" | "JPY" => format!("{sign}¥{num}"),
        "USD" => format!("{sign}${num}"),
        "EUR" => format!("{sign}€{num}"),
        "GBP" => format!("{sign}£{num}"),
        other => format!("{sign}{other} {num}"),
    }
}

fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let s = format!("{value:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn format_number_grouped(value: f64) -> String {
    let raw = format_number(value);
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let int_grouped: String = grouped.chars().rev().collect();
    match frac_part {
        Some(f) => format!("{int_grouped}.{f}"),
        None => int_grouped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_spec_serde_roundtrip_and_trailing_comma() {
        let raw = r#"{
            "type": "hbar",
            "title": "各设备内存容量对比",
            "unit": "GB",
            "data": [
                { "label": "Mac Studio", "value": 192, "highlight": true, },
                { "label": "MacBook Pro", "value": 64, },
            ],
        }"#;
        let spec = parse_chart_spec_str(raw).expect("valid hbar chart");
        assert_eq!(spec.version, 1);
        assert_eq!(spec.chart_type, ChartType::Hbar);
        let serialized = serde_json::to_string(&spec).expect("serialize");
        let reparsed = parse_chart_spec_str(&serialized).expect("reparse");
        assert_eq!(spec, reparsed);
    }

    #[test]
    fn chart_spec_rejects_mismatched_lengths_and_native_option() {
        let bad_series = r#"{
            "type": "line",
            "categories": ["W1", "W2", "W3"],
            "series": [{ "name": "A", "values": [1, 2] }]
        }"#;
        let err = parse_chart_spec_str(bad_series).unwrap_err();
        assert_eq!(err.code(), "rich_spec_invalid");
        assert!(err.message().contains("does not match categories length"));

        let bad_radar = r#"{
            "type": "radar",
            "indicators": [{ "name": "Speed", "max": 100 }, { "name": "Memory", "max": 100 }],
            "series": [{ "name": "Node A", "values": [80] }]
        }"#;
        let err = parse_chart_spec_str(bad_radar).unwrap_err();
        assert!(err.message().contains("does not match indicators length"));

        let native_opt = r#"{
            "type": "bar",
            "data": [{ "label": "A", "value": 1 }],
            "option": { "xAxis": {} }
        }"#;
        let err = parse_chart_spec_str(native_opt).unwrap_err();
        assert!(err.message().contains("native ECharts option"));
    }

    #[test]
    fn datatable_spec_validates_unique_keys_and_cell_types() {
        let dup_keys = r#"{
            "columns": [
                { "key": "name", "label": "工作流" },
                { "key": "name", "label": "重复列" }
            ],
            "rows": []
        }"#;
        let err = parse_datatable_spec_str(dup_keys).unwrap_err();
        assert!(err.message().contains("duplicate column key"));

        let bad_ratio = r#"{
            "columns": [{ "key": "budget", "label": "已用/预算", "type": "ratio" }],
            "rows": [{ "budget": [100] }]
        }"#;
        let err = parse_datatable_spec_str(bad_ratio).unwrap_err();
        assert!(err.message().contains("exactly 2 numbers"));

        let valid = r#"{
            "title": "周报摘要",
            "columns": [
                { "key": "workflow", "label": "工作流", "type": "text" },
                { "key": "progress", "label": "进度", "type": "progress" },
                { "key": "budget", "label": "已用 / 预算", "type": "ratio", "currency": "CNY" },
                { "key": "status", "label": "状态", "type": "badge" }
            ],
            "rows": [
                {
                    "workflow": "需求评审",
                    "progress": 92,
                    "budget": [12000, 15000],
                    "status": { "text": "正常", "tone": "success" }
                },
                {
                    "workflow": "外包联调",
                    "progress": { "value": 40, "tone": "warning" },
                    "budget": [8000, 0],
                    "status": { "text": "超支预警", "tone": "danger" }
                }
            ]
        }"#;
        let spec = parse_datatable_spec_str(valid).expect("valid datatable");
        let serialized = serde_json::to_string(&spec).expect("serialize");
        let reparsed = parse_datatable_spec_str(&serialized).expect("reparse");
        assert_eq!(spec, reparsed);

        let fallback = datatable_fallback_text(&spec);
        assert!(fallback.contains("| 工作流 | 进度 | 已用 / 预算 | 状态 |"));
        assert!(fallback.contains("¥12,000 / ¥15,000"));
        assert!(fallback.contains("| ¥8,000 |"));
    }

    #[test]
    fn fallback_handles_multi_blocks_unclosed_invalid_and_nested_fences() {
        let md = concat!(
            "以下是最新汇总：\n\n",
            "```chart\n",
            r#"{"type":"hbar","title":"内存对比","unit":"GB","data":[{"label":"M4","value":128,"highlight":true},{"label":"M2","value":64}]}"#,
            "\n```\n\n",
            "~~~datatable\n",
            r#"{"columns":[{"key":"k","label":"项"},{"key":"v","label":"值","type":"percent"}],"rows":[{"k":"完成率","v":95}]}"#,
            "\n~~~\n\n",
            "````html-preview\n",
            "<div>\n```js\nconsole.log(1)\n```\n</div>\n",
            "````\n\n",
            "```chart\n",
            "{ invalid json\n",
            "```\n\n",
            "```datatable\n",
            r#"{"columns":[{"key":"a","label":"A"}]}"#
        );

        let out = render_plain_fallback(md);
        assert!(out.contains("以下是最新汇总："));
        assert!(out.contains("内存对比"));
        assert!(out.contains("- M4：128 GB"));
        assert!(out.contains("| 项 | 值 |"));
        assert!(out.contains("| 完成率 | 95% |"));
        assert!(out.contains(HTML_PREVIEW_FALLBACK_TEXT));
        assert!(out.contains(INVALID_RICH_BLOCK_FALLBACK_TEXT));
        assert!(!out.contains("```chart"));
        assert!(!out.contains("~~~datatable"));
        assert!(!out.contains("````html-preview"));
        assert!(!out.contains("```datatable"));
    }

    #[test]
    fn non_rich_outer_fence_protects_inner_example_fences() {
        let md = "````markdown\n示例：\n```chart\n{\"type\":\"bar\",\"data\":[{\"label\":\"A\",\"value\":1}]}\n```\n````\n";
        let segs = scan_rich_markdown(md);
        assert_eq!(segs.len(), 1);
        assert!(matches!(segs[0], RichMarkdownSegment::Markdown(_)));
    }

    #[test]
    fn shared_spec016_samples_parse_roundtrip_and_degrade() {
        let samples_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../specs/016-对话富文本图表与HTML渲染/docs/samples");
        let entries = std::fs::read_dir(&samples_dir).expect("read spec016 docs/samples");

        let mut chart_count = 0usize;
        let mut table_count = 0usize;
        let mut trailing_count = 0usize;

        for entry in entries {
            let path = entry.expect("dir entry").path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let raw = std::fs::read_to_string(&path).expect("read sample");
            if name.starts_with("chart-") && name.ends_with(".json") {
                let spec = parse_chart_spec_str(&raw)
                    .unwrap_or_else(|e| panic!("failed to parse {name}: {e}"));
                let roundtrip = serde_json::to_string(&spec).expect("serialize chart");
                let reparsed = parse_chart_spec_str(&roundtrip).expect("reparse chart");
                assert_eq!(spec, reparsed, "roundtrip mismatch for {name}");
                let fallback = render_plain_fallback(&format!("```chart\n{raw}\n```"));
                assert!(!fallback.contains("```chart"), "fence leaked in {name}");
                assert!(!fallback.trim().is_empty(), "empty fallback in {name}");
                chart_count += 1;
            } else if name.starts_with("datatable-") && name.ends_with(".json") {
                let spec = parse_datatable_spec_str(&raw)
                    .unwrap_or_else(|e| panic!("failed to parse {name}: {e}"));
                let roundtrip = serde_json::to_string(&spec).expect("serialize datatable");
                let reparsed = parse_datatable_spec_str(&roundtrip).expect("reparse datatable");
                assert_eq!(spec, reparsed, "roundtrip mismatch for {name}");
                let fallback = render_plain_fallback(&format!("```datatable\n{raw}\n```"));
                assert!(!fallback.contains("```datatable"), "fence leaked in {name}");
                assert!(fallback.contains('|'), "expected markdown table in {name}");
                table_count += 1;
            } else if name.ends_with(".jsonc") {
                let spec = parse_chart_spec_str(&raw)
                    .unwrap_or_else(|e| panic!("failed to parse trailing-comma {name}: {e}"));
                assert_eq!(spec.chart_type, ChartType::Hbar);
                trailing_count += 1;
            }
        }

        assert!(
            chart_count >= 12,
            "expected at least 12 chart samples, got {chart_count}"
        );
        assert!(
            table_count >= 2,
            "expected at least 2 datatable samples, got {table_count}"
        );
        assert!(
            trailing_count >= 1,
            "expected trailing-comma sample, got {trailing_count}"
        );
    }

    #[test]
    fn degrades_recognized_mcp_message_tools_only_and_preserves_arbitrary_tools() {
        let rich_text = "汇总：\n```chart\n{\"type\":\"hbar\",\"unit\":\"GB\",\"data\":[{\"label\":\"M4\",\"value\":128}]}\n```\n```html-preview\n<div>hi</div>\n```";
        let args = serde_json::json!({ "text": rich_text, "chatId": "c1" });

        let degraded = degrade_recognized_mcp_tool_args("custom:send_message", &args);
        let text = degraded["text"].as_str().unwrap();
        assert!(text.contains("- M4：128 GB"));
        assert!(text.contains(HTML_PREVIEW_FALLBACK_TEXT));
        assert!(!text.contains("```chart"));
        assert!(!text.contains("```html-preview"));

        // Arbitrary non-messaging MCP tool MUST NOT have its arguments altered
        let untouched = degrade_recognized_mcp_tool_args("fs:write_file", &args);
        assert_eq!(untouched, args);
    }

    #[test]
    fn normalizes_loose_delta_tone_and_datatable_tones_without_failing() {
        let stat_raw = r#"{
            "type": "stat",
            "title": "Token 用量",
            "items": [
                {"label": "总 Tokens", "value": 2317000, "delta": "+51.9%", "deltaTone": "warning"},
                {"label": "调用次数", "value": 95, "delta": "+12", "deltaTone": "up"},
                {"label": "缓存命中", "value": "42%", "delta": "0", "deltaTone": "info"},
                {"label": "推理", "value": 14432, "delta": null, "deltaTone": "unexpected"},
                {"label": "均耗", "value": 24389, "deltaTone": null}
            ]
        }"#;
        let spec = parse_chart_spec_str(stat_raw).expect("loose deltaTone should parse");
        let tones: Vec<Option<DeltaTone>> = spec
            .items
            .unwrap()
            .into_iter()
            .map(|it| it.delta_tone)
            .collect();
        assert_eq!(
            tones,
            vec![
                Some(DeltaTone::Negative),
                Some(DeltaTone::Positive),
                Some(DeltaTone::Neutral),
                None,
                None,
            ]
        );

        let dt_raw = r#"{
            "columns": [
                {"key": "prog", "label": "进度", "type": "progress"},
                {"key": "status", "label": "状态", "type": "badge"}
            ],
            "rows": [
                {"prog": {"value": 80, "tone": "positive"}, "status": {"text": "异常", "tone": "error"}},
                {"prog": {"value": 40, "tone": "custom"}, "status": {"text": "待办", "tone": null}}
            ]
        }"#;
        assert!(parse_datatable_spec_str(dt_raw).is_ok());
        assert_eq!(
            SemanticTone::from_loose_str("positive"),
            Some(SemanticTone::Success)
        );
        assert_eq!(
            SemanticTone::from_loose_str("error"),
            Some(SemanticTone::Danger)
        );
        assert_eq!(SemanticTone::from_loose_str("unknown"), None);
    }
}
