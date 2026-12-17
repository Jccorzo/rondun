//! Signing in and adding an address by email, with a one-time code and no password, and the
//! email the server sends.
//!
//! **Addresses.** [`fold`] reads an address as typed: it keeps the text for display and folds a
//! copy (trimmed, lower case) that is the one key an account, a code and an invitation are found
//! by. Nothing else is changed: no dot or plus stripping.
//!
//! **Codes.** A browser asks for a code for an address ([`EmailCodePurpose`]): to sign in (an
//! account is made when none has the address), or to add the address to the signed-in account.
//! The server keeps one row per code ([`EmailCodeState`]): the code's HMAC, the one-time link's
//! hash, and the hash of the [`BINDING_COOKIE`] of the browser that asked. A code or a link works
//! only in that browser, for [`CODE_LIFETIME`]; a wrong code counts, and the fifth kills it.
//! `expired` is decided on read ([`email_code_status`]). Every move is [`email_code_step`].
//!
//! **Mail.** Every email is written to an outbox row in the same transaction as the code or the
//! invitation it carries, then sent ([`MailState`], [`mail_step`]); a sweep retries.
//!
//! **Machine sign-in codes.** A machine that signs in shows a code rondun made
//! ([`approve_code_from_random`], `ABCD-EFGH`); a signed-in person approves it on the web
//! (`people::sign_in_decide`).
//!
//! Nothing here reads a clock or makes a random number: the server passes both in.

use crate::limit::RateKind;
use crate::refusal::{Code, Refusal};
use crate::{Millis, closed_list};

// ---- Addresses ----

/// The longest address, in bytes (RFC 5321).
pub const MAX_ADDRESS: usize = 254;

/// An address as typed (`display`) and as found (`folded`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// Trimmed and lower case: the key of accounts, codes and invitations.
    pub folded: String,
    /// Trimmed, as the person typed it: what screens and emails show.
    pub display: String,
}

/// Reads an address. Refused (`bad_input`, with [`EMAIL_INVALID`] or [`EMAIL_TOO_LONG`]): no
/// `@` or more than one, nothing before or after it, a space or a control character, more than
/// [`MAX_ADDRESS`] bytes, or a domain without a dot between two names (`a@b`, `a@.b`, `a@b.`,
/// `a@b..c`).
pub fn fold(input: &str) -> Result<Address, Refusal> {
    let display = input.trim();
    let invalid = || Err(Refusal::with_message(Code::BadInput, EMAIL_INVALID));
    if display.len() > MAX_ADDRESS {
        return Err(Refusal::with_message(Code::BadInput, EMAIL_TOO_LONG));
    }
    if display.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return invalid();
    }
    let mut parts = display.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return invalid();
    };
    if local.is_empty() || !domain.contains('.') || domain.split('.').any(str::is_empty) {
        return invalid();
    }
    let folded = display.to_lowercase();
    if folded.len() > MAX_ADDRESS {
        return Err(Refusal::with_message(Code::BadInput, EMAIL_TOO_LONG));
    }
    Ok(Address {
        folded,
        display: display.to_owned(),
    })
}

/// What a new account is called until the person changes it: the part before the `@`, at most
/// `people::NAME_MAX` characters. The registration step shows it, editable.
pub fn name_from_address(display: &str) -> String {
    let local = display.split('@').next().unwrap_or(display).trim();
    local.chars().take(crate::people::NAME_MAX).collect()
}

/// [`fold`]: not an address.
pub const EMAIL_INVALID: &str = "Enter an email address, such as ana@example.com.";
/// [`fold`]: too long.
pub const EMAIL_TOO_LONG: &str = "An email address has at most 254 characters.";

// ---- The code a person types ----

/// How many digits an email code has.
pub const CODE_DIGITS: usize = 6;

