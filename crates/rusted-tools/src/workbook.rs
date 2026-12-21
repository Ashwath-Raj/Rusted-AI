//! Bounded, literal clipboard data and read-only inspection of saved documents.
use crate::schema::ValidatedHttpsUrl;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read};
use zip::ZipArchive;

const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const CHART: &str = "urn:oasis:names:tc:opendocument:xmlns:chart:1.0";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
/// Upper bound for a compact single-series workbook.
pub const LIMIT: usize = 1024 * 1024;

/// Supported read-back formats in the handler's advertised order.
pub fn extension(mimes: &str) -> Option<&'static str> {
    mimes.split(';').find_map(|mime| match mime {
        "application/x-gnumeric" => Some("gnumeric"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("ods"),
        _ => None,
    })
}

/// Readable workbook formats. No templates, paths, options or macro suffixes.
pub fn valid_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(stem, ext)| {
        matches!(ext, "ods" | "gnumeric")
            && stem.len() <= 60
            && stem.starts_with(|c: char| c.is_ascii_alphanumeric())
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

/// Each input is separate so that there is a new observation and decision
/// between the clipboard, pointer, file field and confirmation operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    /// Paste the selected literal rows into a focused document.
    Paste {
        /// Exact browser evidence.
        series: Box<Series>,
    },
    /// Drag across a currently empty region in screen coordinates.
    Drag {
        /// Start and end points.
        bounds: [i32; 4],
    },
    /// Replace the focused filename.
    Fill {
        /// Current field digest.
        handle: String,
    },
    /// Accept the re-read filename in a file chooser.
    Confirm {
        /// Current field digest.
        handle: String,
    },
}
impl Input {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Paste { series } => series.valid(),
            Self::Drag {
                bounds: [x, y, r, b],
            } => *x >= 0 && *y >= 0 && x < r && y < b && *r < 16384 && *b < 16384,
            Self::Fill { handle } | Self::Confirm { handle } => {
                handle.len() == 64 && handle.bytes().all(|b| b.is_ascii_hexdigit())
            }
        }
    }
}

/// An exact slice of a copied public table, bound to the proposal before approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Series {
    /// Heading of the category column.
    pub category: String,
    /// Heading of the numeric column, including units when present.
    pub measure: String,
    /// Paired category and decimal cells in source order.
    pub rows: Vec<(String, String)>,
    /// Public page opened by the task.
    pub source: String,
}

fn literal(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 90
        && s.trim() == s
        && !s.chars().any(char::is_control)
        && !s.starts_with(['=', '@', '+', '-', '\'', '"'])
        && !s.contains('"')
}
/// Plain finite decimal data. No formulas, expressions or locale guesses.
pub fn numeric(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 20
        && s.bytes().all(|b| b.is_ascii_digit() || b".-".contains(&b))
        && s.parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n.abs() < 1e15)
}
impl Series {
    /// Reject non-literal clipboard data before approval.
    pub fn valid(&self) -> bool {
        literal(&self.category)
            && literal(&self.measure)
            && (3..=10).contains(&self.rows.len())
            && self.source.len() <= 300
            && ValidatedHttpsUrl::new(self.source.clone()).is_ok()
            && self.rows.iter().enumerate().all(|(i, (name, value))| {
                literal(name) && numeric(value) && !self.rows[..i].iter().any(|r| &r.0 == name)
            })
    }
    /// Plain text selection for a GUI paste into the active grid.
    pub fn selection(&self) -> Result<String, String> {
        if !self.valid() {
            return Err("Invalid or unsafe series".into());
        }
        let mut text = format!("{}\t{}", self.category, self.measure);
        for (label, value) in &self.rows {
            text.push_str(&format!("\n{label}\t{value}"));
        }
        Ok(text)
    }

