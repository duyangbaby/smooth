//! Antigravity quota readings from Cockpit Tools' local history database. Read-only, never touches credentials.
use crate::sqlite::Db;
use smooth_core::date::DAY;
use smooth_core::usage::{Plan, Window};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const QUERY: &std::ffi::CStr = c"
WITH accts AS (
    SELECT DISTINCT account_id, account_created_at
    FROM quota_observations
    WHERE platform = 'antigravity'
),
metrics(metric) AS (VALUES ('gemini-5h'), ('gemini-weekly'), ('3p-5h'), ('3p-weekly')),
latest AS (
    SELECT m.metric,
           (SELECT q.remaining || '|' || COALESCE(q.reset_at, '') || '|' || q.observed_at
            FROM quota_observations q
            WHERE q.platform = 'antigravity'
              AND q.account_id = a.account_id
              AND q.account_created_at = a.account_created_at
              AND q.metric = m.metric
            ORDER BY q.observed_at DESC
            LIMIT 1) AS val
    FROM accts a
    CROSS JOIN metrics m
)
SELECT metric, val FROM latest WHERE val IS NOT NULL";

/// Cockpit Tools' quota history database, if present on this computer.
pub fn database() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()).map(PathBuf::from)?;
    Some(home.join(r".cockpit_tools\platform-quota-history-v1.sqlite")).filter(|f| f.is_file())
}

/// Changes whenever Cockpit Tools writes a new quota sample.
pub fn stamp(db: &Path) -> Option<(u64, SystemTime)> {
    let wal = db.with_extension("sqlite-wal");
    let m = File::open(&wal).or_else(|_| File::open(db)).ok()?.metadata().ok()?;
    Some((m.len(), m.modified().ok()?))
}

fn unix_secs(raw: &str) -> i64 {
    let Ok(n) = raw.parse::<i64>() else { return 0 };
    if n > 100_000_000_000 {
        n / 1000
    } else {
        n.max(0)
    }
}

fn parse_rows(rows: Vec<Vec<String>>) -> Vec<Plan> {
    // Keep the newest observation per metric when multiple accounts exist.
    let mut best: Vec<(&'static str, f32, i64, i64)> = vec![];
    for row in rows {
        let [metric, val] = <[String; 2]>::try_from(row).unwrap_or_default();
        let key: &'static str = match metric.as_str() {
            "gemini-5h" => "gemini-5h",
            "gemini-weekly" => "gemini-weekly",
            "3p-5h" => "3p-5h",
            "3p-weekly" => "3p-weekly",
            _ => continue,
        };
        let mut parts = val.split('|');
        let Some(remaining) = parts.next().and_then(|s| s.parse::<f32>().ok()).filter(|n| n.is_finite()) else { continue };
        let reset_at = parts.next().map(unix_secs).unwrap_or(0);
        let seen = parts.next().map(unix_secs).unwrap_or(0);
        let used = (100.0 - remaining).clamp(0.0, 100.0);
        match best.iter_mut().find(|(m, ..)| *m == key) {
            Some(entry) if seen > entry.3 => *entry = (key, used, reset_at, seen),
            Some(_) => {}
            None => best.push((key, used, reset_at, seen)),
        }
    }
    let mut out: Vec<Plan> = vec![];
    for (metric, used, resets_at, seen) in best {
        let (pool, length) = match metric {
            "gemini-5h" => ("gemini", 5 * 3600),
            "gemini-weekly" => ("gemini", 7 * DAY),
            "3p-5h" => ("3p", 5 * 3600),
            "3p-weekly" => ("3p", 7 * DAY),
            _ => continue,
        };
        let id = format!("antigravity:{pool}");
        let name = if pool == "3p" { "Claude & GPT".into() } else { "Gemini".into() };
        let w = Window { label: String::new(), used, resets_at, length, worth: None };
        match out.iter_mut().find(|p| p.id == id) {
            Some(p) => {
                p.seen = p.seen.max(seen);
                p.windows.push(w);
            }
            None => out.push(Plan { id, name, maker: "Antigravity".into(), windows: vec![w], seen, ..Default::default() }),
        }
    }
    out.iter_mut().for_each(|p| p.windows.sort_by_key(|w| w.length));
    out
}

/// Reads the latest Antigravity quota groups from `db`.
pub fn read(db: &Path) -> Option<Vec<Plan>> {
    let rows = Db::open(db)?.rows(QUERY, 0)?;
    Some(parse_rows(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cockpit_quota_rows() {
        let rows = vec![
            vec!["gemini-weekly".into(), "47|1799027560000|1798602724000".into()],
            vec!["gemini-5h".into(), "94|1798611351000|1798602724000".into()],
            vec!["3p-5h".into(), "100||1798602724000".into()],
            vec!["3p-weekly".into(), "100||1798602724000".into()],
            vec!["gemini-5h".into(), "80|1798611000000|1798602000000".into()],
        ];
        let plans = parse_rows(rows);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].id, "antigravity:gemini");
        assert_eq!(plans[0].maker, "Antigravity");
        assert_eq!(plans[0].seen, 1_798_602_724);
        assert_eq!(plans[0].windows[0].length, 5 * 3600);
        assert!((plans[0].windows[0].used - 6.0).abs() < 0.01);
        assert_eq!(plans[0].windows[0].resets_at, 1_798_611_351);
        assert_eq!(plans[0].windows[1].length, 7 * DAY);
        assert!((plans[0].windows[1].used - 53.0).abs() < 0.01);
        assert_eq!(plans[1].id, "antigravity:3p");
        assert_eq!(plans[1].name, "Claude & GPT");
        assert!((plans[1].windows[0].used - 0.0).abs() < 0.01);
    }
}
