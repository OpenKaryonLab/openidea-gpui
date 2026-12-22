//! Table Color Mapping: a cell is shaded by where its value lies in a range, the one of all numeric columns of the
//! table or of its own column.

use ide_core::workflow_settings::{TableColorMapping, TableColorMappingScope};
use ide_db::DbDriver;

type Range = (f64, f64);

/// The wash of one cell: the end of the scale that colours it, and its share of that end's colour (0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heat {
    pub high: bool,
    pub intensity: f32,
}

/// What the highest value keeps of the wash when sequential: a faint tint, not none.
const SEQUENTIAL_FAINT: f64 = 0.15;
/// Where the cells of a boolean column lie on the scale.
const TRUE_POSITION: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Plain,
    Numeric,
    Boolean,
}

/// The finite decimal number a cell holds; blank text, hex and dates are none.
pub fn number(cell: Option<&str>) -> Option<f64> {
    let text = cell?;
    let decimal = text.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'));
    if !decimal || !text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.')) {
        return None;
    }
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

fn boolean(type_name: &str, driver: DbDriver) -> bool {
    let t = type_name.to_ascii_lowercase();
    t.starts_with("bool")
        || driver == DbDriver::SqlServer && t == "bit"
        || driver == DbDriver::Mysql && t.starts_with("tinyint(1)")
}

fn numeric(type_name: &str) -> bool {
    const TYPES: [&str; 9] = ["int", "numeric", "decimal", "number", "float", "double", "real", "money", "serial"];
    let t = type_name.to_ascii_lowercase();
    // `interval` and `point` hold no number.
    TYPES.iter().any(|n| t.contains(n)) && !t.contains("interval") && !t.contains("point")
}

pub struct Heatmap {
    mapping: TableColorMapping,
    scope: TableColorMappingScope,
    booleans: bool,
    kinds: Vec<Column>,
    ranges: Vec<Option<Range>>,
    table: Option<Range>,
}

impl Heatmap {
    /// `None` when the mapping is off. `types` are the database's names of the column types; a column without one is
    /// numeric when every value it holds is a number.
    pub fn new(
        mapping: TableColorMapping,
        scope: TableColorMappingScope,
        booleans: bool,
        driver: DbDriver,
        types: &[String],
        rows: &[Vec<Option<String>>],
    ) -> Option<Self> {
        if mapping == TableColorMapping::Off {
            return None;
        }
        let kind = |(c, t): (usize, &String)| {
            if boolean(t, driver) {
                Column::Boolean
            } else if numeric(t)
                || t.is_empty() && rows.iter().all(|r| r[c].is_none() || number(r[c].as_deref()).is_some())
            {
                Column::Numeric
            } else {
                Column::Plain
            }
        };
        let kinds: Vec<Column> = types.iter().enumerate().map(kind).collect();
        let widen =
            |range: Option<Range>, (min, max): Range| Some(range.map_or((min, max), |(a, b)| (a.min(min), b.max(max))));
        let ranges: Vec<Option<Range>> = kinds
            .iter()
            .enumerate()
            .map(|(c, kind)| {
                let numbers = rows.iter().filter_map(|r| number(r[c].as_deref()));
                (*kind == Column::Numeric).then(|| numbers.fold(None, |range, n| widen(range, (n, n)))).flatten()
            })
            .collect();
        let table = ranges.iter().flatten().fold(None, |range, r| widen(range, *r));
        Some(Self { mapping, scope, booleans, kinds, ranges, table })
    }

    /// The wash of a cell of column `c`; none for NULL, text, and a range of a single value.
    pub fn heat(&self, c: usize, cell: Option<&str>) -> Option<Heat> {
        let position = match self.kinds.get(c)? {
            Column::Plain => return None,
            Column::Boolean => {
                let on = match cell?.to_ascii_lowercase().as_str() {
                    "true" | "t" | "1" => true,
                    "false" | "f" | "0" => false,
                    _ => return None,
                };
                if !self.booleans {
                    return None;
                }
                if on { TRUE_POSITION } else { 0. }
            }
            Column::Numeric => {
                let own = self.ranges[c]?;
                let (min, max) = if self.scope == TableColorMappingScope::Column { own } else { self.table? };
                if min == max {
                    return None;
                }
                ((number(cell)? - min) / (max - min)).clamp(0., 1.)
            }
        };
        Some(self.at(position))
    }

