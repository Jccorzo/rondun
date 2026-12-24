//! The words screens show: one word per state, from a closed list (plan 01, 3.10; plan 02, 2.1).
//!
//! The server and the local core send one word, the allowed actions ([`crate::actions`]) and
//! their own time. Screens show the word they receive; a word they don't know is shown as it is,
//! with "Update the app to see this properly", never mapped to the nearest known one.

pub use crate::claim::ClaimStatus;
pub use crate::item::ItemStatus;
pub use crate::message::MessageWord;
pub use crate::note::NoteWord;
pub use crate::project::{FolderState, ShortcutStatus};
pub use crate::project_file::{FileStatus, FileWord, HeldBack, VersionStatus, Visibility};
pub use crate::repository::ShareStatus;
pub use crate::session::SessionWord;
pub use crate::setup::ConnectionWord;

use crate::{ClosedList, ListInfo};

/// The sentence a screen shows beside a word it doesn't know.
pub const UNKNOWN_WORD_HINT: &str = "Update the app to see this properly";

/// The lists whose words reach screens, in the order generated files list them.
pub fn screen_words() -> Vec<ListInfo> {
    fn info<T: ClosedList>() -> ListInfo {
        ListInfo {
            list: T::LIST,
            words: T::ALL.iter().map(|m| (m.as_str(), m.label())).collect(),
        }
    }
    vec![
        info::<SessionWord>(),
        info::<crate::attention::SessionGroup>(),
        info::<crate::attention::Card>(),
        info::<crate::attention::Dot>(),
        info::<crate::attention::OthersWord>(),
        info::<crate::attention::AsideWord>(),
        info::<crate::attention::TeamCopyAnswer>(),
        info::<crate::project_file::PlanApproval>(),
        info::<crate::project_file::CopyAnswer>(),
        info::<crate::fence::FenceSupport>(),
        info::<crate::fence::FenceRefusal>(),
        info::<crate::stop::StopKind>(),
        info::<crate::stop::StopState>(),
        info::<crate::session_link::LinkReason>(),
        info::<crate::settings::ContinueWith>(),
        info::<crate::settings::TeamFeatures>(),
        info::<crate::settings::ShareCounts>(),
        info::<crate::settings::PilotPhase>(),
        info::<crate::settings::NewRepositories>(),
        info::<crate::settings::LinkQuestions>(),
        info::<crate::moves::MoveHistory>(),
        info::<crate::moves::JoinAllOutcome>(),
        info::<crate::people::CloudAccess>(),
        info::<crate::people::SignInMethod>(),
        info::<crate::email::MailState>(),
        info::<ItemStatus>(),
        info::<ClaimStatus>(),
        info::<ShareStatus>(),
        info::<MessageWord>(),
        info::<NoteWord>(),
        info::<ConnectionWord>(),
        info::<FileWord>(),
        info::<FileStatus>(),
        info::<VersionStatus>(),
        info::<Visibility>(),
        info::<HeldBack>(),
        info::<crate::project_file::Place>(),
        info::<crate::plan_order::Place>(),
        info::<crate::project_upload::UploadStatus>(),
        info::<crate::project_presence::Presence>(),
        info::<crate::project_presence::PresenceAction>(),
        info::<crate::project_presence::TransferDirection>(),
        info::<crate::project_presence::FetchFailure>(),
        info::<crate::project_media::FileKind>(),
        info::<crate::project_media::PreviewState>(),
        info::<ShortcutStatus>(),
        info::<FolderState>(),
    ]
}

/// A sentence with `{placeholders}`, as the generated lists carry it: its name, its text, and
/// what fills each placeholder. Screens that are not Rust (the web app) fill these instead of
/// keeping their own copy of a sentence; Rust code calls the function named in `doc`, which
/// fills the same text with [`fill`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Template {
    pub name: &'static str,
    pub text: &'static str,
    pub doc: &'static str,
}