    /// Verify the reopened data, the referenced embedded chart and the actual
    /// category/value ranges. Do not trust a rendered image or success status.
    pub fn verify(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > LIMIT || !self.valid() {
            return Err("Invalid workbook bounds".into());
        }
        if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut xml = String::new();
            let mut reader = flate2::bufread::GzDecoder::new(bytes);
            reader
                .by_ref()
                .take((LIMIT + 1) as u64)
                .read_to_string(&mut xml)
                .map_err(|e| e.to_string())?;
            if xml.len() > LIMIT || !reader.into_inner().is_empty() {
                return Err("Invalid compressed XML bounds".into());
            }
            return self.verify_xml(&xml);
        }
        let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        if zip.len() > 80 || part(&mut zip, "mimetype")? != MIME {
            return Err("Unexpected workbook structure".into());
        }
        let content = part(&mut zip, "content.xml")?;
        let doc = parse(&content)?;
        let table = doc
            .descendants()
            .find(|n| n.has_tag_name((TABLE, "table")))
            .ok_or("Missing sheet")?;
        let sheet = table
            .attribute((TABLE, "name"))
            .ok_or("Missing sheet name")?;
        let mut rows = table
            .children()
            .filter(|n| n.has_tag_name((TABLE, "table-row")));
        for i in 0..=self.rows.len() {
            let row = rows.next().ok_or("Missing data row")?;
            let mut cells = row
                .children()
                .filter(|n| n.has_tag_name((TABLE, "table-cell")));
            let a = cells.next().ok_or("Missing label")?;
            let b = cells.next().ok_or("Missing value")?;
            if [a, b].iter().any(|n| {
                n.has_attribute((TABLE, "formula"))
                    || n.has_attribute((TABLE, "number-columns-repeated"))
            }) {
                return Err("Unexpected computed or repeated cell".into());
            }
            let label = if i == 0 {
                &self.category
            } else {
                &self.rows[i - 1].0
            };
            if cell_text(a) != *label {
                return Err("Saved row label differs from evidence".into());
            }
            if i == 0 {
                if cell_text(b) != self.measure {
                    return Err("Metric header changed".into());
                }
            } else {
                let number = b
                    .attribute((OFFICE, "value"))
                    .and_then(|s| s.parse::<f64>().ok());
                if number != self.rows[i - 1].1.parse().ok() {
                    return Err("Saved number differs from evidence".into());
                }
            }
        }
        // New GUI pastes carry only data. If an older workbook includes
        // a source row, it must agree with the immutable approval.
        for row in rows {
            let text = cell_text(row);
            if !text.trim().is_empty() && text.trim() != self.source {
                return Err("Unexpected data after the observed rows".into());
            }
        }
        let href = table
            .descendants()
            .find(|n| n.has_tag_name((DRAW, "object")))
            .and_then(|n| n.attribute(("http://www.w3.org/1999/xlink", "href")))
            .ok_or("No chart object anchored to sheet")?;
        let key = href.trim_start_matches("./").replace("%20", " ");
        if key.is_empty() || key.contains(['/', '\\', ':']) || key.contains("..") {
            return Err("Nonlocal object reference".into());
        }
        let chart = part(&mut zip, &format!("{key}/content.xml"))?;
        let drawing = parse(&chart)?;
        let root = drawing
            .descendants()
            .find(|n| n.has_tag_name((CHART, "chart")))
            .ok_or("Missing chart")?;
        let class = root
            .attribute((CHART, "class"))
            .ok_or("Missing chart type")?;
        let end = self.rows.len() + 1;
        for (name, namespace, attribute, col) in [
            ("series", CHART, "values-cell-range-address", "B"),
            ("categories", TABLE, "cell-range-address", "A"),
        ] {
            let expected = format!("{sheet}.{col}2:.{col}{end}");
            let full = expected.replace(":.", &format!(":{sheet}."));
            if !root
                .descendants()
                .filter(|n| n.has_tag_name((CHART, name)))
                .filter_map(|n| n.attribute((namespace, attribute)))
                .any(|value| {
                    let actual = value.replace(['$', '\''], "");
                    actual == expected || actual == full
                })
            {
                return Err(format!("Chart {name} does not reference {expected}"));
            }
        }
        Ok(format!(
            "{class} linked to {sheet}.A2:B{end}, {} rows verified",
            self.rows.len()
        ))
    }
    // Native gzip XML is a read-only file format, independent of the chosen
    // desktop entry. Require literal cells and both vectors in the same plot.
    fn verify_xml(&self, xml: &str) -> Result<String, String> {
        const NS: &str = "http://www.gnumeric.org/v10.dtd";
        let doc = parse(xml)?;
        let workbook = doc.root_element();
        if !workbook.has_tag_name((NS, "Workbook")) {
            return Err("Unexpected document".into());
        }
        let sheet = workbook
            .children()
            .find(|n| n.has_tag_name((NS, "Sheets")))
            .and_then(|p| p.children().find(|n| n.has_tag_name((NS, "Sheet"))))
            .ok_or("Missing worksheet")?;
        let name = sheet
            .children()
            .find(|n| n.has_tag_name((NS, "Name")))
            .and_then(|n| n.text())
            .ok_or("Missing worksheet name")?;
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err("Unsupported sheet reference".into());
        }
        let cells = sheet
            .children()
            .find(|n| n.has_tag_name((NS, "Cells")))
            .ok_or("Missing cells")?;
        let mut seen = std::collections::BTreeSet::new();
        for cell in cells.children().filter(|n| n.is_element()) {
            let row = cell
                .attribute("Row")
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or("Invalid row")?;
            let col = cell.attribute("Col").ok_or("Missing column")?;
            if !cell.has_tag_name((NS, "Cell"))
                || !seen.insert((row, col))
                || cell.has_attribute("ExprID")
                || cell.children().any(|n| n.is_element())
            {
                return Err("Unexpected cell".into());
            }
            let text = cell.text().ok_or("Empty cell")?;
            let ok = match (row, col, cell.attribute("ValueType")) {
                (0, "0", Some("60")) => text == self.category,
                (0, "1", Some("60")) => text == self.measure,
                (i, "0", Some("60")) if i > 0 => self.rows.get(i - 1).is_some_and(|p| p.0 == text),
                (i, "1", Some("40")) if i > 0 => self
                    .rows
                    .get(i - 1)
                    .is_some_and(|p| p.1.parse::<f64>().ok() == text.parse().ok()),
                _ => false,
            };
            if !ok {
                return Err(format!(
                    "Unexpected value or type at row {row}, column {col}"
                ));
            }
        }
        let end = self.rows.len() + 1;
        if seen.len() != 2 * end {
            return Err("Incomplete data".into());
        }
        let graph = sheet
            .children()
            .find(|n| n.has_tag_name((NS, "Objects")))
            .and_then(|p| {
                p.children()
                    .find(|n| n.has_tag_name((NS, "SheetObjectGraph")))
            })
            .ok_or("No embedded chart")?;
        let mut parent = graph;
        for role in ["Graph", "Chart", "Plot", "Series"] {
            let mut matches = parent.children().filter(|n| {
                n.has_tag_name("GogObject")
                    && if role == "Graph" {
                        n.attribute("type") == Some("GogGraph")
                    } else {
                        n.attribute("role") == Some(role)
                    }
            });
            parent = matches.next().ok_or("Missing chart component")?;
            if matches.next().is_some() {
                return Err("Ambiguous chart data".into());
            }
        }
        let class = parent
            .parent()
            .and_then(|n| n.attribute("type"))
            .ok_or("Missing plot type")?;
        let data = parent
            .children()
            .find(|n| n.has_tag_name("data"))
            .ok_or("Missing plot data")?;
        for (id, range, kind) in [
            ("-1", "$B$1".into(), "GnmGODataScalar"),
            ("0", format!("$A$2:$A${end}"), "GnmGODataVector"),
            ("1", format!("$B$2:$B${end}"), "GnmGODataVector"),
        ] {
            let mut axes = data
                .children()
                .filter(|n| n.has_tag_name("dimension") && n.attribute("id") == Some(id));
            let axis = axes.next().ok_or("Missing plot dimension")?;
            if axes.next().is_some()
                || axis.attribute("type") != Some(kind)
                || axis.text() != Some(format!("{name}!{range}").as_str())
            {
                return Err("Plot references differ from approved data".into());
            }
        }
        Ok(format!(
            "{class} linked to {name}.A2:B{end}, {} rows verified",
            self.rows.len()
        ))
    }
}
fn cell_text(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect()
}
fn parse(xml: &str) -> Result<roxmltree::Document<'_>, String> {
    roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 40000,
            allow_dtd: false,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}
