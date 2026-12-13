//! Every combination of every rule, in Postgres, against the Rust function (plan 01, 3.12).
//!
//! The check `rules-pg` runs this file alone: `cargo nextest run -p rules --test 'pg_*'`. It
//! needs `psql` and a database in `AGENT_SYNC_PG_URL` (any database; it creates only temporary
//! functions), of the major version in `crates/rules/postgres-version`. Without the variable it
//! fails, so a machine without Postgres can't record a pass. `contract-test` leaves this binary
//! out.

use rules::sql::{Case, RULES, combinations, postgres_function, query};
use std::io::Write;
use std::process::{Command, Stdio};

fn psql(url: &str, sql: &str) -> String {
    let mut child = Command::new("psql")
        .args([
            url,
            "-X",
            "-q",
            "-A",
            "-t",
            "-F",
            "|",
            "-v",
            "ON_ERROR_STOP=1",
            "-f",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run psql; is it installed?");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(sql.as_bytes())
        .expect("write SQL");
    let out = child.wait_with_output().expect("psql output");
    assert!(
        out.status.success(),
        "psql failed: {}\n{sql}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8")
}

fn url() -> String {
    std::env::var("AGENT_SYNC_PG_URL").expect(
        "set AGENT_SYNC_PG_URL to a Postgres database, such as postgres:///postgres?host=/tmp",
    )
}

#[test]
fn postgres_is_the_pinned_major_version() {
    let pinned = include_str!("../postgres-version").trim();
    let got = psql(&url(), "SHOW server_version_num;");
    let major = got.trim().parse::<u32>().expect("server_version_num") / 10_000;
    assert_eq!(
        major.to_string(),
        pinned,
        "crates/rules/postgres-version says {pinned}"
    );
}

#[test]
fn postgres_agrees_with_rust_on_every_combination() {
    let url = url();
    let cases = combinations();
    let mut sql = String::from("BEGIN;\n");
    for rule in RULES {
        sql.push_str(&postgres_function(rule, "pg_temp"));
    }
    // Each rule twice: as the generated function, and inlined as a view would use it.
    let mut expected = Vec::new();
    for rule in RULES {
        let mine: Vec<(usize, &Case)> = cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.rule == *rule)
            .collect();
        sql.push_str(&query(
            rule,
            &mine,
            Some(&format!("pg_temp.r_{}", rule.name)),
        ));
        sql.push_str(&query(rule, &mine, None));
        for _ in 0..2 {
            expected.extend(mine.iter().map(|(i, c)| (*i, (*c).clone())));
        }
    }
    sql.push_str("ROLLBACK;\n");
    let out = psql(&url, &sql);
    let rows: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(rows.len(), expected.len());
    for (line, (i, case)) in rows.iter().zip(&expected) {
        let (got_i, got) = line.split_once('|').expect("i|result");
        assert_eq!(got_i, i.to_string());
        assert_eq!(
            got,
            case.expected.printed(),
            "{}({:?})",
            case.rule.name,
            case.args
        );
    }
}
