//! Token-Oriented Object Notation: a table with one header for all rows, which
//! costs a model far fewer tokens than the same rows as JSON.

pub fn table<const N: usize>(fields: [&str; N], rows: &[[String; N]]) -> String {
    let mut out = format!("[{}]{{{}}}:", rows.len(), fields.join(","));
    for row in rows {
        let cells: Vec<String> = row.iter().map(|cell| quoted(cell)).collect();
        out.push_str("\n  ");
        out.push_str(&cells.join(","));
    }
    out
}

/// Quotes only what would read as something else bare.
fn quoted(cell: &str) -> String {
    let ambiguous = cell.is_empty()
        || cell.trim() != cell
        || cell.starts_with('-')
        || matches!(cell, "true" | "false" | "null")
        || cell.parse::<f64>().is_ok()
        || cell.contains([',', ':', '"', '\\', '[', ']', '{', '}', '\n', '\r', '\t']);
    if ambiguous {
        serde_json::Value::from(cell).to_string()
    } else {
        cell.into()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rows_share_one_header_and_quote_only_when_needed() {
        let rows = [
            ["Blinding Lights".into(), "The Weeknd".into()],
            ["7 rings".into(), "A, B".into()],
            ["1999".into(), "Prince".into()],
        ];
        assert_eq!(
            super::table(["n", "a"], &rows),
            "[3]{n,a}:\n  Blinding Lights,The Weeknd\n  7 rings,\"A, B\"\n  \"1999\",Prince"
        );
    }
}