/// A code as the person typed it, in its one form (six digits), or `None`. Spaces and dashes
/// are dropped: "482 913" and "482-913" are "482913".
pub fn normalize_code(input: &str) -> Option<String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (digits.len() == CODE_DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// A new email code from a source of random bytes, each digit equally likely: bytes from 250 up
/// are skipped.
pub fn code_from_random(mut next: impl FnMut() -> u8) -> String {
    let mut out = String::with_capacity(CODE_DIGITS);
    while out.len() < CODE_DIGITS {
        let b = next();
        if b < 250 {
            out.push(char::from(b'0' + b % 10));
        }
    }
    out
}

// ---- The code a machine shows ----

/// The symbols of a machine's sign-in code: capital letters and digits without the ones people
/// confuse (`0 O 1 I L`). 31 symbols.
pub const APPROVE_ALPHABET: &str = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// How many symbols a machine's sign-in code has; it is shown as two groups of four.
pub const APPROVE_CODE_LEN: usize = 8;

/// A machine's sign-in code in its one form, `ABCD-EFGH`, or `None`. Small letters are read as
/// capitals; spaces and dashes are dropped. The server keys `sign_ins` by the hash of this form,
/// and the approval page's link carries it (`people::device_url`).
pub fn normalize_approve_code(input: &str) -> Option<String> {
    let chars: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (chars.len() == APPROVE_CODE_LEN && chars.chars().all(|c| APPROVE_ALPHABET.contains(c)))
        .then(|| format_approve_code(&chars))
}

fn format_approve_code(chars: &str) -> String {
    format!("{}-{}", &chars[..4], &chars[4..])
}

/// A new machine sign-in code from a source of random bytes, each symbol equally likely: bytes
/// from 248 (31 × 8) up are skipped.
pub fn approve_code_from_random(mut next: impl FnMut() -> u8) -> String {
    let alphabet = APPROVE_ALPHABET.as_bytes();
    let mut chars = String::with_capacity(APPROVE_CODE_LEN);
    while chars.len() < APPROVE_CODE_LEN {
        let b = next();
        if b < 248 {
            chars.push(char::from(alphabet[usize::from(b % 31)]));
        }
    }
    format_approve_code(&chars)
}

// ---- Times and limits ----

/// How long an email code works.
pub const CODE_LIFETIME: Millis = Millis::minutes(10);
/// How long an email's one-time link works: the same row as the code, so the same time.
pub const LINK_LIFETIME: Millis = CODE_LIFETIME;
/// How long the browser's binding cookie lives. Longer than a code, so the last code sent can be
/// typed until it runs out.
pub const BINDING_LIFETIME: Millis = Millis::minutes(15);
/// The cookie that binds a code to the browser that asked for it: `HttpOnly`, `SameSite=Lax`,
/// `Secure` in production, [`BINDING_LIFETIME`]. Only its SHA-256 is kept.
pub const BINDING_COOKIE: &str = "rondun_email_sign_in";
/// "Send a new code" is offered this long after the last code was sent.
pub const RESEND_AFTER: Millis = Millis::MINUTE;
/// Wrong codes a code takes: the one that reaches this kills it (`failed`).
pub const MAX_ATTEMPTS: i32 = 5;
/// The one-time link's secret, in bytes; written as 64 hexadecimal digits.
pub const LINK_SECRET_BYTES: usize = 32;
/// The limits `POST /v0/auth/email/start` counts, in this order (`limit`): the address's, the
/// network's, the browser start's, then the server's daily ceiling.
pub const CODE_START_LIMITS: &[RateKind] = &[
    RateKind::CodesPerAddressMinute,
    RateKind::CodesPerAddressHour,
    RateKind::CodesPerAddressDay,
    RateKind::CodesPerIpHour,
    RateKind::CodesPerStart,
    RateKind::MailPerDay,
];

// ---- Whether the server sends email ----

closed_list! {
    /// Whether the server sends email now. `paused` is decided when read: the daily ceiling
    /// (`limit::RateKind::MailPerDay`) was reached today.
    pub enum EmailService("email_service") {
        On = "on", "On",
        /// `RONDUN_EMAIL=off`: no mailer.
        Off = "off", "Off",
        /// The daily ceiling was reached; it is on again at the next UTC day.
        Paused = "paused", "Paused for today",
    }
}

/// What an email would be for, so a refusal names the way around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailUse {
    SignIn,
    AddEmail,
    Invitation,
}

/// The guard before anything sends email: `email_off` with the way around it.
pub fn email_available(service: EmailService, use_: EmailUse) -> Result<(), Refusal> {
    let message = match (service, use_) {
        (EmailService::On, _) => return Ok(()),
        (EmailService::Off, EmailUse::SignIn) => EMAIL_OFF_SIGN_IN,
        (EmailService::Paused, EmailUse::SignIn) => EMAIL_PAUSED_SIGN_IN,
        (EmailService::Off, EmailUse::AddEmail) => EMAIL_OFF,
        (EmailService::Paused, EmailUse::AddEmail) => EMAIL_PAUSED,
        (EmailService::Off, EmailUse::Invitation) => EMAIL_OFF_INVITATION,
        (EmailService::Paused, EmailUse::Invitation) => EMAIL_PAUSED_INVITATION,
    };
    Err(Refusal::with_message(Code::EmailOff, message))
}

/// Email sign-in while the server sends no email.
pub const EMAIL_OFF_SIGN_IN: &str = "Email sign-in is off on this server. Continue with GitHub.";
/// Email sign-in past the daily ceiling.
pub const EMAIL_PAUSED_SIGN_IN: &str = "Email sign-in is paused for today; continue with GitHub.";
/// Adding an address while the server sends no email.
pub const EMAIL_OFF: &str = "Email is off on this server.";
/// Any email past the daily ceiling.
pub const EMAIL_PAUSED: &str = "Email is paused for today. Try again tomorrow.";
/// An invitation by email while the server sends no email.
pub const EMAIL_OFF_INVITATION: &str =
    "Email is off on this server. Create an invitation link instead.";
/// An invitation by email past the daily ceiling.
pub const EMAIL_PAUSED_INVITATION: &str =
    "Email is paused for today. Create an invitation link instead.";

// ---- An email code's lifecycle ----

closed_list! {
    /// What a code is for: the column `email_codes.purpose`.
    pub enum EmailCodePurpose("email_code_purpose") {
        /// Sign in, or sign up when no account has the address.
        SignIn = "sign_in", "Sign in",
        /// Add the address to the signed-in account (`email_codes.user_id`), replacing the one it
        /// has.
        AddEmail = "add_email", "Add an email address",
    }
}

