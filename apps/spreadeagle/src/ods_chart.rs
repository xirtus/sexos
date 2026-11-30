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
        a.dx / 96.0,
        a.dy / 96.0,
        a.width / 96.0,
        a.height / 96.0
    )
}

fn class(kind: ChartKind) -> &'static str {
    use ChartKind::*;
    match kind {
        ColumnClustered | ColumnStacked | ColumnStacked100 | BarClustered | BarStacked
        | BarStacked100 => "chart:bar",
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
    let percent = matches!(
        chart.kind,
        ColumnStacked100 | BarStacked100 | AreaStacked100
    );
    let stacked = percent
        || matches!(
            chart.kind,
            ColumnStacked | BarStacked | AreaStacked | LineStacked
        );
    let symbols = if chart.kind == LineMarkers {
        r#" chart:symbol-type="automatic""#
    } else {
        ""
    };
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
        let _ = write!(
            xml,
            "<chart:title><text:p>{}</text:p></chart:title>",
            escape(title)
        );
    }
    let position = match chart.legend {
        LegendPos::None => None,
        LegendPos::Bottom => Some("bottom"),
        LegendPos::Top => Some("top"),
        LegendPos::Left => Some("start"),
        LegendPos::Right => Some("end"),
    };
    if let Some(position) = position {
        let _ = write!(xml, r#"<chart:legend chart:legend-position="{position}"/>"#);
    }
    xml.push_str(r#"<chart:plot-area chart:style-name="plot">"#);
    if let Some(categories) = chart
        .series
        .first()
        .and_then(|s| s.categories.as_deref())
        .and_then(address)
    {
        let _ = write!(
            xml,
            r#"<chart:axis chart:dimension="x" chart:name="x"><chart:categories table:cell-range-address="{categories}"/></chart:axis>"#
        );
    }
    for series in &chart.series {
        let kind = series.kind.unwrap_or(chart.kind);
        let _ = write!(xml, r#"<chart:series chart:class="{}""#, class(kind));
        let values = if kind == Bubble {
            series.bubble_sizes.as_deref()
        } else {
            Some(series.values.as_str())
        };
        if let Some(values) = values.and_then(address) {
            let _ = write!(xml, r#" chart:values-cell-range-address="{values}""#);
        }
        if let Some(label) = series.name.as_deref().and_then(address) {
            let _ = write!(xml, r#" chart:label-cell-address="{label}""#);
        }
        xml.push('>');
        // ODF 1.3 §11.13: bubble size is the series value, followed by Y and X domains.
        let domains = [
            (kind == Bubble).then_some(series.values.as_str()),
            if matches!(kind, Bubble | Scatter | ScatterLines) {
                series.categories.as_deref()
            } else {
                None
            },
        ];
        for domain in domains.into_iter().flatten().filter_map(address) {
            let _ = write!(
                xml,
                r#"<chart:domain table:cell-range-address="{domain}"/>"#
            );
        }
        xml.push_str("</chart:series>");
    }
    xml.push_str(
        "</chart:plot-area></chart:chart></office:chart></office:body></office:document-content>",
    );
    xml
}

use crate::ods::{attr, reference};
use gridcraft_engine::model::{Anchor, LegendPos, Series};
use quick_xml::events::Event;
use std::collections::HashMap;
use std::io::{Read, Seek};

pub(super) fn read_object<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    href: &str,
    anchor: Anchor,
    id: u32,
) -> Option<Chart> {
    let path = href
        .strip_prefix("./")
        .unwrap_or(href)
        .trim_end_matches('/');
    // ODF references use IRIs. LibreOffice commonly names objects "Object 1".
    let mut decoded = Vec::new();
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            decoded.push((hi * 16 + lo) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    if path.contains([':', '\\']) || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    let mut xml = String::new();
    zip.by_name(&format!("{path}/content.xml"))
        .ok()?
        .read_to_string(&mut xml)
        .ok()?;
    if let Ok(file) = zip.by_name(&format!("{path}/spreadeagle.json")) {
        if let Ok(mut chart) = serde_json::from_reader::<_, Chart>(file) {
            // An external editor may update the standard chart but leave the extension intact.
            if document(&chart) == xml {
                chart.anchor = Anchor {
                    mode: chart.anchor.mode,
                    ..anchor
                };
                return Some(chart);
            }
        }
    }
    parse_document(&xml, anchor, id)
}

#[derive(Default, Clone, Copy)]
struct Plot {
    vertical: bool,
    stacked: bool,
    percent: bool,
    markers: bool,
    lines: bool,
}

impl Plot {
    fn kind(self, class: &str) -> Option<ChartKind> {
        use ChartKind::*;
        Some(match class.rsplit(':').next()? {
            "bar" => match (self.vertical, self.percent, self.stacked) {
                (true, true, _) => BarStacked100,
                (true, _, true) => BarStacked,
                (true, _, _) => BarClustered,
                (_, true, _) => ColumnStacked100,
                (_, _, true) => ColumnStacked,
                _ => ColumnClustered,
            },
            "area" if self.percent => AreaStacked100,
            "area" if self.stacked => AreaStacked,
            "area" => Area,
            "line" if self.stacked => LineStacked,
            "line" if self.markers => LineMarkers,
            "line" => Line,
            "scatter" if self.lines => ScatterLines,
            "scatter" => Scatter,
            "bubble" => Bubble,
            "circle" => Pie,
            "ring" => Doughnut,
            "radar" | "filled-radar" => Radar,
            "stock" => Stock,
            "histogram" => Histogram,
            "waterfall" => Waterfall,
            "funnel" => Funnel,
            "treemap" => Treemap,
            "sunburst" => Sunburst,
            "box-whisker" => BoxWhisker,
            _ => return None,
        })
    }
}

pub(super) fn parse_document(xml: &str, anchor: Anchor, id: u32) -> Option<Chart> {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut styles = HashMap::new();
    let mut style = None;
    let mut plot = Plot::default();
    let mut class = None;
    let mut series = Vec::new();
    let mut current = Series::default();
    let mut series_class = None;
    let mut domains = Vec::new();
    let mut inherited = HashMap::<ChartKind, Vec<String>>::new();
    let mut categories = None;
    let mut source = None;
    let mut title = String::new();
    let mut in_title = false;
    let mut in_plot = false;
    let mut legend = LegendPos::None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => match e.local_name().as_ref() {
                b"style" => style = attr(&e, b"name"),
                b"chart-properties" => {
                    if let Some(name) = style.as_ref() {
                        let flag = |k| attr(&e, k).is_some_and(|v| v == "true" || v == "1");
                        styles.insert(
                            name.clone(),
                            Plot {
                                vertical: flag(b"vertical"),
                                stacked: flag(b"stacked"),
                                percent: flag(b"percentage"),
                                lines: flag(b"lines"),
                                markers: attr(&e, b"symbol-type").is_some_and(|v| v != "none"),
                            },
                        );
                    }
                }
                b"chart" if attr(&e, b"class").is_some() => class = attr(&e, b"class"),
                b"title" if !in_plot => in_title = true,
                b"legend" => {
                    legend = match attr(&e, b"legend-position").as_deref() {
                        Some("start") => LegendPos::Left,
                        Some("top") => LegendPos::Top,
                        Some("bottom") => LegendPos::Bottom,
                        _ => LegendPos::Right,
                    }
                }
                b"plot-area" => {
                    in_plot = true;
                    plot = attr(&e, b"style-name")
                        .and_then(|s| styles.get(&s).copied())
                        .unwrap_or_default();
                    source = attr(&e, b"cell-range-address").as_deref().map(reference);
                }
                b"categories" => {
                    categories = attr(&e, b"cell-range-address").as_deref().map(reference)
                }
                b"series" => {
                    series_class = attr(&e, b"class");
                    current = Series {
                        values: attr(&e, b"values-cell-range-address")
                            .as_deref()
                            .map(reference)
                            .unwrap_or_default(),
                        name: attr(&e, b"label-cell-address").as_deref().map(reference),
                        ..Default::default()
                    };
                    domains.clear();
                }
                b"domain" => {
                    if let Some(range) = attr(&e, b"cell-range-address") {
                        domains.push(reference(&range));
                    }
                }
                _ => {}
            },
            Event::Text(text) if in_title => {
                title.push_str(&text.xml_content(quick_xml::XmlVersion::Implicit1_0).ok()?)
            }
            Event::GeneralRef(entity) if in_title => {
                let value = format!("&{};", entity.decode().ok()?);
                title.push_str(&quick_xml::escape::unescape(&value).ok()?);
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"style" => style = None,
                b"title" => in_title = false,
                b"plot-area" => in_plot = false,
                b"series" => {
                    let kind = plot.kind(series_class.as_deref().or(class.as_deref())?)?;
                    if !domains.is_empty() {
                        inherited.insert(kind, domains.clone());
                    }
                    let ranges = inherited.get(&kind).map(Vec::as_slice).unwrap_or_default();
                    current.categories = match kind {
                        ChartKind::Scatter | ChartKind::ScatterLines => ranges.first().cloned(),
                        ChartKind::Bubble => {
                            current.bubble_sizes = Some(std::mem::take(&mut current.values));
                            current.values = ranges.first().cloned().unwrap_or_default();
                            ranges.get(1).cloned()
                        }
                        _ => categories.clone(),
                    };
                    current.kind = Some(kind);
                    series.push(std::mem::take(&mut current));
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    let mut kind = plot.kind(class.as_deref()?)?;
    if series.iter().any(|s| s.kind != Some(kind)) {
        kind = ChartKind::Combo;
    } else {
        for s in &mut series {
            s.kind = None;
        }
    }
    Some(Chart {
        id,
        kind,
        anchor,
        title: (!title.is_empty()).then_some(title),
        series,
        legend,
        data_labels: false,
        data_table: None,
        gridlines: true,
        style: 1,
        hole_size: 75,
        first_slice_angle: 0,
        x_title: None,
        y_title: None,
        source,
        by_rows: false,
        pivot: None,
    })
}
