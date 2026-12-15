use rules::{ClosedList, Millis, fence::*, session::Agent};

const PASS: ProbeResult<'static> = ProbeResult {
    agent: Agent::Codex,
    os: Os::MacOs("27"),
    tool_version: "1",
    checked_at: Millis(5),
    result: Ok(()),
};

fn check(probe: ProbeResult<'_>, now: Millis) -> Result<(), FenceRefusal> {
    support(
        PASS.agent,
        PASS.os,
        Some(PASS.tool_version),
        true,
        Some(probe),
        now,
    )
}

#[test]
fn support_refuses_windows() {
    assert_eq!(
        support(
            PASS.agent,
            Os::Windows,
            Some("1"),
            true,
            Some(PASS),
            Millis(5)
        ),
        Err(FenceRefusal::Windows)
    );
}

#[test]
fn support_refuses_a_failed_probe() {
    let failure = Err(FenceRefusal::ProbeFailed);
    assert_eq!(
        check(
            ProbeResult {
                result: failure,
                ..PASS
            },
            Millis(6)
        ),
        failure
    );
    assert_eq!(
        support(PASS.agent, PASS.os, None, true, Some(PASS), Millis(5)),
        Err(FenceRefusal::ToolMissing)
    );
    assert_eq!(
        support(PASS.agent, PASS.os, Some("1"), false, Some(PASS), Millis(5)),
        Err(FenceRefusal::NoSandboxTool)
    );
}

#[test]
fn support_refuses_a_probe_older_than_its_validity() {
    let end = PASS.checked_at + PROBE_VALID_FOR;
    assert_eq!(check(PASS, end - Millis(1)), Ok(()));
    for now in [Millis(4), end, end + Millis(1)] {
        assert_eq!(check(PASS, now), Err(FenceRefusal::ProbeRequired));
    }
}

#[test]
fn require_a_matching_probe() {
    let required = Err(FenceRefusal::ProbeRequired);
    assert_eq!(
        support(PASS.agent, PASS.os, Some("1"), true, None, Millis(5)),
        required
    );
    for probe in [
        ProbeResult {
            agent: Agent::Cursor,
            ..PASS
        },
        ProbeResult {
            tool_version: "2",
            ..PASS
        },
        ProbeResult {
            os: Os::MacOs("28"),
            ..PASS
        },
        ProbeResult {
            os: Os::Linux("27"),
            ..PASS
        },
    ] {
        assert_eq!(check(probe, Millis(6)), required);
    }
}

#[test]
fn denied_for_never_lists_nothing() {
    for &agent in Agent::ALL {
        let denied = denied_for(agent);
        assert!(denied.contains(&".agents"));
        for &(owner, folder) in PRIVATE_FOLDERS {
            assert_eq!(denied.contains(&folder), owner != Some(agent));
        }
    }
    assert!(denied_for(Agent::Codex).contains(&".claude.json"));
}