fn part(zip: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<String, String> {
    let mut text = String::new();
    zip.by_name(name)
        .map_err(|e| e.to_string())?
        .take((LIMIT + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > LIMIT {
        return Err("Oversized workbook entry".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    fn sample() -> Series {
        Series {
            category: "A & B".into(),
            measure: "Count < threshold".into(),
            rows: vec![
                ("North".into(), "12".into()),
                ("South".into(), "3.1".into()),
                ("East".into(), "-40".into()),
            ],
            source: "https://example.org/report".into(),
        }
    }
    #[test]
    fn selection_is_literal_text_only() -> Result<(), String> {
        let text = sample().selection()?;
        assert_eq!(
            text,
            "A & B\tCount < threshold\nNorth\t12\nSouth\t3.1\nEast\t-40"
        );
        assert!(sample().verify(text.as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn native_chart_must_reference_the_approved_cells() -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<Workbook xmlns="http://www.gnumeric.org/v10.dtd"><Sheets><Sheet><Name>Tab</Name><Cells>
        <Cell Row="0" Col="0" ValueType="60">A &amp; B</Cell><Cell Row="0" Col="1" ValueType="60">Count &lt; threshold</Cell>
        <Cell Row="1" Col="0" ValueType="60">North</Cell><Cell Row="1" Col="1" ValueType="40">12</Cell>
        <Cell Row="2" Col="0" ValueType="60">South</Cell><Cell Row="2" Col="1" ValueType="40">3.1</Cell>
        <Cell Row="3" Col="0" ValueType="60">East</Cell><Cell Row="3" Col="1" ValueType="40">-40</Cell>
        </Cells><Objects><SheetObjectGraph><GogObject xmlns="" type="GogGraph"><GogObject role="Chart">
        <GogObject role="Plot" type="GogBarColPlot"><GogObject role="Series"><data>
        <dimension id="-1" type="GnmGODataScalar">Tab!$B$1</dimension>
        <dimension id="0" type="GnmGODataVector">Tab!$A$2:$A$4</dimension>
        <dimension id="1" type="GnmGODataVector">Tab!$B$2:$B$4</dimension>
        </data></GogObject></GogObject></GogObject></GogObject></SheetObjectGraph></Objects></Sheet></Sheets></Workbook>"#;
        let s = sample();
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(xml.as_bytes())?;
        let mut bytes = gzip.finish()?;
        assert!(s.verify(&bytes)?.contains("Tab.A2:B4"));
        bytes.push(0);
        assert!(s.verify(&bytes).is_err());
        for (old, new) in [
            ("$A$2", "$A$1"),
            ("$B$4", "$B$3"),
            ("Tab!", "Other!"),
            ("Series", "Unused"),
            ("3.1", "5.3"),
            ("North", "=1+1"),
            ("ValueType", "ExprID"),
        ] {
            assert!(s.verify_xml(&xml.replace(old, new)).is_err(), "{old}");
        }
        Ok(())
    }

    #[test]
    fn reject_formulas_duplicate_labels_and_unbounded_archives() {
        let mut s = sample();
        s.rows[0].1 = "1+1".into();
        assert!(s.selection().is_err());
        s = sample();
        s.rows[0].0 = "=SUM(2)".into();
        assert!(s.selection().is_err());
        s.rows[0].0 = "East".into();
        assert!(!s.valid());
        assert!(sample().verify(&vec![0; LIMIT + 1]).is_err());
        assert!(parse("<!DOCTYPE x [<!ENTITY a 'a'>]><x>&a;</x>").is_err());
    }

    fn with_chart(end: usize, source: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let content = format!(
            r#"<table:table xmlns:table="{TABLE}" xmlns:office="{OFFICE}" table:name="Data">
<table:table-row><table:table-cell>A &amp; B</table:table-cell><table:table-cell>Count &lt; threshold</table:table-cell></table:table-row>
<table:table-row><table:table-cell>North</table:table-cell><table:table-cell office:value="12"/></table:table-row>
<table:table-row><table:table-cell>South</table:table-cell><table:table-cell office:value="3.1"/></table:table-row>
<table:table-row><table:table-cell>East</table:table-cell><table:table-cell office:value="-40"/></table:table-row>
<table:table-row><table:table-cell>{source}</table:table-cell></table:table-row>
<draw:object xmlns:draw="{DRAW}" xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="./Figure%201"/></table:table>"#
        );
        let chart = format!(
            r#"<chart:chart xmlns:chart="{CHART}" xmlns:table="{TABLE}" chart:class="chart:bar"><chart:series chart:values-cell-range-address="Data.B2:.B{end}"/><chart:categories table:cell-range-address="Data.A2:.A4"/></chart:chart>"#
        );
        let mut file = ZipWriter::new(Cursor::new(Vec::new()));
        for (key, data) in [
            ("mimetype", MIME),
            ("content.xml", &content),
            ("Figure 1/content.xml", &chart),
        ] {
            file.start_file(
                key,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )?;
            file.write_all(data.as_bytes())?;
        }
        Ok(file.finish()?.into_inner())
    }
    #[test]
    fn reference_and_values_and_citation_must_all_match() -> Result<(), Box<dyn std::error::Error>>
    {
        let good = with_chart(4, &sample().source)?;
        assert!(sample().verify(&with_chart(4, "")?).is_ok());
        let mut s = sample();
        assert!(s.verify(&good)?.contains("3 rows"));
        assert!(s.verify(&with_chart(5, &s.source)?).is_err());
        s.source.push('s');
        assert!(s.verify(&good).is_err());
        s = sample();
        s.rows[0].1 = "10".into();
        assert!(s.verify(&good).is_err());
        Ok(())
    }
}