    fn at(&self, position: f64) -> Heat {
        let (high, intensity) = match self.mapping {
            TableColorMapping::Diverging if position >= 0.5 => (true, 2. * position - 1.),
            TableColorMapping::Diverging => (false, 1. - 2. * position),
            _ => (false, SEQUENTIAL_FAINT + (1. - position) * (1. - SEQUENTIAL_FAINT)),
        };
        Heat { high, intensity: intensity as f32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TableColorMapping::*;
    use TableColorMappingScope as Scope;

    fn rows(cells: &[&[&str]]) -> Vec<Vec<Option<String>>> {
        cells.iter().map(|r| r.iter().map(|c| (*c != "NULL").then(|| (*c).to_owned())).collect()).collect()
    }

    fn map(mapping: TableColorMapping, scope: Scope, types: &[&str], cells: &[&[&str]]) -> Heatmap {
        let types: Vec<String> = types.iter().map(|t| (*t).to_owned()).collect();
        Heatmap::new(mapping, scope, true, DbDriver::Postgres, &types, &rows(cells)).expect("a mapping that shades")
    }

    #[test]
    fn off_shades_nothing() {
        assert!(Heatmap::new(Off, Scope::Table, true, DbDriver::Sqlite, &[], &[]).is_none());
    }

    #[test]
    fn sequential_runs_from_full_to_faint_and_diverging_from_end_to_end() {
        let cells: &[&[&str]] = &[&["0"], &["5"], &["10"], &["NULL"]];
        let m = map(Sequential, Scope::Column, &["integer"], cells);
        assert_eq!(m.heat(0, Some("0")), Some(Heat { high: false, intensity: 1. }));
        assert_eq!(m.heat(0, Some("10")), Some(Heat { high: false, intensity: 0.15 }));
        assert_eq!(m.heat(0, None), None);
        let m = map(Diverging, Scope::Column, &["integer"], cells);
        assert_eq!(m.heat(0, Some("0")), Some(Heat { high: false, intensity: 1. }));
        assert_eq!(m.heat(0, Some("5")), Some(Heat { high: true, intensity: 0. }));
        assert_eq!(m.heat(0, Some("10")), Some(Heat { high: true, intensity: 1. }));
    }

    #[test]
    fn the_range_is_the_table_s_or_the_column_s_own() {
        let cells: &[&[&str]] = &[&["0", "50", "a"], &["10", "100", "b"]];
        let types = ["int4", "numeric", "text"];
        let own = map(Sequential, Scope::Column, &types, cells);
        assert_eq!(own.heat(0, Some("10")).unwrap().intensity, 0.15);
        let table = map(Sequential, Scope::Table, &types, cells);
        assert!((table.heat(0, Some("10")).unwrap().intensity - 0.915).abs() < 1e-6);
        assert_eq!(table.heat(2, Some("7")), None, "a text column stays plain");
    }

    #[test]
    fn booleans_constants_and_text_have_their_own_rules() {
        let cells: &[&[&str]] = &[&["true", "3", "0x10"], &["false", "3", "2024-01-02"]];
        let m = map(Sequential, Scope::Column, &["bool", "integer", ""], cells);
        assert!(m.heat(0, Some("true")).unwrap().intensity < m.heat(0, Some("false")).unwrap().intensity);
        assert_eq!(m.heat(1, Some("3")), None, "a constant column has no range");
        assert_eq!(m.heat(2, Some("0x10")), None);
        assert_eq!(number(Some("1e3")), Some(1000.));
        assert_eq!(number(Some("inf")), None);
        assert_eq!(number(Some("")), None);
        assert!(!numeric("interval") && !numeric("point"));
    }
}