/// Fills `{name}` placeholders of `template` with `values`, in one pass: a value is put in as it
/// is, also when it holds braces itself. A placeholder without a value is left as it is.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    for part in parts(template) {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Slot { name, written } => {
                let value = values.iter().find(|(n, _)| *n == name);
                out.push_str(value.map_or(written, |(_, v)| v));
            }
        }
    }
    out
}

/// One part of a template: text, or a placeholder by its name and as it is written.
pub(crate) enum Part<'a> {
    Text(&'a str),
    Slot { name: &'a str, written: &'a str },
}

/// The parts of a template, in order.
pub(crate) fn parts(template: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let inside = &rest[open + 1..];
        // The brace that comes next closes this one, or else this one is text.
        let Some(end) = inside.find(['{', '}']) else {
            break;
        };
        let at = open + 1 + end;
        if rest[at..].starts_with('}') {
            out.push(Part::Text(&rest[..open]));
            out.push(Part::Slot {
                name: &inside[..end],
                written: &rest[open..=at],
            });
            rest = &rest[at + 1..];
        } else {
            out.push(Part::Text(&rest[..at]));
            rest = &rest[at..];
        }
    }
    out.push(Part::Text(rest));
    out
}

/// Every templated sentence screens show, for the generated lists (`templates` in
/// `contract/schema.json`), in a fixed order. Lists of words a template uses are in
/// [`calendar_words`].
pub fn templates() -> Vec<Template> {
    use crate::{attention, moves, people, session_link, settings, stop};
    let mut out = vec![
        Template {
            name: "limit_has_reset",
            text: stop::LIMIT_HAS_RESET,
            doc: "stop::limit_reset_line, once the reset time has passed",
        },
        Template {
            name: "limit_resets_today",
            text: stop::LIMIT_RESETS_TODAY,
            doc: "stop::limit_reset_line, later today; {time} is HH:MM on the reader's clock",
        },
        Template {
            name: "limit_resets_tomorrow",
            text: stop::LIMIT_RESETS_TOMORROW,
            doc: "stop::limit_reset_line, tomorrow on the reader's clock",
        },
        Template {
            name: "limit_resets_on",
            text: stop::LIMIT_RESETS_ON,
            doc: "stop::limit_reset_line, a later day; {day} is reset_day",
        },
        Template {
            name: "wait_until_today",
            text: stop::WAIT_UNTIL_TODAY,
            doc: "stop::wait_until_label, later today",
        },
        Template {
            name: "wait_until_tomorrow",
            text: stop::WAIT_UNTIL_TOMORROW,
            doc: "stop::wait_until_label, tomorrow",
        },
        Template {
            name: "wait_until_on",
            text: stop::WAIT_UNTIL_ON,
            doc: "stop::wait_until_label, a later day; {day} is reset_day",
        },
        Template {
            name: "reset_day",
            text: stop::RESET_DAY,
            doc: "a later day: {weekday} from calendar_words.weekdays (Monday first), {date} the day of the month without a leading zero, {month} from calendar_words.months",
        },
        Template {
            name: "trial_days_left",
            text: people::TRIAL_DAYS_LEFT,
            doc: "people::trial_line, two days or more left; {days} is whole days, rounded up",
        },
        Template {
            name: "trial_last_day",
            text: people::TRIAL_LAST_DAY,
            doc: "people::trial_line, one day or less left",
        },
        Template {
            name: "trial_ended",
            text: people::TRIAL_ENDED,
            doc: "people::trial_line, once the trial ended",
        },
        Template {
            name: "cloud_ended_team",
            text: people::CLOUD_ENDED_TEAM,
            doc: "people::may_use_cloud for a team; {team} is its name",
        },
        Template {
            name: "moving_to",
            text: moves::MOVING_TO,
            doc: "moves::moving_line, while a move waits for the server",
        },
        Template {
            name: "move_to_a_team",
            text: moves::MOVE_TO_A_TEAM,
            doc: "moves::MOVE_TO_A_TEAM, the button that opens the list of repositories that can move to a team, and the list's title",
        },
        Template {
            name: "move_to",
            text: moves::MOVE_TO,
            doc: "moves::move_to_label, the list's button once a team is chosen; {team} is its name",
        },
        Template {
            name: "history_question",
            text: moves::HISTORY_QUESTION,
            doc: "moves::HISTORY_QUESTION, before the labels of move_history",
        },
        Template {
            name: "new_repositories_heading",
            text: settings::NEW_REPOSITORIES_HEADING,
            doc: "settings::NEW_REPOSITORIES_HEADING, before the labels of new_repositories",
        },
        Template {
            name: "continued_in",
            text: session_link::CONTINUED_IN,
            doc: "session_link::continued_in, on the session whose work went on in another tool",
        },
        Template {
            name: "continued_in_another",
            text: session_link::CONTINUED_IN_ANOTHER,
            doc: "session_link::continued_in, when it went on in the same tool",
        },
        Template {
            name: "continued_from",
            text: session_link::CONTINUED_FROM,
            doc: "session_link::continued_from, on the session the work went to",
        },
        Template {
            name: "continued_from_another",
            text: session_link::CONTINUED_FROM_ANOTHER,
            doc: "session_link::continued_from, when it came from the same tool",
        },
        Template {
            name: "team_copy_question",
            text: attention::TEAM_COPY_QUESTION,
            doc: "attention::team_copy_question, the question of the card team_has_it",
        },
        Template {
            name: "work_in_team",
            text: attention::WORK_IN_TEAM,
            doc: "attention::work_in_team_label, the button of the answer team",
        },
    ];
    out.extend(people_templates());
    out.extend(crate::plan_order::words::templates());
    out
}