closed_list! {
    /// An email code's stored state.
    pub enum EmailCodeState("email_code_state") {
        /// Sent, not used yet.
        Pending = "pending", "Waiting for the code",
        /// The right code for an address no account has: the person chooses a name
        /// (`POST /v0/auth/email/register`) before the account is made.
        Verified = "verified", "Waiting for a name",
        /// Used: the browser signed in, or the address was added.
        Used = "used", "Used",
        /// Wrong [`MAX_ATTEMPTS`] times.
        Failed = "failed", "Wrong too many times",
        /// A newer code for the same browser start took its place.
        Replaced = "replaced", "Replaced by a newer code",
    }
}

impl EmailCodeState {
    /// Pending or verified: the one live row of a browser start, not settled
    /// (`settled_at IS NULL`), and the only states that run out.
    pub fn is_open(self) -> bool {
        matches!(self, EmailCodeState::Pending | EmailCodeState::Verified)
    }
}

closed_list! {
    /// An email code as readers see it: `expired` is decided on read, never stored.
    pub enum EmailCodeStatus("email_code_status") {
        Pending = "pending", "Waiting for the code",
        Verified = "verified", "Waiting for a name",
        Used = "used", "Used",
        Failed = "failed", "Wrong too many times",
        Replaced = "replaced", "Replaced by a newer code",
        Expired = "expired", "Ran out",
    }
}

/// An email code's status at `now`: an open code past `expires_at` has run out.
pub fn email_code_status(
    state: EmailCodeState,
    expires_at: Millis,
    now: Millis,
) -> EmailCodeStatus {
    match state {
        _ if state.is_open() && !expires_at.is_after(now) => EmailCodeStatus::Expired,
        EmailCodeState::Pending => EmailCodeStatus::Pending,
        EmailCodeState::Verified => EmailCodeStatus::Verified,
        EmailCodeState::Used => EmailCodeStatus::Used,
        EmailCodeState::Failed => EmailCodeStatus::Failed,
        EmailCodeState::Replaced => EmailCodeStatus::Replaced,
    }
}

/// A move of an email code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailCodeMove {
    /// The person typed a code, or opened the link. One statement counts the attempt and moves
    /// the row:
    ///
    /// ```sql
    /// UPDATE rondun.email_codes
    ///    SET attempts = attempts + 1,
    ///        state = CASE WHEN <match> THEN (CASE WHEN $needs_name THEN 'verified' ELSE 'used' END)
    ///                     WHEN attempts + 1 >= 5 THEN 'failed' ELSE state END,
    ///        settled_at = CASE WHEN <match> AND NOT $needs_name OR attempts + 1 >= 5
    ///                          THEN now() END
    ///  WHERE id = $id AND state = 'pending' AND expires_at > now()
    ///    AND browser_binding_sha256 = $binding
    /// RETURNING state, attempts
    /// ```
    ///
    /// The code is compared through its HMAC inside the statement. A link is found by its id and
    /// its secret's hash; a wrong secret is `not_found` and counts nothing (it has 256 bits).
    Verify {
        /// The code (or the link's secret) is this row's.
        matches: bool,
        /// Wrong attempts before this one (`attempts`).
        attempts: i32,
        /// The request came with this row's binding cookie.
        same_browser: bool,
        /// A sign-in for an address no account has: wait for a name instead of signing in.
        needs_name: bool,
    },
    /// `POST /v0/auth/email/register` with a name, in the browser that verified the code.
    Register { same_browser: bool },
    /// A new code for the same browser start takes this one's place (the same transaction that
    /// inserts the new row).
    Replace,
}

/// The one function that moves an email code:
///
/// - `pending → used` (the right code), `pending → verified` (the right code, an account to make),
///   `pending → failed` (the fifth wrong code), `pending → pending` (a wrong code, counted);
/// - `verified → used` (registered);
/// - `pending | verified → replaced` (a newer code), at any time.
///
/// A refusal writes nothing. `Ok` writes the state (and, for `Verify`, `attempts + 1`); for a wrong
/// code [`verify_answer`] then gives the person's answer. Every move but `Replace` needs the code
/// unexpired and the same browser.
pub fn email_code_step(
    from: EmailCodeState,
    mv: EmailCodeMove,
    expires_at: Millis,
    now: Millis,
) -> Result<EmailCodeState, Refusal> {
    let same_browser = match mv {
        EmailCodeMove::Replace => {
            return if from.is_open() {
                Ok(EmailCodeState::Replaced)
            } else {
                Err(dead_code(from))
            };
        }
        EmailCodeMove::Verify { same_browser, .. } | EmailCodeMove::Register { same_browser } => {
            same_browser
        }
    };
    if !same_browser {
        return Err(Refusal::with_message(Code::NotAllowed, WRONG_BROWSER));
    }
    let wanted = match mv {
        EmailCodeMove::Verify { .. } => EmailCodeState::Pending,
        _ => EmailCodeState::Verified,
    };
    if from != wanted {
        return Err(if from.is_open() {
            Refusal::new(Code::WrongState)
        } else {
            dead_code(from)
        });
    }
    if !expires_at.is_after(now) {
        return Err(Refusal::with_message(Code::Expired, CODE_EXPIRED));
    }
    Ok(match mv {
        EmailCodeMove::Verify {
            matches: true,
            needs_name: true,
            ..
        } => EmailCodeState::Verified,
        EmailCodeMove::Verify { matches: true, .. } => EmailCodeState::Used,
        EmailCodeMove::Verify { attempts, .. } if attempts + 1 >= MAX_ATTEMPTS => {
            EmailCodeState::Failed
        }
        EmailCodeMove::Verify { .. } => EmailCodeState::Pending,
        EmailCodeMove::Register { .. } | EmailCodeMove::Replace => EmailCodeState::Used,
    })
}

