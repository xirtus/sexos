// SPDX-License-Identifier: GPL-3.0-only
//! Embedded ODF chart documents. Each chart object also stores the engine's model
//! as an extension so chart variants and series options survive an editing round trip.
use crate::ods::{escape, to_odf};
use gridcraft_engine::model::{Chart, ChartKind};
use std::fmt::Write;

pub(super) fn object(chart: &Chart, path: &str) -> String {
    let a = &chart.anchor;
    format!(
        r#"<draw:frame svg:x="{}in" svg:y="{}in" svg:width="{}in" svg:height="{}in"><draw:object xlink:href="./{path}" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/></draw:frame>"#,
        a.dx / 96.0, a.dy / 96.0, a.width / 96.0, a.height / 96.0
    )
}

fn class(kind: ChartKind) -> &'static str {
    use ChartKind::*;
    match kind {
        ColumnClustered | ColumnStacked | ColumnStacked100 | BarClustered | BarStacked | BarStacked100 => "chart:bar",
        Line | LineMarkers | LineStacked => "chart:line",
        Pie => "chart:circle",
        Doughnut => "chart:ring",
        Area | AreaStacked | AreaStacked100 => "chart:area",
        Scatter | ScatterLines => "chart:scatter",
        Bubble => "chart:bubble",
        Radar => "chart:radar",
        Stock => "chart:stock",
        Combo => "chart:bar",
        Histogram => "se:histogram",
        Waterfall => "se:waterfall",
        Funnel => "se:funnel",
        Treemap => "se:treemap",
        Sunburst => "se:sunburst",
        BoxWhisker => "se:box-whisker",
    }
}

// Chart data addresses use ODF range syntax without OpenFormula's brackets.
fn address(reference: &str) -> Option<String> {
    let formula = to_odf(reference);
    Some(escape(formula.strip_prefix("of:=[")?.strip_suffix(']')?))
}

pub(super) fn document(chart: &Chart) -> String {
    use ChartKind::*;
    let vertical = matches!(chart.kind, BarClustered | BarStacked | BarStacked100);
    let percent = matches!(chart.kind, ColumnStacked100 | BarStacked100 | AreaStacked100);
    let stacked = percent || matches!(chart.kind, ColumnStacked | BarStacked | AreaStacked | LineStacked);
    let symbols = if chart.kind == LineMarkers { r#" chart:symbol-type="automatic""# } else { "" };
    let lines = match chart.kind {
        Scatter => r#" chart:lines="false""#,
        ScatterLines => r#" chart:lines="true""#,
        _ => "",
    };
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:chart="urn:oasis:names:tc:opendocument:xmlns:chart:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:se="urn:sexos:spreadeagle:chart:1.0" office:version="1.3"><office:automatic-styles><style:style style:name="plot" style:family="chart"><style:chart-properties chart:vertical="{vertical}" chart:stacked="{stacked}" chart:percentage="{percent}"{symbols}{lines}/></style:style></office:automatic-styles><office:body><office:chart><chart:chart chart:class="{}" xlink:type="simple" xlink:href="..">"#,
        class(chart.kind)
    );
    if let Some(title) = &chart.title {
        let _ = write!(xml, "<chart:title><text:p>{}</text:p></chart:title>", escape(title));
    }
    xml.push_str(r#"<chart:plot-area chart:style-name="plot">"#);
    if let Some(categories) = chart.series.first().and_then(|s| s.categories.as_deref()).and_then(address) {
        let _ = write!(xml, r#"<chart:axis chart:dimension="x" chart:name="x"><chart:categories table:cell-range-address="{categories}"/></chart:axis>"#);
    }
    for series in &chart.series {
        let kind = series.kind.unwrap_or(chart.kind);
        let _ = write!(xml, r#"<chart:series chart:class="{}""#, class(kind));
        if let Some(values) = address(&series.values) {
            let _ = write!(xml, r#" chart:values-cell-range-address="{values}""#);
        }
        if let Some(label) = series.name.as_deref().and_then(address) {
            let _ = write!(xml, r#" chart:label-cell-address="{label}""#);
        }
        xml.push_str("/>");
    }
    xml.push_str("</chart:plot-area></chart:chart></office:chart></office:body></office:document-content>");
    xml
}
