//! Every combination of every rule, in Postgres, against the Rust function (plan 01, 3.12).
//!
//! The check `rules-pg` runs this file alone: `cargo nextest run -p rules --test 'pg_*'`. It
//! needs `psql` and a database in `RONDUN_PG_URL` (any database; it creates only temporary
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
    std::env::var("RONDUN_PG_URL")
        .expect("set RONDUN_PG_URL to a Postgres database, such as postgres:///postgres?host=/tmp")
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

/// The CHECKs of the people and email tables (`rules::sql::*_checks`) are valid in Postgres,
/// take the rows the rules make, and refuse the combinations the rules call impossible.
#[test]
fn the_people_and_email_checks_hold_in_postgres() {
    use rules::sql::{
        email_code_checks, email_outbox_checks, invitation_email_checks, invitation_opened_checks,
        rate_counter_checks, sign_in_device_check, user_checks,
    };
    let table = |name: &str, columns: &str, checks: Vec<String>| {
        format!(
            "CREATE TEMP TABLE {name} ({columns}, {});\n",
            checks.join(", ")
        )
    };
    let h = "'\\x0000000000000000000000000000000000000000000000000000000000000000'::bytea";
    let mut sql = String::from("BEGIN;\n");
    sql.push_str(&table(
        "users",
        "github_id bigint, login text, email_folded text, email_display text, email_verified_at timestamptz",
        user_checks(),
    ));
    sql.push_str(&table(
        "email_codes",
        "purpose text, email_folded text, email_display text, code_hmac bytea, link_secret_sha256 bytea, \
         browser_binding_sha256 bytea, next_path text, attempts int, state text, user_id uuid, \
         settled_at timestamptz",
        email_code_checks(),
    ));
    sql.push_str(&table(
        "invitations",
        "state text, email_folded text, email_display text, sent_count int NOT NULL DEFAULT 0, last_sent_at timestamptz",
        invitation_email_checks(),
    ));
    sql.push_str(&table(
        "invitation_openings",
        "state text, created_at timestamptz, expires_at timestamptz, settled_at timestamptz, \
         opened_at timestamptz",
        invitation_opened_checks(),
    ));
    sql.push_str(&table(
        "sign_ins",
        "state text, device_sealed bytea",
        vec![sign_in_device_check()],
    ));
    sql.push_str(&table(
        "email_outbox",
        "kind text, state text, attempts int, payload_sealed bytea, next_try_at timestamptz, \
         settled_at timestamptz, provider_id text",
        email_outbox_checks(),
    ));
    sql.push_str(&table(
        "rate_counters",
        "kind text, subject_sha256 bytea, count int",
        rate_counter_checks(),
    ));
    let u = "00000000-0000-4000-8000-000000000001";
    let good = [
        // A GitHub person (every row before this change), an email person, both.
        "INSERT INTO users VALUES (1, 'ana', NULL, NULL, NULL)".to_owned(),
        "INSERT INTO users VALUES (NULL, NULL, 'bo@x.co', 'Bo@x.co', now())".to_owned(),
        "INSERT INTO users VALUES (2, 'cy', 'cy@x.co', 'cy@x.co', now())".to_owned(),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, '/', 0, 'pending', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 1, 'verified', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('add_email', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 5, 'used', '{u}', now())"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 5, 'failed', NULL, now())"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 2, 'replaced', NULL, now())"
        ),
        // A link invitation (every row before this change) and one by email.
        "INSERT INTO invitations (state) VALUES ('open')".to_owned(),
        "INSERT INTO invitations VALUES ('open', 'a@b.co', 'A@b.co', 6, now())".to_owned(),
        // Not opened, opened, opened then revoked, accepted (which opens it), opened at the
        // acceptance (a row accepted before the column, as the migration fills it).
        "INSERT INTO invitation_openings VALUES ('open', now(), now() + interval '7 days', NULL, NULL)"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('open', now(), now() + interval '7 days', NULL, now() + interval '1 hour')"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('revoked', now(), now() + interval '7 days', now() + interval '2 hours', now() + interval '1 hour')"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('revoked', now(), now() + interval '7 days', now() + interval '2 hours', NULL)"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('accepted', now(), now() + interval '7 days', now() + interval '2 hours', now() + interval '2 hours')"
            .to_owned(),
        format!("INSERT INTO sign_ins VALUES ('waiting', {h})"),
        "INSERT INTO sign_ins VALUES ('waiting', NULL)".to_owned(),
        "INSERT INTO sign_ins VALUES ('used', NULL)".to_owned(),
        format!(
            "INSERT INTO email_outbox VALUES ('sign_in_code', 'pending', 0, {h}, now(), NULL, NULL)"
        ),
        "INSERT INTO email_outbox VALUES ('invitation', 'sent', 1, NULL, NULL, now(), 'p1')"
            .to_owned(),
        "INSERT INTO email_outbox VALUES ('methods_changed', 'failed', 2, NULL, NULL, now(), NULL)"
            .to_owned(),
        format!("INSERT INTO rate_counters VALUES ('mail_per_day', {h}, 1)"),
    ];
    let bad = [
        "INSERT INTO users VALUES (NULL, NULL, NULL, NULL, NULL)".to_owned(),
        "INSERT INTO users VALUES (1, NULL, NULL, NULL, NULL)".to_owned(),
        "INSERT INTO users VALUES (NULL, NULL, 'bo@x.co', 'bo@x.co', NULL)".to_owned(),
        "INSERT INTO users VALUES (NULL, NULL, 'bo@x.co', NULL, now())".to_owned(),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'pending', NULL, now())"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'used', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('add_email', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'pending', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'pending', '{u}', NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('add_email', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'verified', '{u}', NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 5, 'pending', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 4, 'failed', NULL, now())"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 6, 'used', NULL, now())"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('login', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'pending', NULL, NULL)"
        ),
        format!(
            "INSERT INTO email_codes VALUES ('sign_in', 'a@b.co', 'a@b.co', {h}, {h}, {h}, NULL, 0, 'expired', NULL, now())"
        ),
        "INSERT INTO invitations VALUES ('open', 'a@b.co', NULL, 1, now())".to_owned(),
        "INSERT INTO invitations VALUES ('open', 'a@b.co', 'a@b.co', 0, now())".to_owned(),
        "INSERT INTO invitations VALUES ('open', 'a@b.co', 'a@b.co', 1, NULL)".to_owned(),
        "INSERT INTO invitations VALUES ('open', NULL, NULL, 1, NULL)".to_owned(),
        "INSERT INTO invitations VALUES ('open', 'a@b.co', 'a@b.co', 7, now())".to_owned(),
        // Accepted without being opened; opened before it was made, after it ran out, after
        // it was settled.
        "INSERT INTO invitation_openings VALUES ('accepted', now(), now() + interval '7 days', now(), NULL)"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('open', now(), now() + interval '7 days', NULL, now() - interval '1 hour')"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('open', now(), now() + interval '7 days', NULL, now() + interval '8 days')"
            .to_owned(),
        "INSERT INTO invitation_openings VALUES ('revoked', now(), now() + interval '7 days', now(), now() + interval '1 hour')"
            .to_owned(),
        format!("INSERT INTO sign_ins VALUES ('approved', {h})"),
        "INSERT INTO email_outbox VALUES ('sign_in_code', 'pending', 0, NULL, now(), NULL, NULL)"
            .to_owned(),
        format!(
            "INSERT INTO email_outbox VALUES ('sign_in_code', 'sent', 1, {h}, NULL, now(), 'p1')"
        ),
        "INSERT INTO email_outbox VALUES ('sign_in_code', 'sent', 1, NULL, NULL, now(), NULL)"
            .to_owned(),
        "INSERT INTO email_outbox VALUES ('sign_in_code', 'failed', 6, NULL, NULL, now(), NULL)"
            .to_owned(),
        format!(
            "INSERT INTO email_outbox VALUES ('postcard', 'pending', 0, {h}, now(), NULL, NULL)"
        ),
        format!("INSERT INTO rate_counters VALUES ('mail_per_day', {h}, 0)"),
        format!("INSERT INTO rate_counters VALUES ('per_moon', {h}, 1)"),
    ];
    for g in &good {
        sql.push_str(g);
        sql.push_str(";\n");
    }
    for (i, b) in bad.iter().enumerate() {
        sql.push_str(&format!(
            "DO $do$ BEGIN {b}; RAISE EXCEPTION 'bad row {i} was accepted'; \
             EXCEPTION WHEN check_violation THEN NULL; END $do$;\n"
        ));
    }
    sql.push_str("ROLLBACK;\n");
    psql(&url(), &sql);
}