/// The refusal for a code that can't be used any more, in its state's words.
fn dead_code(state: EmailCodeState) -> Refusal {
    let message = match state {
        EmailCodeState::Used => CODE_USED,
        EmailCodeState::Failed => CODE_FAILED,
        EmailCodeState::Replaced => CODE_REPLACED,
        EmailCodeState::Pending | EmailCodeState::Verified => {
            return Refusal::new(Code::WrongState);
        }
    };
    Refusal::with_message(Code::WrongState, message)
}

/// The answer to a `Verify` that [`email_code_step`] let through, from the state it wrote and the
/// attempts counted now: `Ok` for the right code; a wrong code is `bad_input` with the tries left,
/// or, the fifth, `wrong_state` with [`CODE_FAILED`].
pub fn verify_answer(to: EmailCodeState, attempts: i32) -> Result<(), Refusal> {
    match to {
        EmailCodeState::Used | EmailCodeState::Verified => Ok(()),
        EmailCodeState::Failed => Err(Refusal::with_message(Code::WrongState, CODE_FAILED)),
        EmailCodeState::Pending | EmailCodeState::Replaced => {
            let left = (MAX_ATTEMPTS - attempts).max(1);
            let message = if left == 1 {
                WRONG_CODE_ONE_LEFT.to_owned()
            } else {
                crate::words::fill(WRONG_CODE, &[("tries", &left.to_string())])
            };
            Err(Refusal::with_message(Code::BadInput, message))
        }
    }
}

/// A code typed in a browser that has no live start ([`BINDING_COOKIE`] missing, run out, or
/// its code settled): `not_found` with these words.
pub fn no_code_here() -> Refusal {
    Refusal::with_message(Code::NotFound, START_AGAIN)
}

closed_list! {
    /// What a verified code did: the answer of verify, link and register.
    pub enum EmailOutcome("email_outcome") {
        /// The browser is signed in (the session cookie is set).
        SignedIn = "signed_in", "Signed in",
        /// No account has this address: ask for a name, then register.
        NeedsName = "needs_name", "Choose a name",
        /// The address is now the signed-in account's.
        EmailAdded = "email_added", "Email added",
    }
}

/// Whether `next` is a path on the web app to land on after signing in: `/…`, not `//…`, no
/// backslash or control character, at most 2,000 bytes. Anything else lands on `/`.
pub fn next_ok(next: &str) -> bool {
    next.starts_with('/')
        && !next.starts_with("//")
        && next.len() <= 2_000
        && !next.chars().any(|c| c == '\\' || c.is_control())
}

/// The path of the web page a sign-in email's link opens. The link is
/// `<web app><EMAIL_LINK_PATH>#<code id>.<link secret>` ([`email_link_url`]): the secret stays in
/// the fragment, so no server or log sees it; the page posts it to `POST /v0/auth/email/link`.
/// A link is never used by a GET, so a mail scanner that opens links can't use it up.
pub const EMAIL_LINK_PATH: &str = "/sign-in/email";

/// The one-time link of an email code.
pub fn email_link_url(web_origin: &str, code_id: &str, secret: &str) -> String {
    format!(
        "{}{EMAIL_LINK_PATH}#{code_id}.{secret}",
        web_origin.trim_end_matches('/')
    )
}

// ---- The words of email sign-in ----

/// The email field's label.
pub const EMAIL_LABEL: &str = "Email";
/// The button that asks for a code.
pub const CONTINUE_WITH_EMAIL: &str = "Continue with email";
/// The button of GitHub sign-in.
pub const CONTINUE_WITH_GITHUB: &str = "Continue with GitHub";
/// After a code was sent; `{email}` as typed. The same whether or not an account exists.
pub const CODE_SENT: &str = "We sent a code to {email}. It works for 10 minutes.";
/// The code field's label.
pub const CODE_LABEL: &str = "Code";
/// The button that sends a new code, enabled [`RESEND_AFTER`] after the last one.
pub const SEND_NEW_CODE: &str = "Send a new code";
/// The button that goes back to the address.
pub const USE_ANOTHER_ADDRESS: &str = "Use another address";
/// The registration step's question.
pub const NAME_QUESTION: &str = "What should your team call you?";
/// A code or link used in another browser than the one that asked for it.
pub const WRONG_BROWSER: &str =
    "Open this link in the browser where you asked for the code, or type the code there.";
