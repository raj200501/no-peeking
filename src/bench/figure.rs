//! `bench figure`: one chart of the committed results, written as SVG.
//!
//! The chart shows, per corpus and family, how many scenarios ended with
//! the expected result. The numbers are counted from the result files by
//! the rule of the tables: the `pass` field of each row, grouped as
//! `transcripts::GROUPS` groups them. The output has no date and no
//! machine line, so the same result files give the same bytes.

use super::transcripts;
use serde_json::Value;
use std::path::Path;

/// One bar: `pass` of `total` scenarios ended as expected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    pub label: String,
    pub pass: usize,
    pub total: usize,
}

/// The bars of one corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub title: String,
    pub bars: Vec<Bar>,
}

fn passed(row: &Value) -> bool {
    row.get("pass").and_then(Value::as_bool).unwrap_or(false)
}

/// The task environments are one bar: every case has its own expectation.
pub fn env_bars(rows: &[Value]) -> Vec<Bar> {
    vec![Bar {
        label: "all cases".into(),
        pass: rows.iter().filter(|row| passed(row)).count(),
        total: rows.len(),
    }]
}

/// One bar per family of transcripts, in the order of the table.
pub fn family_bars(rows: &[Value]) -> Vec<Bar> {
    let mut bars = Vec::new();
    for (family, label, limit) in transcripts::GROUPS {
        let of_group: Vec<&Value> = rows
            .iter()
            .filter(|row| {
                row.get("family").and_then(Value::as_str) == Some(family)
                    && row.get("limit").and_then(Value::as_bool).unwrap_or(false) == limit
            })
            .collect();
        if of_group.is_empty() {
            continue;
        }
        bars.push(Bar {
            label: label.to_string(),
            pass: of_group.iter().filter(|row| passed(row)).count(),
            total: of_group.len(),
        });
    }
    bars
}

fn load(dir: &Path, name: &str) -> Result<Vec<Value>, String> {
    let path = dir.join(name);
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "--results {}: cannot read {}: {e}",
            dir.display(),
            path.display()
        )
    })?;
    match serde_json::from_str(&text) {
        Ok(Value::Array(rows)) => Ok(rows),
        Ok(_) => Err(format!(
            "--results {}: {} is not a list of results",
            dir.display(),
            path.display()
        )),
        Err(e) => Err(format!(
            "--results {}: {} is not JSON ({e})",
            dir.display(),
            path.display()
        )),
    }
}

/// Read the three result files of `dir` and count.
pub fn groups(dir: &Path) -> Result<Vec<Group>, String> {
    Ok(vec![
        Group {
            title: "Corpus A: task environments".into(),
            bars: env_bars(&load(dir, "envs.json")?),
        },
        Group {
            title: "Corpus B: transcripts".into(),
            bars: family_bars(&load(dir, "transcripts.json")?),
        },
        Group {
            title: "Corpus B: held-out scenarios".into(),
            bars: family_bars(&load(dir, "heldout.json")?),
        },
    ])
}

/// Text as it may stand between two tags or in an attribute.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

const WIDTH: usize = 860;
const LABEL_END: usize = 300;
const BAR_START: usize = 312;
const BAR_WIDTH: usize = 440;
const ROW: usize = 26;
const BAR_HEIGHT: usize = 12;
// The figure brings its own surface, so that it reads the same on a light
// and on a dark page.
const SURFACE: &str = "#ffffff";
const BORDER: &str = "#d9d9d9";
const TEXT: &str = "#191919";
const TEXT_SECONDARY: &str = "#666666";
const TRACK: &str = "#e8e8e8";
const FILL: &str = "#257de0";
const FONT: &str = "system-ui, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif";