/// The sentences of email sign-in, invitations, sign-in methods and machine approval
/// (`email`, `people`, `limit`). Sentences without a placeholder are here too, so the web app
/// shows the same words as the server and the desktop app.
fn people_templates() -> Vec<Template> {
    use crate::{email, limit, people};
    macro_rules! t {
        ($($name:literal $text:expr, $doc:literal;)+) => {
            vec![$(Template { name: $name, text: $text, doc: $doc }),+]
        };
    }
    t! {
        "email_label" email::EMAIL_LABEL, "email::EMAIL_LABEL, the address field's label";
        "continue_with_email" email::CONTINUE_WITH_EMAIL, "email::CONTINUE_WITH_EMAIL, the sign-in page's first button";
        "continue_with_github" email::CONTINUE_WITH_GITHUB, "email::CONTINUE_WITH_GITHUB, the sign-in page's GitHub button";
        "code_sent" email::CODE_SENT, "email::CODE_SENT after a code was asked for; {email} is sent_to_display";
        "code_label" email::CODE_LABEL, "email::CODE_LABEL, the code field's label";
        "send_new_code" email::SEND_NEW_CODE, "email::SEND_NEW_CODE, enabled at resend_after";
        "use_another_address" email::USE_ANOTHER_ADDRESS, "email::USE_ANOTHER_ADDRESS, back to the address";
        "name_question" email::NAME_QUESTION, "email::NAME_QUESTION, the registration step; the field is filled with name_suggestion";
        "wrong_browser" email::WRONG_BROWSER, "email::email_code_step, a code or link used in another browser";
        "start_again" email::START_AGAIN, "email::no_code_here, no live code in this browser";
        "wrong_code" email::WRONG_CODE, "email::verify_answer, two or more tries left; {tries} is the number";
        "wrong_code_one_left" email::WRONG_CODE_ONE_LEFT, "email::verify_answer, one try left";
        "code_failed" email::CODE_FAILED, "email::verify_answer, the fifth wrong code";
        "code_expired" email::CODE_EXPIRED, "email::email_code_step, a code past its 10 minutes";
        "code_replaced" email::CODE_REPLACED, "email::email_code_step, a code a newer one replaced";
        "code_used" email::CODE_USED, "email::email_code_step, a code used already";
        "email_invalid" email::EMAIL_INVALID, "email::fold, not an address";
        "email_too_long" email::EMAIL_TOO_LONG, "email::fold, more than 254 bytes";
        "email_off_sign_in" email::EMAIL_OFF_SIGN_IN, "email::email_available, sign-in while email is off (auth_methods.email_note)";
        "email_paused_sign_in" email::EMAIL_PAUSED_SIGN_IN, "email::email_available, sign-in past the daily ceiling (auth_methods.email_note)";
        "email_off" email::EMAIL_OFF, "email::email_available, adding an address while email is off";
        "email_paused" email::EMAIL_PAUSED, "email::email_available, any email past the daily ceiling";
        "email_off_invitation" email::EMAIL_OFF_INVITATION, "email::email_available, an invitation by email while email is off";
        "email_paused_invitation" email::EMAIL_PAUSED_INVITATION, "email::email_available, an invitation by email past the daily ceiling";
        "mail_failed" email::MAIL_FAILED, "email::MAIL_FAILED, an email whose mail_state is failed";
        "code_subject" email::CODE_SUBJECT, "email: a code's subject; {code} is the six digits";
        "sign_in_code_intro" email::SIGN_IN_CODE_INTRO, "email: a sign-in code's first line";
        "add_email_code_intro" email::ADD_EMAIL_CODE_INTRO, "email: an add-email code's first line";
        "sign_in_button" email::SIGN_IN_BUTTON, "email: the sign-in email's button";
        "add_email_button" email::ADD_EMAIL_BUTTON, "email: the add-email email's button";
        "code_runs_out" email::CODE_RUNS_OUT, "email: when a code runs out; {time} is HH:MM UTC";
        "ignore_if_not_you" email::IGNORE_IF_NOT_YOU, "email: the last line of a code's email";
        "invitation_subject" email::INVITATION_SUBJECT, "email: an invitation's subject; {inviter} and {team} are names";
        "invitation_intro" email::INVITATION_INTRO, "email: an invitation's first line; {role} is the role's label in small letters";
        "accept_button" email::ACCEPT_BUTTON, "email: an invitation's button";
        "invitation_for" email::INVITATION_FOR, "email: who may accept an invitation by email; {email} as typed";
        "invitation_runs_out" email::INVITATION_RUNS_OUT, "email::invitation_runs_out, the invitation email's last line; {date} like 19 December 2026 and {time} HH:MM, both in UTC";
        "methods_changed_subject" email::METHODS_CHANGED_SUBJECT, "email: the subject when sign-in methods change";
        "github_connected" email::GITHUB_CONNECTED, "email: a GitHub account was connected; {login} without @";
        "github_removed" email::GITHUB_REMOVED, "email: a GitHub account was removed";
        "email_added" email::EMAIL_ADDED, "email: an address was added (to the old and the new address)";
        "email_removed" email::EMAIL_REMOVED, "email: an address was removed or replaced";
        "not_you" email::NOT_YOU, "email: the last line of a methods-changed email; {url} is the account page";
        "wait_a_minute" limit::WAIT_A_MINUTE, "limit::wait_words, up to a minute";
        "wait_minutes" limit::WAIT_MINUTES, "limit::wait_words, 2 to 119 minutes; {n} rounded up";
        "wait_hours" limit::WAIT_HOURS, "limit::wait_words, from 2 hours; {n} rounded up";
        "too_many_codes_address" limit::TOO_MANY_CODES_ADDRESS, "limit::refusal, codes for one address; {wait} from wait_words";
        "too_many_codes_network" limit::TOO_MANY_CODES_NETWORK, "limit::refusal, codes from one network";
        "too_many_codes_start" limit::TOO_MANY_CODES_START, "limit::refusal, codes for one start in this browser";
        "too_many_invitations" limit::TOO_MANY_INVITATIONS, "limit::refusal, a team's invitations of the day";
        "too_many_sign_ins" limit::TOO_MANY_SIGN_INS, "limit::refusal, machine sign-ins or approvals from one network";
        "invitation_expired" people::INVITATION_EXPIRED, "people::invitation_step, an invitation that ran out";
        "wrong_email" people::WRONG_EMAIL, "people::invitation_step, accepted by another account; {email} is the invitation's address";
        "inviter_lapsed" people::INVITER_LAPSED, "people::invitation_step, the inviter can't invite any more";
        "already_member" people::ALREADY_MEMBER, "people::may_invite_address; {email} as typed";
        "invitation_exists" people::INVITATION_EXISTS, "people::may_invite_address, an open invitation for the address";
        "link_not_sent" people::LINK_NOT_SENT, "people::invitation_step, sending a link invitation again";
        "resend_wait" people::RESEND_WAIT, "people::invitation_step, sent again too soon; {wait} from wait_words";
        "resends_used_up" people::RESENDS_USED_UP, "people::invitation_step, sent again 5 times";
        "invitation_link_dead" people::INVITATION_LINK_DEAD, "people: not_found from the invitation preview or accept";
        "join_question" people::JOIN_QUESTION, "people::JOIN_QUESTION, the invitation page; {role} in small letters";
        "invited_line" people::INVITED_LINE, "people::INVITED_LINE, an invitation by email in a list; {ago} like 2 min ago";
        "invitation_opened" people::INVITATION_OPENED, "people::invitation_opened_line, an open invitation whose link was opened; {ago} like 3 min ago, from opened_at";
        "invitation_not_opened" people::INVITATION_NOT_OPENED, "people::invitation_opened_line, an open invitation nobody opened yet";
        "runs_out_in_a_minute" people::RUNS_OUT_IN_A_MINUTE, "people::invitation_runs_out_line, an open invitation with under 2 minutes left";
        "runs_out_in_minutes" people::RUNS_OUT_IN_MINUTES, "people::invitation_runs_out_line, 2 to 59 minutes left; {n} is whole minutes, rounded down";
        "runs_out_in_an_hour" people::RUNS_OUT_IN_AN_HOUR, "people::invitation_runs_out_line, 1 hour to under 2 hours left";
        "runs_out_in_hours" people::RUNS_OUT_IN_HOURS, "people::invitation_runs_out_line, 2 to 23 hours left; {n} is whole hours, rounded down";
        "runs_out_tomorrow" people::RUNS_OUT_TOMORROW, "people::invitation_runs_out_line, a day or more left and expires_at on the reader's next day; {time} is HH:MM on the reader's clock";
        "runs_out_on" people::RUNS_OUT_ON, "people::invitation_runs_out_line, a later day; {day} is reset_day and {time} HH:MM, both on the reader's clock";
        "invitation_accepted_by" people::INVITATION_ACCEPTED_BY, "people::invitation_outcome, accepted; {person} is accepted_by's name";
        "invitation_was_accepted" people::INVITATION_WAS_ACCEPTED, "people::invitation_outcome, accepted, by nobody known (accepted_by left out)";
        "invitation_was_revoked" people::INVITATION_WAS_REVOKED, "people::invitation_outcome, revoked, to an admin";
        "invitation_revoked_ask" people::INVITATION_REVOKED_ASK, "people::invitation_outcome, revoked, on the invitation page";
        "invitation_ran_out" people::INVITATION_RAN_OUT, "people::invitation_outcome, expired, to an admin (the invitation page says invitation_expired)";
        "already_in_team" people::ALREADY_IN_TEAM, "people::invitation_outcome, on the invitation page when the reader is in the team; {team} is its name";
        "create_link_instead" people::CREATE_LINK_INSTEAD, "people::CREATE_LINK_INSTEAD, beside the invite-by-email form";
        "sign_in_question" people::SIGN_IN_QUESTION, "people::SIGN_IN_QUESTION, the machine-approval page; {machine} and {person} are names";
        "sign_in_check_code" people::SIGN_IN_CHECK_CODE, "people::SIGN_IN_CHECK_CODE, under the question; {code} like ABCD-EFGH";
        "sign_in_approved" people::SIGN_IN_APPROVED, "people::SIGN_IN_APPROVED, after approving";
        "sign_in_refused" people::SIGN_IN_REFUSED, "people::SIGN_IN_REFUSED, after refusing";
        "sign_in_code_expired" people::SIGN_IN_CODE_EXPIRED, "people::sign_in_decide, a code that ran out";
        "sign_in_was_approved" people::SIGN_IN_WAS_APPROVED, "people::sign_in_decide, approved already";
        "sign_in_was_refused" people::SIGN_IN_WAS_REFUSED, "people::sign_in_decide, refused already";
        "sign_in_open_page" people::SIGN_IN_OPEN_PAGE, "people::SIGN_IN_OPEN_PAGE, the command while it waits; {url} is approve_url";
        "sign_in_approve_on_page" people::SIGN_IN_APPROVE_ON_PAGE, "people::SIGN_IN_APPROVE_ON_PAGE, the desktop app above the code";
        "sign_in_code_works" people::SIGN_IN_CODE_WORKS, "people::SIGN_IN_CODE_WORKS, under the code";
        "signed_out_hint" people::SIGNED_OUT_HINT, "people::SIGNED_OUT_HINT, the desktop app while signed out";
        "name_length" people::NAME_LENGTH, "people::person_name refused";
        "email_taken" people::EMAIL_TAKEN, "people::may_add_email, the address is another account's";
        "github_taken" people::GITHUB_TAKEN, "people::may_connect_github, the GitHub account is another rondun account's";
        "other_github" people::OTHER_GITHUB, "people::may_connect_github, another GitHub account is connected";
        "no_email" people::NO_EMAIL, "people::may_remove_method, no address";
        "no_github" people::NO_GITHUB, "people::may_remove_method, no GitHub account";
        "email_method_line" people::EMAIL_METHOD_LINE, "people::EMAIL_METHOD_LINE, the account screen; {email} as typed";
        "github_method_line" people::GITHUB_METHOD_LINE, "people::GITHUB_METHOD_LINE, the account screen; {login} without @";
        "methods_heading" people::METHODS_HEADING, "people::METHODS_HEADING, the account screen's heading";
        "connect_github_first" people::CONNECT_GITHUB_FIRST, "people::CONNECT_GITHUB_FIRST, an email-only person and GitHub-only features";
    }
}