/// No live start in this browser.
pub const START_AGAIN: &str = "This code isn't waiting in this browser. Ask for a new code.";
/// A wrong code, two or more tries left.
pub const WRONG_CODE: &str = "That code isn't right. {tries} tries left.";
/// A wrong code, one try left.
pub const WRONG_CODE_ONE_LEFT: &str = "That code isn't right. One try left.";
/// The fifth wrong code.
pub const CODE_FAILED: &str = "That code was wrong too many times. Ask for a new code.";
/// A code past its 10 minutes.
pub const CODE_EXPIRED: &str = "This code ran out. Ask for a new one.";
/// A code a newer one replaced.
pub const CODE_REPLACED: &str = "A newer code was sent. Use the code in the newest email.";
/// A code used already.
pub const CODE_USED: &str = "This code was used already.";
/// An outbox row that failed for good.
pub const MAIL_FAILED: &str = "We couldn't send the email. Try again.";

// ---- The emails ----

/// The subject of a code's email; `{code}` is the six digits.
pub const CODE_SUBJECT: &str = "Your rondun code: {code}";
/// The first line of a sign-in code's email.
pub const SIGN_IN_CODE_INTRO: &str = "Your code to sign in to rondun:";
/// The first line of an add-email code's email.
pub const ADD_EMAIL_CODE_INTRO: &str = "Your code to add this address to your rondun account:";
/// The sign-in email's button (the one-time link).
pub const SIGN_IN_BUTTON: &str = "Sign in";
/// The add-email email's button (the one-time link).
pub const ADD_EMAIL_BUTTON: &str = "Add this address";
/// When a code runs out; `{time}` is `HH:MM UTC`.
pub const CODE_RUNS_OUT: &str = "The code and the button work for 10 minutes, until {time} UTC.";
/// The last line of every code's email.
pub const IGNORE_IF_NOT_YOU: &str = "If you didn't ask for this, ignore this email.";
/// An invitation's subject.
pub const INVITATION_SUBJECT: &str = "{inviter} invited you to join {team} on rondun";
/// An invitation's first line; `{role}` is the role's label in small letters.
pub const INVITATION_INTRO: &str = "{inviter} invited you to join {team} on rondun as {role}.";
/// An invitation's button.
pub const ACCEPT_BUTTON: &str = "Accept";
/// Who may accept an invitation by email.
pub const INVITATION_FOR: &str = "Sign in with {email} to accept it.";
/// When an invitation runs out ([`invitation_runs_out`]); `{date}` like `19 December 2026`
/// and `{time}` `HH:MM`, both in UTC.
pub const INVITATION_RUNS_OUT: &str = "The invitation works until {date} at {time} UTC.";

/// The months as an invitation's email writes them, January first.
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The line of an invitation's email that says when it runs out, from its `expires_at`:
/// "The invitation works until 19 December 2026 at 14:00 UTC." The minute is rounded down, so
/// the email never promises more time than the invitation has. The People screens say the same
/// time with `people::invitation_runs_out_line`.
pub fn invitation_runs_out(expires_at: Millis) -> String {
    let days = expires_at.0.div_euclid(Millis::DAY.0);
    let minute = expires_at.0.rem_euclid(Millis::DAY.0) / Millis::MINUTE.0;
    let (year, month, day) = crate::stop::civil_from_days(days);
    crate::words::fill(
        INVITATION_RUNS_OUT,
        &[
            (
                "date",
                &format!("{day} {} {year}", MONTH_NAMES[month as usize - 1]),
            ),
            ("time", &format!("{:02}:{:02}", minute / 60, minute % 60)),
        ],
    )
}
/// The subject of the email sent when an account's sign-in methods change.
pub const METHODS_CHANGED_SUBJECT: &str = "Your rondun sign-in methods changed";
/// A GitHub account was connected.
pub const GITHUB_CONNECTED: &str = "GitHub @{login} was connected to your rondun account.";
/// A GitHub account was removed.
pub const GITHUB_REMOVED: &str = "GitHub @{login} was removed from your rondun account.";
/// An address was added (sent to the old address and the new one).
pub const EMAIL_ADDED: &str = "{email} was added to your rondun account.";
/// An address was removed or replaced (sent to that address).
pub const EMAIL_REMOVED: &str = "{email} was removed from your rondun account.";
/// The last line of a methods-changed email; `{url}` is the account settings page.
pub const NOT_YOU: &str = "If you didn't do this, check your sign-in methods: {url}";

// ---- The outbox ----

closed_list! {
    /// What an outbox row sends: the column `email_outbox.kind`.
    pub enum MailKind("mail_kind") {
        SignInCode = "sign_in_code", "Sign-in code",
        AddEmailCode = "add_email_code", "Code to add an address",
        Invitation = "invitation", "Invitation",
        MethodsChanged = "methods_changed", "Sign-in methods changed",
    }
}

impl MailKind {
    /// The kind of a code's email.
    pub fn for_code(purpose: EmailCodePurpose) -> MailKind {
        match purpose {
            EmailCodePurpose::SignIn => MailKind::SignInCode,
            EmailCodePurpose::AddEmail => MailKind::AddEmailCode,
        }
    }
}

closed_list! {
    /// An outbox row's stored state. Its payload (sealed: it holds a code or a secret) is kept
    /// only while `pending`.
    pub enum MailState("mail_state") {
        Pending = "pending", "Sending",
        Sent = "sent", "Sent",
        Failed = "failed", "Couldn't send",
    }
}

/// Tries an outbox row gets: the one that reaches this and fails moves it to `failed`.
pub const MAIL_MAX_ATTEMPTS: i32 = 5;

