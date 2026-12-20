//! Bounded OpenDocument data interchange. The guest application inserts
//! and saves the chart. Only literal strings and finite values are staged.
use crate::schema::ValidatedHttpsUrl;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read, Write};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const CHART: &str = "urn:oasis:names:tc:opendocument:xmlns:chart:1.0";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
/// Upper bound for a compact single-series workbook.
pub const LIMIT: usize = 1024 * 1024;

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
        && !s.starts_with(['=', '@', '+', '-'])
}
/// Plain finite decimal data. No formulas, expressions or locale guesses.
pub fn numeric(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 20
        && s.bytes().all(|b| b.is_ascii_digit() || b".-".contains(&b))
        && s.parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n.abs() < 1e15)
}
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn string_cell(s: &str) -> String {
    format!(
        r#"<table:table-cell office:value-type="string"><text:p>{}</text:p></table:table-cell>"#,
        xml(s)
    )
}

impl Series {
    /// Fail closed before creating a ZIP or accepting an approval.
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
    /// Construct a data-only ODS. Leave an empty row before the source so
    /// auto-detection of the data region excludes the attribution.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if !self.valid() {
            return Err("Invalid or unsafe series".into());
        }
        // Leave room for a floating figure between category labels and
        // right-aligned numbers. Keep attribution below that region even on
        // short tables, without adding extra categories to the data range.
        let mut rows = format!(
            "<table:table-row>{}{}</table:table-row>",
            string_cell(&self.category).replacen(
                "<table:table-cell ",
                r#"<table:table-cell table:style-name="heading" "#,
                1
            ),
            string_cell(&self.measure).replacen(
                "<table:table-cell ",
                r#"<table:table-cell table:style-name="metric" "#,
                1
            )
        );
        for (label, value) in &self.rows {
            rows.push_str(&format!(r#"<table:table-row>{}<table:table-cell office:value-type="float" office:value="{value}"><text:p>{value}</text:p></table:table-cell></table:table-row>"#,string_cell(label)));
        }
        let source = string_cell(&self.source);
        let content = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="{OFFICE}" xmlns:table="{TABLE}" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version="1.2">
<office:automatic-styles>
<style:style style:name="names" style:family="table-column"><style:table-column-properties style:column-width="6.5cm"/></style:style>
<style:style style:name="values" style:family="table-column"><style:table-column-properties style:column-width="22cm"/></style:style>
<style:style style:name="gap" style:family="table-row"><style:table-row-properties style:row-height="8.6cm" style:use-optimal-row-height="false"/></style:style>
<style:style style:name="heading" style:family="table-cell"><style:table-cell-properties fo:background-color="#154668"/><style:text-properties fo:color="#ffffff" fo:font-weight="bold"/></style:style>
<style:style style:name="metric" style:family="table-cell" style:parent-style-name="heading"><style:paragraph-properties fo:text-align="end"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet><table:table table:name="Data"><table:table-column table:style-name="names"/><table:table-column table:style-name="values"/>{rows}<table:table-row table:style-name="gap"><table:table-cell/></table:table-row><table:table-row>{source}</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"##
        );
        let manifest = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="{MIME}" manifest:version="1.2"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#
        );
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in [
            ("mimetype", MIME),
            ("content.xml", content.as_str()),
            ("META-INF/manifest.xml", manifest.as_str()),
        ] {
            zip.start_file(
                name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(|e| e.to_string())?;
            zip.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
    }
    /// Verify the reopened data, the referenced embedded chart and the actual
    /// category/value ranges. Do not trust a rendered image or success status.
    pub fn verify(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > LIMIT || !self.valid() {
            return Err("Invalid workbook bounds".into());
        }
        let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        if zip.len() > 80 || part(&mut zip, "mimetype")? != MIME {
            return Err("Unexpected workbook structure".into());
        }
        let content = part(&mut zip, "content.xml")?;
        let doc = parse(&content)?;
        let table = doc
            .descendants()
            .find(|n| {
                n.has_tag_name((TABLE, "table")) && n.attribute((TABLE, "name")) == Some("Data")
            })
            .ok_or("Missing Data sheet")?;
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
        if !table
            .descendants()
            .any(|n| n.is_text() && n.text() == Some(self.source.as_str()))
        {
            return Err("Source URL is missing".into());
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
            let expected = format!("Data.{col}2:.{col}{end}");
            let full = expected.replace(":.", ":Data.");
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
            "{class} linked to Data.A2:B{end}, {} rows and source verified",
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
    fn stage_is_deterministic_data_only_and_never_proof() -> Result<(), String> {
        let s = sample();
        let bytes = s.encode()?;
        assert_eq!(s.encode()?, bytes);
        assert!(s.verify(&bytes).is_err());
        let mut zip = ZipArchive::new(Cursor::new(bytes.as_slice())).map_err(|e| e.to_string())?;
        assert_eq!(zip.len(), 3);
        let data = part(&mut zip, "content.xml")?;
        assert!(data.contains("A &amp; B") && data.contains("Count &lt; threshold"));
        let doc = parse(&data)?;
        let mut columns = doc
            .descendants()
            .filter(|n| n.has_tag_name((TABLE, "table-column")));
        assert_eq!(
            columns
                .next()
                .and_then(|n| n.attribute((TABLE, "style-name"))),
            Some("names")
        );
        assert_eq!(
            columns
                .next()
                .and_then(|n| n.attribute((TABLE, "style-name"))),
            Some("values")
        );
        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name((TABLE, "table-row"))
                    && n.attribute((TABLE, "style-name")) == Some("gap"))
        );
        assert!(!data.contains("chart:") && !data.contains("formula"));
        Ok(())
    }

    #[test]
    fn reject_formulas_duplicate_labels_and_unbounded_archives() {
        let mut s = sample();
        s.rows[0].1 = "1+1".into();
        assert!(s.encode().is_err());
        s = sample();
        s.rows[0].0 = "=SUM(2)".into();
        assert!(s.encode().is_err());
        s.rows[0].0 = "East".into();
        assert!(!s.valid());
        assert!(sample().verify(&vec![0; LIMIT + 1]).is_err());
        assert!(parse("<!DOCTYPE x [<!ENTITY a 'a'>]><x>&a;</x>").is_err());
    }

    fn with_chart(end: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let bytes = sample().encode()?;
        let mut zip = ZipArchive::new(Cursor::new(bytes.as_slice()))?;
        let content=part(&mut zip,"content.xml")?.replace("</table:table>",&format!(r#"<draw:object xmlns:draw="{DRAW}" xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="./Figure%201"/></table:table>"#));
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
        let good = with_chart(4)?;
        let mut s = sample();
        assert!(s.verify(&good)?.contains("3 rows"));
        assert!(s.verify(&with_chart(5)?).is_err());
        s.source.push('s');
        assert!(s.verify(&good).is_err());
        s = sample();
        s.rows[0].1 = "10".into();
        assert!(s.verify(&good).is_err());
        Ok(())
    }
}