/// The lists of words templates use: `weekdays` (Monday first) and `months` (January first).
pub fn calendar_words() -> [(&'static str, &'static [&'static str]); 2] {
    [
        ("weekdays", &crate::stop::WEEKDAYS),
        ("months", &crate::stop::MONTHS),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_words_are_the_six_of_plan_01() {
        assert_eq!(
            SessionWord::words(),
            [
                "working",
                "waiting",
                "stopped",
                "quiet",
                "taken_over",
                "ended"
            ]
        );
        assert_eq!(
            ShareStatus::words(),
            ["only_here", "waiting", "shared", "refused"]
        );
        assert_eq!(
            ItemStatus::words(),
            [
                "ready",
                "in_progress",
                "paused",
                "in_review",
                "done",
                "held"
            ]
        );
        assert_eq!(screen_words().len(), 47);
    }

    #[test]
    fn templates_have_unique_names_and_fill_their_placeholders() {
        let mut names = std::collections::BTreeSet::new();
        for t in templates() {
            assert!(names.insert(t.name), "{} twice", t.name);
            assert!(!t.text.is_empty() && !t.doc.is_empty(), "{}", t.name);
        }
        assert_eq!(
            fill(
                crate::stop::LIMIT_RESETS_ON,
                &[("day", "Fri 18 Dec"), ("time", "10:00")]
            ),
            "The limit resets on Fri 18 Dec at 10:00."
        );
        assert_eq!(fill("a {b} {c}", &[("b", "x")]), "a x {c}");
    }

    /// A value comes from a person or a file: braces in it are text.
    #[test]
    fn a_value_with_braces_stays_as_it_is() {
        let title = "Say {n} in the mail";
        assert_eq!(
            fill(
                "Waits for {name}, but {n} plans have this name",
                &[("name", title), ("n", "2")]
            ),
            "Waits for Say {n} in the mail, but 2 plans have this name"
        );
        assert_eq!(fill("{a} {b}", &[("a", "{b}"), ("b", "{a}")]), "{b} {a}");
        // Braces of the template that name no value.
        assert_eq!(fill("{ {a} } {} {", &[("a", "x")]), "{ x } {} {");
    }
}