/// A move of an outbox row. The write is guarded by `WHERE state = 'pending'`, so two sweeps
/// never send one row twice, and a send whose answer was lost is not sent again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailMove {
    /// The provider took it (its id is stored).
    Sent,
    /// A try failed; `attempts` before it. Tried again later, or `failed` after the last try.
    TryFailed { attempts: i32 },
    /// The provider refused the email for good (an address it won't send to): `failed` now.
    Refused,
}

/// The one function that moves an outbox row: `pending → sent`, `pending → pending` (a failed
/// try, tried again after [`mail_retry_after`]), `pending → failed` (the last try, or a refusal
/// for good).
pub fn mail_step(from: MailState, mv: MailMove) -> Result<MailState, Refusal> {
    if from != MailState::Pending {
        return Err(Refusal::new(Code::WrongState));
    }
    Ok(match mv {
        MailMove::Sent => MailState::Sent,
        MailMove::TryFailed { attempts } if attempts + 1 >= MAIL_MAX_ATTEMPTS => MailState::Failed,
        MailMove::TryFailed { .. } => MailState::Pending,
        MailMove::Refused => MailState::Failed,
    })
}

/// How long after its `attempts`-th failed try a row is tried again: 1, 2, 4, 8 minutes.
pub fn mail_retry_after(attempts: i32) -> Millis {
    let doublings = attempts.clamp(1, 4) - 1;
    Millis::minutes(1i64 << doublings)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The email says the day and the minute an invitation runs out, in UTC, rounded down.
    #[test]
    fn an_invitation_email_says_when_it_runs_out_in_utc() {
        // 2026-12-18 17:00 UTC, 48 hours after Wednesday 17:00.
        let at = Millis(1_797_440_400_000) + crate::people::INVITATION_LIFETIME;
        assert_eq!(
            invitation_runs_out(at),
            "The invitation works until 18 December 2026 at 17:00 UTC."
        );
        assert_eq!(
            invitation_runs_out(at + Millis::minutes(7 * 60 + 5) + Millis(59_999)),
            "The invitation works until 19 December 2026 at 00:05 UTC."
        );
        assert_eq!(
            invitation_runs_out(Millis(0)),
            "The invitation works until 1 January 1970 at 00:00 UTC."
        );
    }

    use crate::ClosedList;

    const NOW: Millis = Millis(1_000_000_000);

    #[test]
    fn fold_keeps_what_was_typed_and_finds_by_lower_case() {
        let a = fold("  Ana.Diaz+work@Example.COM ").unwrap();
        assert_eq!(a.display, "Ana.Diaz+work@Example.COM");
        assert_eq!(a.folded, "ana.diaz+work@example.com");
        for ok in [
            "a@b.co",
            "ana@sub.example.org",
            "x_y-z@b.c",
            "Ñandú@ejemplo.es",
            "a.b.c+d@e-f.gh",
        ] {
            assert!(fold(ok).is_ok(), "{ok}");
        }
        assert_eq!(fold("Ñandú@Ejemplo.es").unwrap().folded, "ñandú@ejemplo.es");
    }

    #[test]
    fn fold_refuses_what_is_not_an_address() {
        for bad in [
            "",
            "   ",
            "ana",
            "ana@",
            "@example.com",
            "ana@example",
            "ana@.com",
            "ana@example.",
            "ana@exa..mple.com",
            "ana@@example.com",
            "ana@b@example.com",
            "ana diaz@example.com",
            "ana@exa mple.com",
            "ana\t@example.com",
            "ana\u{7}@example.com",
            "ana@example.com\u{0}",
        ] {
            let r = fold(bad).unwrap_err();
            assert_eq!(r.code, Code::BadInput, "{bad:?}");
            assert_eq!(r.message, EMAIL_INVALID, "{bad:?}");
        }
        let long = format!("{}@example.com", "a".repeat(250));
        let r = fold(&long).unwrap_err();
        assert_eq!(r.message, EMAIL_TOO_LONG);
        let edge = format!("{}@example.com", "a".repeat(254 - 12));
        assert_eq!(edge.len(), 254);
        assert!(fold(&edge).is_ok());
    }

    #[test]
    fn a_new_account_is_named_from_the_address() {
        assert_eq!(name_from_address("Ana.Diaz@example.com"), "Ana.Diaz");
        assert_eq!(
            name_from_address(&format!("{}@x.co", "b".repeat(250))).len(),
            200
        );
    }

    #[test]
    fn codes_are_six_digits() {
        assert_eq!(normalize_code("482913").as_deref(), Some("482913"));
        assert_eq!(normalize_code(" 482 913 ").as_deref(), Some("482913"));
        assert_eq!(normalize_code("482-913").as_deref(), Some("482913"));
        for bad in ["48291", "4829134", "48291a", "", "４８２９１３"] {
            assert_eq!(normalize_code(bad), None, "{bad}");
        }
        let mut bytes = [255u8, 250, 0, 9, 249, 10, 123, 5].into_iter();
        let code = code_from_random(|| bytes.next().unwrap());
        // 255 and 250 are skipped; 249 % 10 = 9, 123 % 10 = 3.
        assert_eq!(code, "099035");
        assert_eq!(normalize_code(&code), Some(code));
    }

    #[test]
    fn machine_codes_have_31_symbols_and_no_look_alikes() {
        assert_eq!(APPROVE_ALPHABET.len(), 31);
        for c in ['0', 'O', '1', 'I', 'L'] {
            assert!(!APPROVE_ALPHABET.contains(c), "{c}");
        }
        let unique: std::collections::BTreeSet<char> = APPROVE_ALPHABET.chars().collect();
        assert_eq!(unique.len(), 31);
        assert_eq!(
            normalize_approve_code("abcd-efgh").as_deref(),
            Some("ABCD-EFGH")
        );
        assert_eq!(
            normalize_approve_code(" ABCD EFGH ").as_deref(),
            Some("ABCD-EFGH")
        );
        assert_eq!(
            normalize_approve_code("ABCDEFGH").as_deref(),
            Some("ABCD-EFGH")
        );
        for bad in [
            "ABCD-EFG",
            "ABCD-EFGHJ",
            "ABCD-EFG0",
            "ABCD-EFGO",
            "ABCD-EFGI",
            "ABCD-EF_H",
        ] {
            assert_eq!(normalize_approve_code(bad), None, "{bad}");
        }
        let mut n = 0u8;
        let code = approve_code_from_random(|| {
            n = n.wrapping_add(31);
            n
        });
        assert_eq!(
            normalize_approve_code(&code).as_deref(),
            Some(code.as_str())
        );
        // Bytes from 248 up are skipped; 247 % 31 = 30, the last symbol.
        let mut bytes = [248u8, 255, 0, 247, 30, 31, 32, 1, 2, 3].into_iter();
        assert_eq!(
            approve_code_from_random(|| bytes.next().unwrap()),
            "A99A-BBCD"
        );
    }

    #[test]
    fn the_times_are_the_plans() {
        assert_eq!(CODE_LIFETIME, Millis::minutes(10));
        assert_eq!(LINK_LIFETIME, CODE_LIFETIME);
        assert_eq!(BINDING_LIFETIME, Millis::minutes(15));
        const { assert!(BINDING_LIFETIME.0 > CODE_LIFETIME.0) };
        assert_eq!(RESEND_AFTER, Millis::MINUTE);
        assert_eq!(MAX_ATTEMPTS, 5);
        assert_eq!(CODE_START_LIMITS.len(), 6);
    }

    #[test]
    fn email_off_names_the_way_around() {
        assert!(email_available(EmailService::On, EmailUse::SignIn).is_ok());
        for s in [EmailService::Off, EmailService::Paused] {
            for u in [EmailUse::SignIn, EmailUse::AddEmail, EmailUse::Invitation] {
                let r = email_available(s, u).unwrap_err();
                assert_eq!(r.code, Code::EmailOff);
            }
        }
        assert_eq!(
            email_available(EmailService::Paused, EmailUse::SignIn)
                .unwrap_err()
                .message,
            "Email sign-in is paused for today; continue with GitHub."
        );
        assert_eq!(
            email_available(EmailService::Off, EmailUse::Invitation)
                .unwrap_err()
                .message,
            EMAIL_OFF_INVITATION
        );
    }

    fn verify(matches: bool, attempts: i32, same_browser: bool, needs_name: bool) -> EmailCodeMove {
        EmailCodeMove::Verify {
            matches,
            attempts,
            same_browser,
            needs_name,
        }
    }

    /// Every stored state with every kind of move, alive and run out.
    #[test]
    fn every_move_from_every_state() {
        use EmailCodeState as S;
        let live = NOW + Millis::MINUTE;
        let moves = [
            ("right", verify(true, 0, true, false)),
            ("right_new_account", verify(true, 0, true, true)),
            ("wrong", verify(false, 0, true, false)),
            ("fifth_wrong", verify(false, 4, true, false)),
            ("other_browser", verify(true, 0, false, false)),
            ("register", EmailCodeMove::Register { same_browser: true }),
            (
                "register_other_browser",
                EmailCodeMove::Register {
                    same_browser: false,
                },
            ),
            ("replace", EmailCodeMove::Replace),
        ];
        let expect = |from: S, name: &str, live: bool| -> Result<S, Code> {
            match (from, name) {
                (S::Pending | S::Verified, "replace") => Ok(S::Replaced),
                (_, "replace") => Err(Code::WrongState),
                (_, "other_browser" | "register_other_browser") => Err(Code::NotAllowed),
                (S::Pending, "register")
                | (S::Verified, "right" | "right_new_account" | "wrong" | "fifth_wrong") => {
                    Err(Code::WrongState)
                }
                (S::Used | S::Failed | S::Replaced, _) => Err(Code::WrongState),
                (_, _) if !live => Err(Code::Expired),
                (S::Pending, "right") => Ok(S::Used),
                (S::Pending, "right_new_account") => Ok(S::Verified),
                (S::Pending, "wrong") => Ok(S::Pending),
                (S::Pending, "fifth_wrong") => Ok(S::Failed),
                (S::Verified, "register") => Ok(S::Used),
                other => panic!("no expectation for {other:?}"),
            }
        };
        for from in S::ALL {
            for (name, mv) in moves {
                for (alive, expires) in [(true, live), (false, NOW)] {
                    let got = email_code_step(*from, mv, expires, NOW).map_err(|r| r.code);
                    assert_eq!(
                        got,
                        expect(*from, name, alive),
                        "{from} {name} alive={alive}"
                    );
                }
            }
        }
    }

    #[test]
    fn refusals_have_words_for_each_dead_code() {
        let live = NOW + Millis::MINUTE;
        let r = |from| {
            email_code_step(from, verify(true, 0, true, false), live, NOW)
                .unwrap_err()
                .message
        };
        assert_eq!(r(EmailCodeState::Used), CODE_USED);
        assert_eq!(r(EmailCodeState::Failed), CODE_FAILED);
        assert_eq!(r(EmailCodeState::Replaced), CODE_REPLACED);
        let late = email_code_step(
            EmailCodeState::Pending,
            verify(true, 0, true, false),
            NOW,
            NOW,
        )
        .unwrap_err();
        assert_eq!(late.message, CODE_EXPIRED);
        let elsewhere = email_code_step(
            EmailCodeState::Pending,
            verify(true, 0, false, false),
            live,
            NOW,
        )
        .unwrap_err();
        assert_eq!(elsewhere.message, WRONG_BROWSER);
        assert_eq!(no_code_here().code, Code::NotFound);
    }

    #[test]
    fn a_wrong_code_counts_and_says_how_many_tries_are_left() {
        assert!(verify_answer(EmailCodeState::Used, 1).is_ok());
        assert!(verify_answer(EmailCodeState::Verified, 3).is_ok());
        let r = verify_answer(EmailCodeState::Pending, 1).unwrap_err();
        assert_eq!(r.code, Code::BadInput);
        assert_eq!(r.message, "That code isn't right. 4 tries left.");
        assert_eq!(
            verify_answer(EmailCodeState::Pending, 4)
                .unwrap_err()
                .message,
            "That code isn't right. One try left."
        );
        let r = verify_answer(EmailCodeState::Failed, 5).unwrap_err();
        assert_eq!(
            (r.code, r.message.as_str()),
            (Code::WrongState, CODE_FAILED)
        );
        // Four wrong codes leave the row pending; the fifth kills it.
        let live = NOW + Millis::MINUTE;
        let mut state = EmailCodeState::Pending;
        for attempts in 0..5 {
            state =
                email_code_step(state, verify(false, attempts, true, false), live, NOW).unwrap();
        }
        assert_eq!(state, EmailCodeState::Failed);
    }

    #[test]
    fn expired_is_decided_on_read_for_open_codes_only() {
        use EmailCodeState as S;
        use EmailCodeStatus as T;
        let later = NOW + Millis::SECOND;
        let cases = [
            (S::Pending, T::Pending, T::Expired),
            (S::Verified, T::Verified, T::Expired),
            (S::Used, T::Used, T::Used),
            (S::Failed, T::Failed, T::Failed),
            (S::Replaced, T::Replaced, T::Replaced),
        ];
        for (state, live, late) in cases {
            assert_eq!(email_code_status(state, later, NOW), live, "{state}");
            assert_eq!(email_code_status(state, NOW, NOW), late, "{state}");
        }
        assert_eq!(cases.len(), S::ALL.len());
    }

    #[test]
    fn next_is_a_path_on_the_web_app() {
        for ok in ["/", "/people?team=1", "/invitations/abc#x"] {
            assert!(next_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "people",
            "//evil.example",
            "https://evil.example",
            "/\\evil.example",
            "/a\nb",
        ] {
            assert!(!next_ok(bad), "{bad:?}");
        }
        assert!(!next_ok(&format!("/{}", "a".repeat(2_000))));
    }

    #[test]
    fn the_link_keeps_its_secret_in_the_fragment() {
        assert_eq!(
            email_link_url("https://app.rondun.com/", "c0de", "5ec7"),
            "https://app.rondun.com/sign-in/email#c0de.5ec7"
        );
    }

    #[test]
    fn the_outbox_sends_once_and_gives_up_after_five_tries() {
        use MailState as S;
        assert_eq!(mail_step(S::Pending, MailMove::Sent), Ok(S::Sent));
        assert_eq!(
            mail_step(S::Pending, MailMove::TryFailed { attempts: 0 }),
            Ok(S::Pending)
        );
        assert_eq!(
            mail_step(S::Pending, MailMove::TryFailed { attempts: 4 }),
            Ok(S::Failed)
        );
        assert_eq!(mail_step(S::Pending, MailMove::Refused), Ok(S::Failed));
        for from in [S::Sent, S::Failed] {
            for mv in [
                MailMove::Sent,
                MailMove::TryFailed { attempts: 0 },
                MailMove::Refused,
            ] {
                assert_eq!(mail_step(from, mv).unwrap_err().code, Code::WrongState);
            }
        }
        let waits: Vec<i64> = (1..=5).map(|a| mail_retry_after(a).0 / 60_000).collect();
        assert_eq!(waits, [1, 2, 4, 8, 8]);
        assert_eq!(
            MailKind::for_code(EmailCodePurpose::SignIn),
            MailKind::SignInCode
        );
        assert_eq!(
            MailKind::for_code(EmailCodePurpose::AddEmail),
            MailKind::AddEmailCode
        );
    }
}