/// The list's `WHERE` (`rules::sql::invitation_listed`) answers exactly the invitations
/// `people::invitation_listed` lists, for every stored state, with time left, at the second it
/// runs out, and after.
#[test]
fn postgres_lists_the_invitations_rust_lists() {
    use rules::people::{InvitationState, invitation_listed, invitation_status};
    use rules::sql::invitation_listed as listed_sql;
    use rules::{ClosedList, Millis};
    let now = Millis(1_000_000_000);
    let offsets = [-3_600_000_i64, 0, 1_000, 172_800_000];
    let mut rows = Vec::new();
    let mut expected = Vec::new();
    for state in InvitationState::ALL {
        for off in offsets {
            let i = rows.len();
            rows.push(format!(
                "({i}, '{}', now() + make_interval(secs => {}))",
                state.as_str(),
                off as f64 / 1000.0
            ));
            let status = invitation_status(*state, now + Millis(off), now);
            if invitation_listed(status) {
                expected.push(i.to_string());
            }
        }
    }
    let sql = format!(
        "BEGIN;\nCREATE TEMP TABLE invitations (i int, state text, expires_at timestamptz);\n\
         INSERT INTO invitations VALUES {};\n\
         SELECT i FROM invitations WHERE {} ORDER BY i;\nROLLBACK;\n",
        rows.join(", "),
        listed_sql()
    );
    let got: Vec<String> = psql(&url(), &sql)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(got, expected);
}