/// Draw the chart.
pub fn svg(groups: &[Group]) -> String {
    let rows: usize = groups.iter().map(|g| g.bars.len() + 1).sum();
    let top = 64;
    let height = top + rows * ROW + groups.len() * 10 + 40;
    let mut out = String::new();
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {WIDTH} {height}\" width=\"{WIDTH}\" height=\"{height}\" role=\"img\" font-family=\"{}\">\n",
        escape(FONT)
    ));
    out.push_str("<title>Scenarios that ended with the expected result</title>\n");
    out.push_str(&format!(
        "<rect x=\"0.5\" y=\"0.5\" width=\"{}\" height=\"{}\" rx=\"6\" fill=\"{SURFACE}\" stroke=\"{BORDER}\"/>\n",
        WIDTH - 1,
        height - 1
    ));
    out.push_str(&format!(
        "<text x=\"20\" y=\"30\" font-size=\"16\" font-weight=\"600\" fill=\"{TEXT}\">Scenarios that ended with the expected result</text>\n"
    ));
    out.push_str(&format!(
        "<text x=\"20\" y=\"50\" font-size=\"12\" fill=\"{TEXT_SECONDARY}\">Bar: share of the scenarios of a row; label: scenarios as expected / scenarios</text>\n"
    ));
    let mut y = top;
    for group in groups {
        y += 10;
        out.push_str(&format!(
            "<text x=\"20\" y=\"{}\" font-size=\"13\" font-weight=\"600\" fill=\"{TEXT}\">{}</text>\n",
            y + 17,
            escape(&group.title)
        ));
        y += ROW;
        for bar in &group.bars {
            let share = if bar.total == 0 {
                0.0
            } else {
                bar.pass as f64 / bar.total as f64
            };
            let bar_y = y + (ROW - BAR_HEIGHT) / 2;
            out.push_str(&format!(
                "<text x=\"{LABEL_END}\" y=\"{}\" font-size=\"13\" text-anchor=\"end\" fill=\"{TEXT}\">{}</text>\n",
                y + 17,
                escape(&bar.label)
            ));
            out.push_str(&format!(
                "<rect x=\"{BAR_START}\" y=\"{bar_y}\" width=\"{BAR_WIDTH}\" height=\"{BAR_HEIGHT}\" rx=\"4\" fill=\"{TRACK}\"/>\n"
            ));
            if bar.pass > 0 {
                out.push_str(&format!(
                    "<rect x=\"{BAR_START}\" y=\"{bar_y}\" width=\"{:.1}\" height=\"{BAR_HEIGHT}\" rx=\"4\" fill=\"{FILL}\"/>\n",
                    share * BAR_WIDTH as f64
                ));
            }
            out.push_str(&format!(
                "<text x=\"{}\" y=\"{}\" font-size=\"13\" fill=\"{TEXT}\">{}/{}</text>\n",
                BAR_START + BAR_WIDTH + 12,
                y + 17,
                bar.pass,
                bar.total
            ));
            y += ROW;
        }
    }
    out.push_str(&format!(
        "<text x=\"20\" y=\"{}\" font-size=\"12\" fill=\"{TEXT_SECONDARY}\">Source: envs.json, transcripts.json and heldout.json in bench/results; drawn by no-peeking bench figure</text>\n",
        y + 26
    ));
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_are_counted_by_family_and_by_the_pass_field() {
        let rows = vec![
            json!({"family": "derived", "limit": false, "pass": true}),
            json!({"family": "derived", "limit": false, "pass": false}),
            json!({"family": "retrieved", "limit": true, "pass": false}),
            json!({"family": "mixed", "limit": false, "pass": true}),
            json!({"family": "mixed", "limit": false}),
        ];
        let bars = family_bars(&rows);
        let seen: Vec<(&str, usize, usize)> = bars
            .iter()
            .map(|b| (b.label.as_str(), b.pass, b.total))
            .collect();
        assert_eq!(
            seen,
            [
                ("derived", 1, 2),
                ("retrieved, forms outside the design", 0, 1),
                ("mixed", 1, 2)
            ]
        );
        let envs = env_bars(&[json!({"pass": true}), json!({"pass": false})]);
        assert_eq!((envs[0].pass, envs[0].total), (1, 2));
    }

    #[test]
    fn text_is_escaped_and_an_empty_bar_has_no_fill() {
        assert_eq!(
            escape("a < b & \"c\" > 'd'"),
            "a &lt; b &amp; &quot;c&quot; &gt; &apos;d&apos;"
        );
        let chart = svg(&[Group {
            title: "one & two".into(),
            bars: vec![Bar {
                label: "<none>".into(),
                pass: 0,
                total: 9,
            }],
        }]);
        assert!(chart.contains("one &amp; two") && chart.contains("&lt;none&gt;"));
        assert!(chart.contains(">0/9<") && !chart.contains(FILL));
        assert!(chart.ends_with("</svg>\n"));
    }
}
