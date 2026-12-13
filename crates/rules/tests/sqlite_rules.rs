//! Every combination of every rule, in SQLite, against the Rust function (plan 01, 3.12).
//! The same cases run in Postgres in `pg_rules.rs`.

use rules::sql::{Case, RULES, combinations, query};

#[test]
fn sqlite_agrees_with_rust_on_every_combination() {
    let db = rusqlite::Connection::open_in_memory().expect("open SQLite");
    let cases = combinations();
    let mut checked = 0;
    for rule in RULES {
        let mine: Vec<(usize, &Case)> = cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.rule == *rule)
            .collect();
        let sql = query(rule, &mine, None);
        let mut stmt = db
            .prepare(&sql)
            .unwrap_or_else(|e| panic!("{}: {e}\n{sql}", rule.name));
        let rows: Vec<(i64, Option<String>)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("run")
            .collect::<Result<_, _>>()
            .expect("rows");
        assert_eq!(rows.len(), mine.len(), "{}", rule.name);
        for ((i, case), (got_i, got)) in mine.iter().zip(rows) {
            assert_eq!(*i as i64, got_i);
            assert_eq!(
                got.unwrap_or_default(),
                case.expected.printed(),
                "{}({:?})",
                rule.name,
                case.args
            );
            checked += 1;
        }
    }
    assert_eq!(checked, cases.len());
}