/// The CHECKs of big project files (`rules::sql::project_file_*_checks`) are valid in Postgres,
/// take the rows the rules make, and refuse the ones they call impossible.
#[test]
fn the_big_file_checks_hold_in_postgres() {
    use rules::sql::{project_file_upload_checks, project_file_version_checks};
    let h = "'\\x0000000000000000000000000000000000000000000000000000000000000000'::bytea";
    let mut sql = String::from("BEGIN;\n");
    sql.push_str(&format!(
        "CREATE TEMP TABLE uploads (state text, size bigint, pieces int, sha256 bytea, settled_at timestamptz, {});\n",
        project_file_upload_checks().join(", ")
    ));
    sql.push_str(&format!(
        "CREATE TEMP TABLE versions (size bigint, place text, file_kind text, media_type text, preview text, content bytea, {});\n",
        project_file_version_checks().join(", ")
    ));
    let good = [
        format!("INSERT INTO uploads VALUES ('begun', 1048577, 0, {h}, NULL)"),
        format!("INSERT INTO uploads VALUES ('committed', 5368709120, 320, {h}, now())"),
        format!("INSERT INTO uploads VALUES ('abandoned', 67108865, 5, {h}, now())"),
        // A row from before: no place, kind or preview yet; a delete.
        "INSERT INTO versions (size, content) VALUES (10, '\\x00')".to_owned(),
        "INSERT INTO versions VALUES (NULL, NULL, NULL, NULL, NULL, NULL)".to_owned(),
        "INSERT INTO versions VALUES (1048576, 'database', 'text', 'text/plain', 'none', '\\x00')"
            .to_owned(),
        "INSERT INTO versions VALUES (1048577, 'bucket', 'picture', 'image/png', 'waiting', NULL)"
            .to_owned(),
        "INSERT INTO versions VALUES (5368709120, 'bucket', 'video', 'video/mp4', 'none', NULL)"
            .to_owned(),
    ];
    let bad = [
        format!("INSERT INTO uploads VALUES ('begun', 1048576, 0, {h}, NULL)"),
        format!("INSERT INTO uploads VALUES ('begun', 5368709121, 0, {h}, NULL)"),
        format!("INSERT INTO uploads VALUES ('begun', 2000000, 10001, {h}, NULL)"),
        format!("INSERT INTO uploads VALUES ('begun', 2000000, 0, {h}, now())"),
        format!("INSERT INTO uploads VALUES ('committed', 2000000, 0, {h}, NULL)"),
        format!("INSERT INTO uploads VALUES ('sending', 2000000, 0, {h}, NULL)"),
        "INSERT INTO uploads VALUES ('begun', 2000000, 0, '\\x00', NULL)".to_owned(),
        "INSERT INTO versions VALUES (1048577, 'database', 'text', 'text/plain', 'none', '\\x00')"
            .to_owned(),
        "INSERT INTO versions VALUES (10, 'bucket', 'text', 'text/plain', 'none', NULL)".to_owned(),
        "INSERT INTO versions VALUES (2000000, 'bucket', 'video', 'video/mp4', 'none', '\\x00')"
            .to_owned(),
        "INSERT INTO versions VALUES (5368709121, 'bucket', 'video', 'video/mp4', 'none', NULL)"
            .to_owned(),
        "INSERT INTO versions VALUES (2000000, 'bucket', NULL, 'video/mp4', 'none', NULL)"
            .to_owned(),
        "INSERT INTO versions VALUES (10, 'database', 'movie', 'text/plain', 'none', '\\x00')"
            .to_owned(),
        "INSERT INTO versions VALUES (10, 'database', 'text', 'text/plain', 'maybe', '\\x00')"
            .to_owned(),
        "INSERT INTO versions VALUES (NULL, 'database', 'text', 'text/plain', 'none', NULL)"
            .to_owned(),
    ];
    for g in &good {
        sql.push_str(g);
        sql.push_str(";\n");
    }
    for (i, b) in bad.iter().enumerate() {
        sql.push_str(&format!(
            "DO $do$ BEGIN {b}; RAISE EXCEPTION 'bad row {i} was accepted'; \
             EXCEPTION WHEN check_violation THEN NULL; END $do$;\n"
        ));
    }
    sql.push_str("ROLLBACK;\n");
    psql(&url(), &sql);
}
